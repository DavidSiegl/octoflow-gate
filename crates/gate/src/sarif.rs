//! The gate's report as a SARIF 2.1.0 file, for a CI or an editor that shows findings from one: the findings of a
//! judged report, or why a change could not be judged (docs/quality-gate.md, "The report as SARIF").
//! [SARIF 2.1.0](https://docs.oasis-open.org/sarif/sarif/v2.1.0/errata01/os/sarif-v2.1.0-errata01-os-complete.html)
//! says what each property of the structs below means.

use std::collections::{BTreeMap, HashMap};
use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;

use serde::Serialize;

use crate::linters::LINTERS;
use crate::linters_at_base;
use crate::report::{finding_fingerprint, Finding, QualityReport, UnjudgedReport, GATE_VERSION};

const SARIF_SCHEMA: &str = "https://docs.oasis-open.org/sarif/sarif/v2.1.0/errata01/os/schemas/sarif-schema-2.1.0.json";
const REPOSITORY: &str = "https://github.com/DavidSiegl/octoflow-gate";
/// The name SARIF's own examples and GitHub give the top of the checkout, which each finding's path is relative to.
const TREE_TOP: &str = "%SRCROOT%";
/// The anchor of docs/quality-gate.md's section on the linters. A check's section has the check's name for its anchor.
const LINTERS_ANCHOR: &str = "the-linters";

impl QualityReport {
    /// The findings as a SARIF 2.1.0 file, indented by two spaces, with a line end after it: a result for each finding
    /// quality.json lists, in its order, of level `error` when it fails the gate and `warning` when it is to weigh,
    /// and a rule for each different [`Finding::rule`] among them. The rest of the report, the verdict and the failed
    /// conditions included, is not in it.
    pub fn sarif(&self) -> String {
        let found = (self.issues.iter().map(|f| (f, "error"))).chain(self.to_weigh.iter().map(|f| (f, "warning")));
        let mut seen: HashMap<String, usize> = HashMap::new();
        let mut rules: BTreeMap<&str, Rule> = BTreeMap::new();
        let mut results = vec![];
        for (finding, level) in found {
            rules.entry(&finding.rule).or_insert_with(|| Rule::of(finding));
            let fingerprint = finding_fingerprint(finding);
            let nth = seen.entry(fingerprint.clone()).or_default();
            *nth += 1;
            results.push(SarifResult {
                rule_id: &finding.rule,
                level,
                message: Text::of(&finding.message),
                locations: finding.path.as_deref().map(|path| Location::of(path, finding.line)).into_iter().collect(),
                partial_fingerprints: Fingerprints {
                    primary_location_line_hash: format!("{fingerprint}:{nth}"),
                    gate: fingerprint,
                },
            });
        }
        let judged = Invocation { execution_successful: true, tool_execution_notifications: vec![] };
        log(rules.into_values().collect(), judged, Some(results))
    }
}

impl UnjudgedReport {
    /// The report as a SARIF 2.1.0 file, laid out as [`QualityReport::sarif`]'s: a run that did not succeed, with the
    /// reason as its one notification and no `results`, as an empty list would say the change has no findings.
    pub fn sarif(&self) -> String {
        let reason = Notification { level: "error", message: Text::of(&self.reason) };
        log(vec![], Invocation { execution_successful: false, tool_execution_notifications: vec![reason] }, None)
    }
}

/// The SARIF file of one run of the gate, `invocation`; `results` is None for a change it did not judge.
fn log(rules: Vec<Rule>, invocation: Invocation, results: Option<Vec<SarifResult>>) -> String {
    let driver = Driver { name: "octoflow-gate", semantic_version: GATE_VERSION, information_uri: REPOSITORY, rules };
    let tree_top = Described { description: Text::of("The top of the git working tree the gate judged.") };
    let run = Run {
        tool: Tool { driver },
        invocations: [invocation],
        original_uri_base_ids: [(TREE_TOP, tree_top)].into(),
        results,
    };
    let log = Log { schema: SARIF_SCHEMA, version: "2.1.0", runs: [run] };
    // Serializing structs of strings and numbers cannot fail.
    serde_json::to_string_pretty(&log).unwrap_or_default() + "\n"
}

/// `path`, from the tree's top, as the relative URI reference to it: each byte but an unreserved character of RFC 3986
/// and `/` percent-encoded, so that a name that is not UTF-8, or that holds a `:` or a `#`, is read back as it is.
fn relative_uri(path: &OsStr) -> String {
    let mut uri = String::new();
    for &byte in path.as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'/' => uri.push(char::from(byte)),
            _ => uri.push_str(&format!("%{byte:02X}")),
        }
    }
    uri
}

