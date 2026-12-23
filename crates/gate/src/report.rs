//! The gate's report on one change and its two renderings: the quality file, Markdown for the people and agents who
//! answer it, and quality.json, the same report as data for a program, as schema/quality-v2.json describes it
//! (docs/quality-gate.md, "The report as a contract"); and the report on a change the gate could not judge, written
//! the same two ways. sarif.rs gives both reports a third rendering.

use std::ffi::OsString;

pub use checks::Finding;
use serde::Serialize;

use crate::config_edits::ToolConfig;
use crate::coverage::NewCoverage;
use crate::lock_edits::{LockEdit, PackageEdit};
use crate::loosened::Loosened;
use crate::metrics::Metrics;
use crate::settings::{RULES_FILE, SETTINGS_FILE};
use crate::text::{self, fingerprint, one_line, series};
use crate::timings::Timings;

/// The version this binary carries into quality.json: its crate's.
pub const GATE_VERSION: &str = env!("CARGO_PKG_VERSION");
/// quality.json's `schema_version`, the version of schema/quality-v<N>.json it follows, a judged report's and an
/// unjudged one's alike: raised on any change to the JSON a reader could notice, but not for a new optional field.
pub const QUALITY_SCHEMA_VERSION: u32 = 2;
/// The most findings the quality file lists, issues and findings to weigh numbered as one list, and the most failing
/// tests; the rest are counted.
pub const QUALITY_FINDINGS_LIMIT: usize = 50;

/// The headings of the sections a reader of the quality file finds the failed conditions and failing tests under.
const QUALITY_FAILED_CONDITIONS: &str = "## Failed conditions";
const QUALITY_FAILING_TESTS: &str = "## Failing tests";
/// Leads the findings to weigh; a reader takes the numbered findings after it as ones that do not fail the gate.
const QUALITY_TO_WEIGH_NOTE: &str = "These do not fail the gate. Fix each, or say in your report why it should stand.";

/// The words of the gate line, [`Verdict::word`]'s.
pub const QUALITY_OK: &str = "OK";
pub const QUALITY_ERROR: &str = "ERROR";
/// The gate line's word for a change the gate could not judge ([`UnjudgedReport`]), which is no [`Verdict`].
pub const QUALITY_UNJUDGED: &str = "UNJUDGED";

/// The gate's word on a change, the quality file's first line after `GATE: `.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum Verdict {
    /// No condition failed: the change passes.
    #[serde(rename = "OK")]
    Ok,
    /// A condition failed: the change does not pass.
    #[serde(rename = "ERROR")]
    Error,
}

impl Verdict {
    /// The word as the quality file and the gate's standard error write it, the same as the serde names above give
    /// quality.json.
    pub fn word(self) -> &'static str {
        match self {
            Verdict::Ok => QUALITY_OK,
            Verdict::Error => QUALITY_ERROR,
        }
    }
}

/// What the gate found about one change, written from this one value by [`QualityReport::markdown`],
/// [`QualityReport::json`] and [`QualityReport::sarif`]. The verdict is ERROR when a condition failed, else OK.
#[derive(Clone, Debug, Default)]
pub struct QualityReport {
    /// The full sha of HEAD of the work tree whose working tree was judged.
    pub head: String,
    /// The full sha of the base the change is judged against.
    pub base: String,
    /// The failed conditions, each a sentence; none means the gate is OK.
    pub conditions: Vec<String>,
    /// The findings that fail the gate. Each rendering lists them before [`QualityReport::to_weigh`], and the quality
    /// file numbers the two as one list.
    pub issues: Vec<Finding>,
    /// The findings to weigh, which do not fail the gate.
    pub to_weigh: Vec<Finding>,
    /// How many linter findings were left out for not being on lines the change added and, for a linter compared with
    /// the base, for the base having had as many of their fingerprint (linters_at_base::new_since_base).
    pub elsewhere: usize,
    /// The (name, detail) of the failing tests of every test report read; None when none was read.
    pub failing_tests: Option<Vec<(String, String)>>,
    /// Coverage of the new code; None when no coverage report was read.
    pub coverage: Option<NewCoverage>,
    /// The (path, line, text) of each suppression the change added (suppressions.rs).
    pub suppressions: Vec<(OsString, u32, String)>,
    /// The build configuration files the change edits, as config_edits::edited_config gives them.
    pub edited_config: Vec<OsString>,
    /// Where the gate took its rules from, as settings::JudgedBy's `rules_from` gives it.
    pub rules_from: Option<String>,
    /// Where the gate took its settings from, as settings::JudgedBy's `settings_from` gives it.
    pub settings_from: Option<String>,
    /// The (path, note) of each file gate.toml adds to the build configuration.
    pub config_notes: Vec<(String, String)>,
    /// The files the change edits that a tool takes its configuration from, as config_edits::tool_config gives them.
    pub tool_config: Vec<ToolConfig>,
    /// How long the judgement and each of its steps took, which quality.json alone gives, and the checks the gate
    /// skipped, which the quality file does too.
    pub timings: Timings,
    /// The lock files the change edits whose packages it alters, as lock_edits::lock_edits gives them.
    pub lock_edits: Vec<LockEdit>,
    /// What the change's edit to each configuration file whose loosenings are compared loosens, by the file's path,
    /// as loosened::config_loosenings gives it; listed under the file's item, judging nothing.
    pub loosened: Vec<(OsString, Loosened)>,
    /// How much better or worse the change left the code, in numbers that judge nothing; quality.json alone gives
    /// them.
    pub metrics: Metrics,
}

