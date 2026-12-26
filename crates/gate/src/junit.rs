//! JUnit XML reports of a tree's tests, such as pytest's `--junitxml` and cargo-nextest's.

use std::path::Path;
use std::time::Duration;

use model::Platform;

use crate::xml::{self, Element};
use crate::Unjudged;

/// What became of one test case.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// A failure or an error.
    Failed,
    /// Failed as an xfail mark expected: pytest's `<skipped type="pytest.xfail">`.
    Xfailed,
    /// Any other skip.
    Skipped,
    Passed,
}

/// One test case of a JUnit report, as [`junit_outcomes`] reads it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Case {
    /// The test, named `classname.name` with any dot at either end trimmed.
    pub name: String,
    pub outcome: Outcome,
    /// What failed, or why the test was skipped; "" for Passed, and for a skip whose reason the report does not give.
    pub detail: String,
    /// How long the case ran, its `time` attribute; None when the report gives none, or one that is no number of
    /// seconds at least 0.
    pub time: Option<Duration>,
    /// What wrote the report that held it.
    pub writer: Writer,
    /// What the caller of the gate says the names of the report's cases open with before a test's path in the tree;
    /// None when it says nothing.
    pub prefix: Option<JunitPrefix>,
}

impl Case {
    /// The name as pytest gives it to a test of the tree, opening with the test's path or its last parts: `name`
    /// without [`Case::prefix`]. None when `name` does not open with the prefix, so that the case is no test's of the
    /// tree, as that of a file beside it under a rootdir above both.
    pub fn name_in_tree(&self) -> Option<&str> {
        match &self.prefix {
            Some(prefix) => prefix.removed_from(&self.name),
            None => Some(&self.name),
        }
    }
}

/// What pytest's JUnit classnames open with before a test's path in the tree, dotted, as it is stated to the gate:
/// `unit` for `--junit-prefix=unit`, or the directories from a rootdir above the tree down to its top. It is never
/// worked out from the names, which do not tell a prefix from the directories of another file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JunitPrefix(String);

impl JunitPrefix {
    /// The prefix `text`, dots at either end aside, as [`Case::name`] has none; None when nothing but dots and
    /// whitespace is in it.
    pub fn stated(text: &str) -> Option<JunitPrefix> {
        let prefix = text.trim_matches('.');
        prefix.contains(|c: char| c != '.' && !c.is_whitespace()).then(|| JunitPrefix(prefix.to_string()))
    }

    /// `name`, a [`Case::name`], without the prefix and the dots after it, two before a hidden directory; None when it
    /// does not open with the prefix as whole parts.
    fn removed_from<'n>(&self, name: &'n str) -> Option<&'n str> {
        let after = name.strip_prefix(self.0.as_str())?.strip_prefix('.')?;
        Some(after.trim_start_matches('.'))
    }
}

impl std::fmt::Display for JunitPrefix {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// What the gate knows of what wrote a JUnit report.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Writer {
    /// Nothing: no command of gate.toml's wrote it, and its suites name no runner the gate knows, as pytest's under a
    /// `junit_suite_name` of the project's own.
    Unknown,
    /// pytest, by its suite's name, unless a package of another runner's bears it, of a report `--tests` names or one
    /// of the gate's own runs; or as `--prefixed-tests` says of the report it names, whatever its suites are named.
    Pytest,
    /// cargo-nextest, by its suites' name; of the same reports as `Pytest`.
    Nextest,
    /// The gate.toml `[[test]]` command that names it, whatever its suites are named; `runs_pytest` is that command's
    /// settings::TestCommand::runs_pytest, `platform` its settings::TestCommand::platform.
    Command { runs_pytest: bool, platform: Option<Platform> },
}

impl Writer {
    /// Whether the cases of its reports are pytest's; None when the gate cannot tell.
    pub fn is_pytest(self) -> Option<bool> {
        match self {
            Writer::Unknown => None,
            Writer::Pytest => Some(true),
            Writer::Nextest => Some(false),
            Writer::Command { runs_pytest, .. } => Some(runs_pytest),
        }
    }

    /// The platform the tests of its reports were built for; None when the gate cannot tell, as for a report `--tests`
    /// names, which may come from any.
    pub fn platform(self) -> Option<Platform> {
        match self {
            Writer::Command { platform, .. } => platform,
            Writer::Unknown | Writer::Pytest | Writer::Nextest => None,
        }
    }
}