#[derive(Serialize)]
struct Log<'a> {
    #[serde(rename = "$schema")]
    schema: &'a str,
    version: &'a str,
    runs: [Run<'a>; 1],
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Run<'a> {
    tool: Tool<'a>,
    invocations: [Invocation<'a>; 1],
    original_uri_base_ids: BTreeMap<&'a str, Described>,
    #[serde(skip_serializing_if = "Option::is_none")]
    results: Option<Vec<SarifResult<'a>>>,
}

#[derive(Serialize)]
struct Tool<'a> {
    driver: Driver<'a>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Driver<'a> {
    name: &'a str,
    semantic_version: &'a str,
    information_uri: &'a str,
    rules: Vec<Rule<'a>>,
}

/// A rule of a linter's or a check's. GitHub requires the three texts of each.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Rule<'a> {
    /// The [`Finding::rule`] of its findings, as quality.json has it.
    id: &'a str,
    short_description: Text,
    full_description: Text,
    help: Text,
    /// Where the docs of this gate's release say what the linter or check that has the rule judges.
    help_uri: String,
}

impl<'a> Rule<'a> {
    /// The rule that `finding` is of.
    fn of(finding: &'a Finding) -> Self {
        let check = finding.check();
        let of_linters = check == linters_at_base::CHECK || LINTERS.iter().any(|linter| linter.name == check);
        let (what, anchor) = if of_linters { ("linters", LINTERS_ANCHOR) } else { ("checks", check) };
        let help_uri = format!("{REPOSITORY}/blob/v{GATE_VERSION}/docs/quality-gate.md#{anchor}");
        Rule {
            id: &finding.rule,
            short_description: Text::of(&finding.rule),
            full_description: Text::of(&format!("Found by `{check}`, one of the gate's {what}.")),
            help: Text::of(&format!("What `{check}` judges and why: {help_uri}")),
            help_uri,
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Invocation<'a> {
    execution_successful: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    tool_execution_notifications: Vec<Notification<'a>>,
}

#[derive(Serialize)]
struct Notification<'a> {
    level: &'a str,
    message: Text,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SarifResult<'a> {
    rule_id: &'a str,
    level: &'a str,
    message: Text,
    /// The finding's one place; empty for a finding about the whole change.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    locations: Vec<Location>,
    partial_fingerprints: Fingerprints,
}

/// What a finding is recognized by in the next run's file.
#[derive(Serialize)]
struct Fingerprints {
    /// quality.json's fingerprint, which findings that differ only in their lines share.
    #[serde(rename = "octoflowGateFingerprint/v1")]
    gate: String,
    /// The one key GitHub reads, as `<fingerprint>:<n>` for the file's n-th finding of that fingerprint, the form
    /// GitHub's own hashes have: it takes results with the same value as identical.
    #[serde(rename = "primaryLocationLineHash")]
    primary_location_line_hash: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Location {
    physical_location: PhysicalLocation,
}

impl Location {
    /// The whole of `line` of the file at `path`, or the whole file for a finding on no line.
    fn of(path: &OsStr, line: Option<u32>) -> Self {
        Location {
            physical_location: PhysicalLocation {
                artifact_location: ArtifactLocation { uri: relative_uri(path), uri_base_id: TREE_TOP },
                region: line.map(|start_line| Region { start_line }),
            },
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PhysicalLocation {
    artifact_location: ArtifactLocation,
    #[serde(skip_serializing_if = "Option::is_none")]
    region: Option<Region>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ArtifactLocation {
    uri: String,
    uri_base_id: &'static str,
}

/// A whole line, since it gives no column.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Region {
    /// From 1.
    start_line: u32,
}

#[derive(Serialize)]
struct Described {
    description: Text,
}

/// SARIF's message, and its multiformatMessageString, in plain text alone.
#[derive(Serialize)]
struct Text {
    text: String,
}

impl Text {
    /// The message that reads as `text`: each brace is doubled, as SARIF 3.11.5 has a literal one written, since `{0}`
    /// is a placeholder for an argument.
    fn of(text: &str) -> Self {
        Text { text: text.replace('{', "{{").replace('}', "}}") }
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;

    use super::*;

    #[test]
    fn a_path_is_a_uri_reference_that_reads_back_as_its_bytes() {
        assert_eq!(relative_uri(OsStr::new("src/a-b_c.d~e/f.py")), "src/a-b_c.d~e/f.py");
        assert_eq!(relative_uri(OsStr::new("a b/c:d#e?f%20[g].py")), "a%20b/c%3Ad%23e%3Ff%2520%5Bg%5D.py");
        assert_eq!(relative_uri(OsStr::from_bytes(b"m\xff\\x\xc3\xa9.py")), "m%FF%5Cx%C3%A9.py");
    }

    /// The anchors of docs/quality-gate.md's headings, as GitHub makes them: lower case, a hyphen for each space, and
    /// no other punctuation.
    fn anchors(doc: &str) -> Vec<String> {
        let kept = |c: &char| c.is_alphanumeric() || matches!(c, ' ' | '-');
        let anchor = |title: &str| title.chars().filter(kept).collect::<String>().to_lowercase().replace(' ', "-");
        doc.lines().filter(|l| l.starts_with("##")).map(|l| anchor(l.trim_start_matches('#').trim())).collect()
    }

    /// The checks are those of the docs' table of them; the linters, those the gate runs.
    #[test]
    fn every_rule_s_help_link_leads_to_a_section_of_the_docs() {
        let doc = include_str!("../../../docs/quality-gate.md");
        let table = doc.split_once("| Check | Fails? | Finds |\n|---|---|---|\n").unwrap().1;
        let checks: Vec<&str> =
            table.lines().map_while(|row| row.strip_prefix("| `")?.split_once('`')).map(|(check, _)| check).collect();
        assert!(checks.contains(&"test-integrity") && checks.contains(&"licenses"), "{checks:?}");
        let linters = LINTERS.iter().map(|linter| linter.name).chain([linters_at_base::CHECK]);
        let anchors = anchors(doc);
        for check in checks.into_iter().chain(linters) {
            let rule = format!("{check} some-rule");
            let finding = Finding { path: None, line: None, severity: String::new(), rule, message: String::new() };
            let link = Rule::of(&finding).help_uri;
            let (page, anchor) = link.split_once('#').unwrap();
            assert!(page.ends_with("/docs/quality-gate.md"), "{link}");
            assert!(anchors.iter().any(|a| a == anchor), "{check}: no section #{anchor}");
        }
    }

    /// SARIF reads `{0}` in a message as a placeholder for an argument, which the file has none of.
    #[test]
    fn a_brace_in_a_message_is_written_as_sarif_writes_a_literal_one() {
        let message = "`assert f() == {0}` became `assert f() == {}`";
        let finding =
            Finding { path: None, line: None, severity: "error".into(), rule: "r".into(), message: message.into() };
        let judged = QualityReport { issues: vec![finding], ..Default::default() }.sarif();
        let judged: serde_json::Value = serde_json::from_str(&judged).unwrap();
        let text = &judged["runs"][0]["results"][0]["message"]["text"];
        assert_eq!(text, "`assert f() == {{0}}` became `assert f() == {{}}`");
        let unjudged = UnjudgedReport { reason: "cannot read {1}".into() }.sarif();
        let unjudged: serde_json::Value = serde_json::from_str(&unjudged).unwrap();
        let notification = &unjudged["runs"][0]["invocations"][0]["toolExecutionNotifications"][0];
        assert_eq!(notification["message"]["text"], "cannot read {{1}}");
    }

    #[test]
    fn findings_of_one_fingerprint_are_told_apart_for_github_alone() {
        let at = |path: &str, line| Finding {
            path: Some(OsString::from(path)),
            line: Some(line),
            severity: "error".into(),
            rule: "ruff F401".into(),
            message: "unused".into(),
        };
        let report = QualityReport { issues: vec![at("a.py", 1), at("b.py", 1), at("a.py", 9)], ..Default::default() };
        let sarif: serde_json::Value = serde_json::from_str(&report.sarif()).unwrap();
        let results = sarif["runs"][0]["results"].as_array().unwrap();
        let key = |k: usize, name: &str| results[k]["partialFingerprints"][name].as_str().unwrap().to_string();
        let [first, other, second] = [0, 1, 2].map(|k| key(k, "octoflowGateFingerprint/v1"));
        assert_eq!(first, finding_fingerprint(&report.issues[0]));
        assert_eq!(first, second);
        assert_ne!(first, other);
        let github = [0, 1, 2].map(|k| key(k, "primaryLocationLineHash"));
        assert_eq!(github, [format!("{first}:1"), format!("{other}:1"), format!("{first}:2")]);
    }
}