impl QualityReport {
    /// The gate's word on the change, by the rule [`QualityReport`]'s doc gives.
    pub fn verdict(&self) -> Verdict {
        if self.conditions.is_empty() {
            Verdict::Ok
        } else {
            Verdict::Error
        }
    }

    /// The quality file: `GATE: ` and the verdict on its first line, then what whoever answers it has to answer.
    ///
    /// It numbers at most [`QUALITY_FINDINGS_LIMIT`] findings and lists as many failing tests, each by its detail's
    /// first line and the lines after it that say why (`failure_summary`), and counts the rest. It is prose, whose
    /// wording may change in any release; a program reads [`QualityReport::json`] instead.
    pub fn markdown(&self) -> String {
        let mut out = vec![format!("GATE: {}", self.verdict().word()), String::new(), self.intro()];
        if let Some(skipped) = &self.timings.skipped {
            let named: Vec<String> = skipped.checks.iter().map(|check| format!("`{check}`")).collect();
            out.extend([String::new(), format!("The gate skipped {}: {}", series(&named, None), skipped.reason)]);
        }
        if !self.conditions.is_empty() {
            out.extend([String::new(), QUALITY_FAILED_CONDITIONS.into(), String::new()]);
            out.extend(self.conditions.iter().map(|c| one_line(&format!("- {c}"))));
        }
        out.extend(issues_section(&self.issues, self.elsewhere));
        if !self.to_weigh.is_empty() {
            out.extend(to_weigh_section(&self.to_weigh, self.issues.len().min(QUALITY_FINDINGS_LIMIT)));
        }
        if let Some(tests) = &self.failing_tests {
            out.extend(tests_section(tests));
        }
        if let Some(coverage) = &self.coverage {
            out.extend([String::new(), "## Coverage on new code".into(), String::new(), coverage.sentence()]);
        }
        if !self.suppressions.is_empty() {
            out.extend([String::new(), "## Suppressions added".into(), String::new()]);
            out.extend(
                self.suppressions
                    .iter()
                    .map(|(path, line, text)| one_line(&format!("- `{}:{line}` `{text}`", text::shown_path(path)))),
            );
        }
        let config = self.config_items();
        if !config.is_empty() {
            out.extend([String::new(), "## Build configuration".into(), String::new()]);
            for item in &config {
                out.push(one_line(&format!("- {}", item.text)));
                let loosened = item.loosened.as_deref().unwrap_or_default();
                let mut named: Vec<String> = loosened.iter().take(LOOSENINGS_NAMED).cloned().collect();
                if loosened.len() > LOOSENINGS_NAMED {
                    named.push(format!("and {} more", loosened.len() - LOOSENINGS_NAMED));
                }
                out.extend(named.iter().map(|l| one_line(&format!("  - {l}"))));
            }
        }
        out.join("\n") + "\n"
    }