/// Each test case of the JUnit report at `report`, in the report's order, its writer the one the report's
/// suites name: never a [`Writer::Command`], which only the caller that ran the command knows. Nor does it know of a
/// prefix: [`Case::prefix`] is None.
///
/// What failed is a failure's or an error's message, else, when the message is blank, its text. A message that the
/// text opens with gives way to the text, which says more: cargo-nextest's message is only a panic's first line,
/// `thread '…' panicked at <file>:<line>:<col>`, and its text goes on with the panic's message and what the test
/// printed on standard error after it. A message that says no more than that the test failed, as gotestsum's
/// `Failed`, gives way to the text without the lines `go test -v` frames a test's output with (`=== RUN`, `--- FAIL:`
/// and the like), unless nothing but whitespace is left of it, as of a `t.Fail()` that logged nothing: so it opens
/// with the test's own first line, such as a `t.Errorf`'s or, for a package that does not compile, gotestsum's
/// `FAIL <package> [build failed]`. Why a test was skipped is the skip's message, else its text, either without
/// `go test -v`'s framing, as gotestsum puts a `t.Skip`'s output in the message, and trimmed. Errs when the report
/// cannot be read or parsed.
pub fn junit_outcomes(report: &Path) -> Result<Vec<Case>, Unjudged> {
    let shown = || crate::text::shown_path(report.as_os_str());
    let doc = xml::parse_file(report).map_err(|e| Unjudged(format!("cannot read the test report {}: {e}", shown())))?;
    let mut out = vec![];
    for (case, writer) in cases_with_writers(&doc) {
        let name = format!("{}.{}", case.get("classname").unwrap_or(""), case.get("name").unwrap_or(""));
        let name = name.trim_matches('.').to_string();
        let seconds: Option<f64> = case.get("time").and_then(|t| t.trim().parse().ok());
        let time = seconds.and_then(|s| Duration::try_from_secs_f64(s).ok());
        let (outcome, detail) = if let Some(failed) = case.child("failure").or_else(|| case.child("error")) {
            (Outcome::Failed, what_failed(failed.get("message").unwrap_or(""), &failed.text))
        } else if let Some(skipped) = case.child("skipped") {
            let xfail = skipped.get("type") == Some("pytest.xfail");
            let why = skip_reason(skipped.get("message").unwrap_or(""), &skipped.text);
            (if xfail { Outcome::Xfailed } else { Outcome::Skipped }, why)
        } else {
            (Outcome::Passed, String::new())
        };
        out.push(Case { name, outcome, detail, time, writer, prefix: None });
    }
    Ok(out)
}

/// Every `testcase` of the JUnit report `doc`, in document order, each with the runner that the outermost of the
/// elements around it to name one names: a report holds pytest's suite beside another runner's when a CI merged theirs,
/// and nextest names a suite after its binary, so a crate `pytest` has one of pytest's name inside nextest's own.
fn cases_with_writers(doc: &Element) -> Vec<(&Element, Writer)> {
    let mut out = vec![];
    let mut stack = vec![(doc, Writer::Unknown)];
    while let Some((element, around)) = stack.pop() {
        let writer = if around == Writer::Unknown { writer_named_by(element) } else { around };
        if element.name == "testcase" {
            out.push((element, writer));
        }
        stack.extend(element.children.iter().rev().map(|child| (child, writer)));
    }
    out
}

/// The runner whose default name `element`, one of a JUnit report, bears: pytest names its one suite, by its
/// `junit_suite_name`, and cargo-nextest the element around its suites, by its `report-name`. gotestsum's reports name
/// packages alone, one of which can be `pytest` ([`is_a_package_s`]).
fn writer_named_by(element: &Element) -> Writer {
    match (element.name.as_str(), element.get("name")) {
        ("testsuite", Some("pytest")) if !is_a_package_s(element) => Writer::Pytest,
        ("testsuites", Some("nextest-run")) => Writer::Nextest,
        _ => Writer::Unknown,
    }
}