    /// quality.json: the report as one JSON object, as schema/quality-v2.json describes it, indented by two spaces,
    /// with a line end after it. It lists every finding and every failing test, with the whole of each test's detail;
    /// its strings hold the text as it is, line breaks included, but for a byte that is not UTF-8, written `\xNN`.
    pub fn json(&self) -> String {
        let findings: Vec<JsonFinding> = (self.issues.iter().map(|f| (f, true)))
            .chain(self.to_weigh.iter().map(|f| (f, false)))
            .map(|(f, fails)| JsonFinding::of(f, fails))
            .collect();
        let doc = JsonReport {
            schema_version: QUALITY_SCHEMA_VERSION,
            gate: self.verdict(),
            gate_version: GATE_VERSION,
            base: &self.base,
            head: &self.head,
            failed_conditions: self.conditions.iter().map(|c| one_line(c)).collect(),
            findings_total: findings.len(),
            findings,
            failing_tests: self
                .failing_tests
                .as_ref()
                .map(|tests| tests.iter().map(|(name, detail)| JsonTest { name, detail }).collect()),
            coverage: self.coverage.as_ref().map(|c| JsonCoverage {
                lines: c.lines,
                covered_lines: c.covered_lines,
                conditions: c.conditions,
                covered_conditions: c.covered_conditions,
                percent: c.percent(),
                unmeasured: c.unmeasured.iter().map(|p| text::shown_path(p)).collect(),
            }),
            suppressions: (self.suppressions.iter())
                .map(|(path, line, text)| JsonSuppression { path: text::shown_path(path), line: *line, text })
                .collect(),
            build_config: self.config_items(),
            metrics: &self.metrics,
            timings: &self.timings,
        };
        // Serializing structs of strings and numbers cannot fail.
        serde_json::to_string_pretty(&doc).unwrap_or_default() + "\n"
    }

    /// The quality file's opening sentence: which commit's tree was judged against which base, and where the rules
    /// and settings came from when they were not the tree's own.
    fn intro(&self) -> String {
        let mut out = format!("`gate` judged the working tree at `{}` against the base `{}`", self.head, self.base);
        if let Some(rules) = &self.rules_from {
            out += &format!(", by the rules from {rules}");
        }
        if let Some(settings) = &self.settings_from {
            out += &format!(", with the settings from {settings}");
        }
        out + "."
    }

    /// The edits to the build configuration the report names: for each, the files it is about and the sentences
    /// that say what the edit means for how the change was judged.
    fn config_items(&self) -> Vec<ConfigItem> {
        let edited = |name: &str| self.edited_config.iter().any(|p| p == name);
        let mut out = Vec::new();
        if edited(RULES_FILE) {
            out.push(self.loosening_item(
                RULES_FILE,
                match &self.rules_from {
                    Some(rules) => format!(
                        "The change edits `{RULES_FILE}`. The gate took its rules from {rules}, so the edit did not \
                     change how the change was judged."
                    ),
                    None => format!(
                        "The change edits `{RULES_FILE}`, which holds the gate's rules; the change was judged by the \
                     edited rules."
                    ),
                },
            ));
        }
        if edited("uv.lock") {
            out.push(ConfigItem::of(
                "uv.lock",
                "The change edits `uv.lock`, which pins the versions of the linters the gate ran.".into(),
            ));
        }
        if edited(SETTINGS_FILE) {
            out.push(self.loosening_item(
                SETTINGS_FILE,
                match &self.settings_from {
                    Some(settings) => format!(
                    "The change edits `{SETTINGS_FILE}`. The gate took its settings from {settings}, so the edit did \
                     not change how the change was judged."
                ),
                    None => format!(
                    "The change edits `{SETTINGS_FILE}`, which holds the gate's settings; the change was judged by \
                     the edited settings."
                ),
                },
            ));
        }
        out.extend(
            (self.config_notes.iter())
                .filter(|(path, _)| edited(path))
                .map(|(path, note)| ConfigItem::of(path, format!("The change edits `{path}`. {note}"))),
        );
        for tool in &self.tool_config {
            let files: Vec<String> = tool.files.iter().map(|p| text::shown_path(p)).collect();
            let named = series(&files.iter().map(|f| format!("`{f}`")).collect::<Vec<_>>(), Some(5));
            let text = format!("The change edits {named}, which {}.", tool.what);
            out.push(ConfigItem { text, files, packages: None, loosened: None });
        }
        out.extend(self.lock_edits.iter().map(lock_item));
        out
    }

    /// The item about `file`, a configuration file whose loosenings are compared, saying `text`, with what the edit
    /// loosens as [`QualityReport::loosened`] has it: listed, or why it could not be compared, added to the text.
    fn loosening_item(&self, file: &str, text: String) -> ConfigItem {
        let mut item = ConfigItem::of(file, text);
        match self.loosened.iter().find(|(path, _)| path == file).map(|(_, l)| l) {
            Some(Loosened::Listed(found)) if !found.is_empty() => item.loosened = Some(found.clone()),
            Some(Loosened::Uncompared(why)) => {
                item.text += &format!(" What the edit loosens could not be compared: `{file}` {why}.")
            }
            _ => {}
        }
        item
    }
}

/// How many loosenings an item in the quality file lists before it counts the rest.
const LOOSENINGS_NAMED: usize = 10;

/// How many packages a lock file's item in the quality file names before it counts the rest.
const PACKAGES_NAMED: usize = 10;

/// `edit` as the build configuration lists it: what it does to each package, the first [`PACKAGES_NAMED`] in the
/// text and all of them in `packages`, or why they could not be listed.
fn lock_item(edit: &LockEdit) -> ConfigItem {
    let file = text::shown_path(&edit.path);
    let (text, packages) = match &edit.packages {
        Err(why) => (format!("The change edits `{file}`, whose packages could not be listed: it {why}."), None),
        Ok(packages) => {
            let what: Vec<String> = packages.iter().map(package_phrase).collect();
            (format!("The change to `{file}` {}.", series(&what, Some(PACKAGES_NAMED))), Some(packages.clone()))
        }
    };
    ConfigItem { files: vec![file], text, packages, loosened: None }
}

/// What the change does to `p`, as a clause of [`lock_item`]'s sentence: "adds `a` 1.0", "removes `a` 1.0" or
/// "moves `a` from 1.0 to 1.1".
fn package_phrase(p: &PackageEdit) -> String {
    let versions = |v: &[String]| series(v, None);
    match (p.base.is_empty(), p.head.is_empty()) {
        (true, _) => format!("adds `{}` {}", p.name, versions(&p.head)),
        (_, true) => format!("removes `{}` {}", p.name, versions(&p.base)),
        _ => format!("moves `{}` from {} to {}", p.name, versions(&p.base), versions(&p.head)),
    }
}

/// One edit to the build configuration, as quality.json's `build_config` lists it.
#[derive(Serialize)]
struct ConfigItem {
    files: Vec<String>,
    text: String,
    /// For a lock file's item, each package the change alters in it; None for any other item, and for a lock file
    /// whose packages could not be listed.
    #[serde(skip_serializing_if = "Option::is_none")]
    packages: Option<Vec<PackageEdit>>,
    /// Each loosening of the edit, as loosened::Loosened::Listed words it, for the item of a configuration file whose
    /// loosenings are compared; None when it loosens nothing or could not be compared, and for any other item.
    #[serde(skip_serializing_if = "Option::is_none")]
    loosened: Option<Vec<String>>,
}

impl ConfigItem {
    fn of(file: &str, text: String) -> Self {
        ConfigItem { files: vec![file.into()], text, packages: None, loosened: None }
    }
}

/// The report on a change the gate could not judge: why, and nothing else, as the gate exits 2 for it. Written as
/// [`UnjudgedReport::markdown`], [`UnjudgedReport::json`] and [`UnjudgedReport::sarif`] say, to where a judged
/// [`QualityReport`] would go.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnjudgedReport {
    /// Why the change could not be judged: a sentence, such as `no-such-rev names no commit in /repo`, which the
    /// gate also writes on standard error after `error: `.
    pub reason: String,
}

impl UnjudgedReport {
    /// The quality file: `GATE: UNJUDGED` on its first line, a blank line, then the reason on one line, each line
    /// break in it written as an escape (text::one_line).
    pub fn markdown(&self) -> String {
        format!("GATE: {QUALITY_UNJUDGED}\n\n{}\n", one_line(&self.reason))
    }

    /// quality.json: `schema_version`, `gate` `"UNJUDGED"`, `gate_version` and `reason`, the reason as it is, as
    /// schema/quality-v2.json describes an unjudged report; indented by two spaces, with a line end after it.
    pub fn json(&self) -> String {
        let doc = JsonUnjudged {
            schema_version: QUALITY_SCHEMA_VERSION,
            gate: QUALITY_UNJUDGED,
            gate_version: GATE_VERSION,
            reason: &self.reason,
        };
        // Serializing a struct of strings and a number cannot fail.
        serde_json::to_string_pretty(&doc).unwrap_or_default() + "\n"
    }
}