/// Whether `suite`, a `testsuite`, is named after a package, as gotestsum's, go-junit-report's and cargo-nextest's are:
/// by gotestsum's `go.version` property, which the suite of a package that did not build has too, or by a case whose
/// classname is the suite's name, as all three give each case of a Go package or a Rust library. pytest gives such a
/// case, under a `--junit-prefix` of the suite's name, to a module it skipped whole or could not collect. So on a suite
/// that names its host, as pytest's and go-junit-report's do, a case that was skipped or is an error tells nothing.
fn is_a_package_s(suite: &Element) -> bool {
    let properties = suite.child("properties").map_or(&[][..], |p| &p.children[..]);
    let can_be_pytests = suite.get("hostname").is_some();
    let tells_a_package = |case: &Element| {
        let module_s = can_be_pytests && (case.child("skipped").is_some() || case.child("error").is_some());
        case.name == "testcase" && case.get("classname") == suite.get("name") && !module_s
    };
    properties.iter().any(|property| property.get("name") == Some("go.version"))
        || suite.children.iter().any(tells_a_package)
}

/// (binary id, the test's path in its target) of `case`, a test case of cargo-nextest's JUnit report as
/// [`junit_outcomes`] names it: `calc::cli.tests::parses` is the test `tests::parses` of the binary `calc::cli`, the
/// target `cli` of the package `calc`, and `calc.adds` the test `adds` of `calc`'s library. None for a case with no
/// binary id, which no nextest report holds.
pub fn nextest_case(case: &str) -> Option<(&str, &str)> {
    case.rsplit_once('.')
}

/// The path in its target of `case`, a case of cargo-nextest's report, as [`nextest_case`] splits its name; the whole
/// name of one with no binary id.
pub fn nextest_path(case: &Case) -> &str {
    nextest_case(&case.name).map_or(case.name.as_str(), |(_, path)| path)
}

/// What failed, of a failing test case whose failure or error has `message` and `text`, "" for one it lacks, as
/// [`junit_outcomes`] gives it.
fn what_failed(message: &str, text: &str) -> String {
    let message_said = message.trim();
    if message_said.is_empty() || text.trim_start().starts_with(message_said) {
        return text.to_string();
    }
    if message_said.eq_ignore_ascii_case("failed") {
        let output = without_go_test_framing(text);
        if !output.trim().is_empty() {
            return output;
        }
    }
    message.to_string()
}

/// Why a test was skipped, by its skip's `message` and `text`, "" for one it lacks, as [`junit_outcomes`] gives it.
fn skip_reason(message: &str, text: &str) -> String {
    let said = if message.trim().is_empty() { text } else { message };
    without_go_test_framing(said).trim().to_string()
}