#[derive(Serialize)]
struct JsonUnjudged<'a> {
    schema_version: u32,
    gate: &'a str,
    gate_version: &'a str,
    reason: &'a str,
}

#[derive(Serialize)]
struct JsonReport<'a> {
    schema_version: u32,
    gate: Verdict,
    gate_version: &'a str,
    base: &'a str,
    head: &'a str,
    failed_conditions: Vec<String>,
    findings: Vec<JsonFinding>,
    findings_total: usize,
    failing_tests: Option<Vec<JsonTest<'a>>>,
    coverage: Option<JsonCoverage>,
    suppressions: Vec<JsonSuppression<'a>>,
    build_config: Vec<ConfigItem>,
    metrics: &'a Metrics,
    /// Last, as a reader that sets the run's timings apart finds them (crates/gate/tests/gate_cli.rs).
    timings: &'a Timings,
}

#[derive(Serialize)]
struct JsonFinding {
    path: Option<String>,
    line: Option<u32>,
    severity: String,
    rule: String,
    check: String,
    message: String,
    fails: bool,
    fingerprint: String,
}

impl JsonFinding {
    /// `f` as quality.json lists it; `fails` says whether it fails the gate.
    fn of(f: &Finding, fails: bool) -> Self {
        JsonFinding {
            fingerprint: finding_fingerprint(f),
            path: f.path.as_deref().map(text::shown_path),
            line: f.line,
            severity: f.severity.clone(),
            rule: f.rule.clone(),
            check: f.check().into(),
            message: f.message.clone(),
            fails,
        }
    }
}

/// `f`'s fingerprint in quality.json (text::fingerprint), of the text the quality file writes, where [`one_line`] has
/// escaped each line break, so either rendering reads the same: two findings share it when they differ only in their
/// lines, the ASCII digits of their messages and a [`with_base_had`] ending, which is left out of the text.
pub fn finding_fingerprint(f: &Finding) -> String {
    let path = f.path.as_deref().map(|p| one_line(&text::shown_path(p)));
    let message = f.message.strip_suffix(BASE_HAD_END).and_then(|m| Some(&m[..m.rfind(BASE_HAD_START)?]));
    fingerprint(path.as_deref(), &one_line(&f.rule), &one_line(message.unwrap_or(&f.message)))
}

/// The ends of the words [`with_base_had`] appends, around the count.
const BASE_HAD_START: &str = " (the base had ";
const BASE_HAD_END: &str = " findings like this one)";

/// `message`, a linter finding's, ending by saying the base had `had` findings of its fingerprint, as
/// linters_at_base::new_since_base says of one the change has more of. The ending does not move the finding's
/// fingerprint ([`finding_fingerprint`]).
pub fn with_base_had(message: &str, had: usize) -> String {
    format!("{message}{BASE_HAD_START}{had}{BASE_HAD_END}")
}

#[derive(Serialize)]
struct JsonTest<'a> {
    name: &'a str,
    detail: &'a str,
}

#[derive(Serialize)]
struct JsonCoverage {
    lines: usize,
    covered_lines: usize,
    conditions: usize,
    covered_conditions: usize,
    percent: f64,
    unmeasured: Vec<String>,
}

#[derive(Serialize)]
struct JsonSuppression<'a> {
    path: String,
    line: u32,
    text: &'a str,
}

// The sections of the quality file after its first, each as lines that start with a blank one.

fn issues_section(issues: &[Finding], elsewhere: usize) -> Vec<String> {
    let mut out = vec![String::new(), "## Issues on changed lines".into(), String::new()];
    if issues.is_empty() {
        out.push("None.".into());
    }
    out.extend(issues.iter().take(QUALITY_FINDINGS_LIMIT).enumerate().map(|(k, f)| numbered(k + 1, f)));
    if let Some(more) = issues.len().checked_sub(QUALITY_FINDINGS_LIMIT).filter(|&more| more > 0) {
        out.extend([
            String::new(),
            format!("{more} more issues on changed lines are not listed; fix the ones above first."),
        ]);
    }
    if elsewhere > 0 {
        out.extend([
            String::new(),
            format!(
                "{elsewhere} other open issues in the project are not on lines this change added, so they are not \
                 listed."
            ),
        ]);
    }
    out
}

/// The findings to weigh, numbered on from `after`, the last issue's number, within [`QUALITY_FINDINGS_LIMIT`].
fn to_weigh_section(to_weigh: &[Finding], after: usize) -> Vec<String> {
    let mut out = vec![String::new(), "## Findings to weigh".into(), String::new()];
    let room = QUALITY_FINDINGS_LIMIT - after;
    if room == 0 {
        out.push(format!("{} findings to weigh are not listed; answer the issues above first.", to_weigh.len()));
        return out;
    }
    out.extend([QUALITY_TO_WEIGH_NOTE.into(), String::new()]);
    out.extend(to_weigh.iter().take(room).enumerate().map(|(k, f)| numbered(after + k + 1, f)));
    if to_weigh.len() > room {
        out.extend([String::new(), format!("{} more findings to weigh are not listed.", to_weigh.len() - room)]);
    }
    out
}

fn numbered(k: usize, f: &Finding) -> String {
    let at = match (&f.path, f.line) {
        (None, _) => "The change as a whole:".into(),
        (Some(path), None) => format!("`{} (the whole file)`", text::shown_path(path)),
        (Some(path), Some(line)) => format!("`{}:{line}`", text::shown_path(path)),
    };
    one_line(&format!("{k}. {at} {} {}: {}", f.severity, f.rule, f.message))
}

fn tests_section(tests: &[(String, String)]) -> Vec<String> {
    let mut out = vec![String::new(), QUALITY_FAILING_TESTS.into(), String::new()];
    if tests.is_empty() {
        out.push("None.".into());
    }
    out.extend(
        tests
            .iter()
            .take(QUALITY_FINDINGS_LIMIT)
            .map(|(name, detail)| one_line(&format!("- `{name}`: {}", failure_summary(detail)))),
    );
    if tests.len() > QUALITY_FINDINGS_LIMIT {
        out.push(format!("- and {} more.", tests.len() - QUALITY_FINDINGS_LIMIT));
    }
    out
}

/// The environment variable a generated-input test of octoflow's reads its run seed from, and which a failing one
/// names on standard error (octoflow-ai's `engine/src/test_support.rs`), so that [`failure_summary`] keeps the seed.
const RUN_SEED_VARIABLE: &str = "OCTOFLOW_TEST_SEED";