/// `output` without the lines with which `go test -v` announces a test or its result: `=== RUN`, `=== PAUSE`,
/// `=== CONT`, `=== NAME`, and `--- FAIL:`, `--- PASS:`, `--- SKIP:` with any indentation a subtest gives them.
fn without_go_test_framing(output: &str) -> String {
    const FRAMING: [&str; 7] =
        ["=== RUN ", "=== PAUSE ", "=== CONT ", "=== NAME ", "--- FAIL: ", "--- PASS: ", "--- SKIP: "];
    output.split_inclusive('\n').filter(|line| !FRAMING.iter().any(|f| line.trim_start().starts_with(f))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scratch::ScratchDir;
    use crate::test_commands::TestResults;

    /// (test, what failed) of each failing case of the report at `report`, as TestResults::failing gives them.
    fn failing_tests(report: &Path) -> Result<Vec<(String, String)>, Unjudged> {
        let results = TestResults { cases: Some(junit_outcomes(report)?), ..TestResults::default() };
        Ok(results.failing().unwrap_or_default())
    }

    #[test]
    fn a_nextest_case_is_its_binary_id_and_its_test_s_path() {
        assert_eq!(nextest_case("calc::cli.tests::parses"), Some(("calc::cli", "tests::parses")));
        assert_eq!(nextest_case("calc.adds"), Some(("calc", "adds")));
        assert_eq!(nextest_case("adds"), None);
    }

    #[test]
    fn a_stated_prefix_is_removed_as_whole_parts() {
        let in_tree = |prefix: &str, name: &str| {
            let prefix = JunitPrefix::stated(prefix).unwrap();
            prefix.removed_from(name).map(str::to_string)
        };
        assert_eq!(in_tree("unit", "unit.tests.test_a.test_x"), Some("tests.test_a.test_x".into()));
        assert_eq!(in_tree("a.b.", "a.b..tests.test_a"), Some("tests.test_a".into()));
        assert_eq!(in_tree(".hidden", "hidden.tests.test_a"), Some("tests.test_a".into()));
        // Once, though the tree holds a directory of its name.
        assert_eq!(in_tree("unit", "unit..unit.test_a"), Some("unit.test_a".into()));
        for name in ["units.test_a", "tests.unit.test_a", "unit"] {
            assert_eq!(in_tree("unit", name), None, "{name}");
        }
        for nothing in ["", " ", "..", ". ."] {
            assert_eq!(JunitPrefix::stated(nothing), None, "{nothing:?}");
        }
    }

    #[test]
    fn each_case_s_outcome() {
        let dir = ScratchDir::new();
        let path = dir.join("junit.xml");
        std::fs::write(
            &path,
            r#"<testsuites><testsuite>
            <testcase classname="t.T" name="a" time="1.5"><failure message="boom">trace</failure></testcase>
            <testcase classname="t.T" name="b" time="-1"><error>only text</error></testcase>
            <testcase name="c"><skipped type="pytest.xfail"/></testcase>
            <testcase classname="t" name="d"><skipped/></testcase>
            <testcase classname="t" name="f">
                <skipped type="pytest.skip" message="no network">t.py:3: no network</skipped></testcase>
            <testcase classname="m" name="TestG"><skipped
                message="=== RUN   TestG&#xA;    g_test.go:5: later&#xA;--- SKIP: TestG (0.00s)&#xA;"></skipped></testcase>
            <testcase classname="t" name="h"><skipped>only text</skipped></testcase>
            <testcase classname="t" name="e" time=" 0.25 "/>
            <testcase classname="t" name="g" time="soon"/>
            </testsuite></testsuites>"#,
        )
        .unwrap();
        let got: Vec<_> = junit_outcomes(&path)
            .unwrap()
            .into_iter()
            .map(|c| (c.name, c.outcome, c.detail, c.time.map(|t| t.as_millis())))
            .collect();
        assert_eq!(
            got,
            [
                ("t.T.a".into(), Outcome::Failed, "boom".into(), Some(1500)),
                ("t.T.b".into(), Outcome::Failed, "only text".into(), None),
                ("c".into(), Outcome::Xfailed, "".into(), None),
                ("t.d".into(), Outcome::Skipped, "".into(), None),
                ("t.f".into(), Outcome::Skipped, "no network".into(), None),
                ("m.TestG".into(), Outcome::Skipped, "g_test.go:5: later".into(), None),
                ("t.h".into(), Outcome::Skipped, "only text".into(), None),
                ("t.e".into(), Outcome::Passed, "".into(), Some(250)),
                ("t.g".into(), Outcome::Passed, "".into(), None),
            ]
        );
        assert_eq!(failing_tests(&path).unwrap().len(), 2);
        std::fs::write(&path, "<testsuite>").unwrap();
        assert!(failing_tests(&path).unwrap_err().0.starts_with("cannot read the test report "));
    }

    #[test]
    fn a_case_s_writer_is_the_runner_the_outermost_suite_names() {
        let dir = ScratchDir::new();
        let path = dir.join("junit.xml");
        let writers = |report: &str| -> Vec<(String, Writer)> {
            std::fs::write(&path, report).unwrap();
            junit_outcomes(&path).unwrap().into_iter().map(|c| (c.name, c.writer)).collect()
        };
        // Merged by a CI: pytest's suite, one of pytest's under a name of the project's own, and nextest's whole report.
        let merged = r#"<testsuites name="ci">
            <testsuite name="pytest"><testcase name="a"/></testsuite>
            <testsuite name="unit"><testcase name="b"/></testsuite>
            <testsuites name="nextest-run"><testsuite name="calc"><testcase name="c"/></testsuite></testsuites>
            <testsuite><testcase name="d"/></testsuite></testsuites>"#;
        assert_eq!(
            writers(merged),
            [
                ("a".into(), Writer::Pytest),
                ("b".into(), Writer::Unknown),
                ("c".into(), Writer::Nextest),
                ("d".into(), Writer::Unknown),
            ]
        );
        // The suite of a crate named pytest.
        let crate_named_pytest = r#"<testsuites name="nextest-run"><testsuite name="pytest"><testcase name="a"/>
            </testsuite></testsuites>"#;
        assert_eq!(writers(crate_named_pytest), [("a".into(), Writer::Nextest)]);
        // The packages named pytest of a nextest report under a report-name of the project's own, and of gotestsum's, one
        // that ran and one that did not build, whose case names no package.
        let package_named_pytest = r#"<testsuites name="ci"><testsuite name="pytest">
            <testcase classname="pytest" name="a"/></testsuite></testsuites>"#;
        assert_eq!(writers(package_named_pytest), [("pytest.a".into(), Writer::Unknown)]);
        let gotestsum_s = |cases: &str| {
            format!(
                r#"<testsuites><testsuite name="pytest"><properties><property name="go.version" value="go1.27.4"/>
                </properties>{cases}</testsuite></testsuites>"#
            )
        };
        let ran = gotestsum_s(r#"<testcase classname="pytest" name="TestA"/>"#);
        assert_eq!(writers(&ran), [("pytest.TestA".into(), Writer::Unknown)]);
        let unbuilt = gotestsum_s(r#"<testcase classname="" name="TestMain"/>"#);
        assert_eq!(writers(&unbuilt), [("TestMain".into(), Writer::Unknown)]);
        // A report may have a suite as its root, as older pytests wrote it.
        assert_eq!(
            writers(r#"<testsuite name="pytest"><testcase name="a"/></testsuite>"#),
            [("a".into(), Writer::Pytest)]
        );
    }

    #[test]
    fn a_message_the_text_opens_with_gives_way_to_the_text() {
        let dir = ScratchDir::new();
        let path = dir.join("junit.xml");
        std::fs::write(
            &path,
            "<testsuites><testsuite>\
             <testcase classname=\"probe\" name=\"tests::boom\">\
             <failure message=\"thread &apos;tests::boom&apos; (16) panicked at src/lib.rs:6:32\" \
             type=\"test failure with exit code 101\">\
             thread &apos;tests::boom&apos; (16) panicked at src/lib.rs:6:32:&#xA;sums differ&#xA;\
             OCTOFLOW_TEST_SEED=42 was this failing test&apos;s run seed</failure></testcase>\
             <testcase classname=\"t\" name=\"a\"><failure message=\"AssertionError\">def test_a():&#xA;\
             E   AssertionError</failure></testcase>\
             <testcase classname=\"t\" name=\"b\"><failure message=\" \">boom</failure></testcase>\
             </testsuite></testsuites>",
        )
        .unwrap();
        assert_eq!(
            failing_tests(&path).unwrap(),
            [
                (
                    "probe.tests::boom".into(),
                    "thread 'tests::boom' (16) panicked at src/lib.rs:6:32:\nsums differ\n\
                     OCTOFLOW_TEST_SEED=42 was this failing test's run seed"
                        .into()
                ),
                ("t.a".into(), "AssertionError".into()),
                ("t.b".into(), "boom".into()),
            ]
        );
    }

    #[test]
    fn a_message_that_only_says_failed_gives_way_to_the_output_without_go_test_s_framing() {
        let dir = ScratchDir::new();
        let path = dir.join("junit.xml");
        std::fs::write(
            &path,
            "<testsuites><testsuite>\
             <testcase classname=\"example.com/calc\" name=\"TestAdd\"><failure message=\"Failed\" type=\"\">\
             === RUN   TestAdd&#xA;=== PAUSE TestAdd&#xA;=== CONT  TestAdd&#xA;    calc_test.go:6: got 2, want 3&#xA;\
             --- FAIL: TestAdd (0.00s)&#xA;</failure></testcase>\
             <testcase classname=\"\" name=\"TestMain\"><failure message=\"Failed\" type=\"\">\
             FAIL&#x9;example.com/calc/bad [build failed]&#xA;</failure></testcase>\
             <testcase classname=\"t\" name=\"a\"><failure message=\" failed \"></failure></testcase>\
             <testcase classname=\"t\" name=\"b\"><failure message=\"Failed\">=== RUN   b&#xA;--- FAIL: b (0.00s)&#xA;\
             </failure></testcase>\
             </testsuite></testsuites>",
        )
        .unwrap();
        let got = failing_tests(&path).unwrap();
        assert_eq!(
            got,
            [
                ("example.com/calc.TestAdd".into(), "    calc_test.go:6: got 2, want 3\n".into()),
                ("TestMain".into(), "FAIL\texample.com/calc/bad [build failed]\n".into()),
                ("t.a".into(), " failed ".into()),
                ("t.b".into(), "Failed".into()),
            ]
        );
    }
}