/// What a failing test's line in the quality file says of `detail`, what failed as the test report gave it: its
/// first line, "failed" when it has none; for a Rust panic, whose first line only says where, the message on the line
/// after too; then the first line that names [`RUN_SEED_VARIABLE`], so that the case can be generated again (a run
/// has one seed, so any further such line repeats it). The lines are `detail`'s after [`text::py_strip`], split at
/// `\r\n` and at each of [`text::LINE_BREAKS`]; each part is stripped the same way, an empty one is left out, and the
/// rest are joined by spaces.
pub(crate) fn failure_summary(detail: &str) -> String {
    let mut lines = text::py_strip(detail).split("\r\n").flat_map(|line| line.split(text::LINE_BREAKS));
    let first = lines.next().unwrap_or_default();
    if first.is_empty() {
        return "failed".into();
    }
    let mut parts = vec![first];
    // `thread 'name' panicked at file:line:col:`, since Rust 1.73, which a later Rust gives ` (<thread id>)` after
    // the name.
    let rust_panic = first.starts_with("thread '") && first.contains(" panicked at ") && first.ends_with(':');
    if rust_panic {
        parts.extend(lines.next());
    }
    parts.extend(lines.find(|line| line.contains(RUN_SEED_VARIABLE)));
    let parts: Vec<&str> = parts.into_iter().map(text::py_strip).filter(|part| !part.is_empty()).collect();
    parts.join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_finding_saying_how_many_the_base_had_keeps_its_fingerprint() {
        let plain = Finding {
            path: Some("f.py".into()),
            line: Some(2),
            severity: "error".into(),
            rule: "ruff F841".into(),
            message: "Local variable `n` is assigned to but never used".into(),
        };
        let said = Finding { message: with_base_had(&plain.message, 1), ..plain.clone() };
        assert_eq!(
            said.message,
            "Local variable `n` is assigned to but never used (the base had 1 findings like this one)"
        );
        assert_eq!(finding_fingerprint(&said), finding_fingerprint(&plain));
        // Only the whole ending is left out.
        let other = Finding { message: format!("{} findings like this one)", plain.message), ..plain.clone() };
        assert_ne!(finding_fingerprint(&other), finding_fingerprint(&plain));
    }

    #[test]
    fn the_verdict_is_error_on_a_condition_alone() {
        let finding =
            Finding { path: None, line: None, severity: "warning".into(), rule: "r".into(), message: "m".into() };
        assert_eq!(QualityReport { to_weigh: vec![finding], ..Default::default() }.verdict(), Verdict::Ok);
        assert_eq!(QualityReport { conditions: vec!["c".into()], ..Default::default() }.verdict(), Verdict::Error);
    }

    #[test]
    fn a_failing_test_s_summary_is_its_detail_s_first_line_after_stripping() {
        assert_eq!(failure_summary("  \n Error: 1\r\nline 2"), "Error: 1");
        assert_eq!(failure_summary(" \n\u{1f} "), "failed");
    }

    #[test]
    fn a_rust_panic_s_summary_keeps_its_message_and_its_run_seed() {
        let detail = "thread 'tests::boom' (1600516) panicked at src/lib.rs:6:32:\n\
                      assertion `left == right` failed: sums differ\n  left: 2\n right: 3\n\
                      note: run with `RUST_BACKTRACE=1` environment variable to display a backtrace\n\
                      OCTOFLOW_TEST_SEED=42 was this failing test's run seed\n";
        assert_eq!(
            failure_summary(detail),
            "thread 'tests::boom' (1600516) panicked at src/lib.rs:6:32: \
             assertion `left == right` failed: sums differ OCTOFLOW_TEST_SEED=42 was this failing test's run seed"
        );
        assert_eq!(
            failure_summary("thread 'main' panicked at src/a.rs:1:2:\r\nboom\r\nleft"),
            "thread 'main' panicked at src/a.rs:1:2: boom"
        );
        assert_eq!(
            failure_summary("AssertionError: 3 != 2\nTraceback\n  OCTOFLOW_TEST_SEED=7 \nOCTOFLOW_TEST_SEED=7"),
            "AssertionError: 3 != 2 OCTOFLOW_TEST_SEED=7"
        );
        assert_eq!(
            failure_summary("thread 'a' panicked at a.rs:1:2:\n\nnote: run with"),
            "thread 'a' panicked at a.rs:1:2:"
        );
    }

    #[test]
    fn a_gate_toml_whose_loosenings_could_not_be_compared_says_so_and_lists_none() {
        let report = |loosened| QualityReport {
            edited_config: vec![SETTINGS_FILE.into()],
            loosened: vec![(SETTINGS_FILE.into(), loosened)],
            ..Default::default()
        };
        let uncompared = report(Loosened::Uncompared("does not parse at the base".into()));
        let json: serde_json::Value = serde_json::from_str(&uncompared.json()).unwrap();
        let item = &json["build_config"][0];
        assert!(item.get("loosened").is_none(), "{item}");
        let said = "settings; the change was judged by the edited settings. What the edit loosens could not be \
                    compared: `gate.toml` does not parse at the base.";
        assert!(item["text"].as_str().unwrap().ends_with(said), "{item}");
        assert!(uncompared.markdown().ends_with(&format!("{said}\n")));
        let none = report(Loosened::Listed(vec![]));
        let json: serde_json::Value = serde_json::from_str(&none.json()).unwrap();
        assert!(json["build_config"][0].get("loosened").is_none());
    }

    #[test]
    fn a_loosening_changes_no_verdict() {
        let loosened = Loosened::Listed(vec!["`budgets.mutation` is lowered from 600 to 60".into()]);
        let report =
            |loosened| QualityReport { edited_config: vec![SETTINGS_FILE.into()], loosened, ..Default::default() };
        assert_eq!(report(vec![(SETTINGS_FILE.into(), loosened)]).verdict(), Verdict::Ok);
        assert_eq!(report(vec![]).verdict(), Verdict::Ok);
    }

    #[test]
    fn each_failing_test_is_one_line_of_the_section() {
        let tests = [("t\ra".to_string(), "thread 'a' panicked at a.rs:1:2:\nboom\u{2028}again".to_string())];
        assert_eq!(tests_section(&tests)[3], "- `t\\x0da`: thread 'a' panicked at a.rs:1:2: boom");
    }
}
