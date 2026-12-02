//! JUnit XML reports of a tree's tests, such as pytest's `--junitxml` and cargo-nextest's.

use std::path::Path;

use crate::xml;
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

/// (test, outcome, what failed or why it was skipped) for each test case of the JUnit report at `report`, the test
/// named `classname.name`; "" for Passed, and for a skip whose reason the report does not give.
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
pub fn junit_outcomes(report: &Path) -> Result<Vec<(String, Outcome, String)>, Unjudged> {
    let shown = || crate::text::shown_path(report.as_os_str());
    let doc = xml::parse_file(report).map_err(|e| Unjudged(format!("cannot read the test report {}: {e}", shown())))?;
    let mut out = vec![];
    for case in doc.descendants("testcase") {
        let name = format!("{}.{}", case.get("classname").unwrap_or(""), case.get("name").unwrap_or(""));
        let name = name.trim_matches('.').to_string();
        if let Some(failed) = case.child("failure").or_else(|| case.child("error")) {
            let detail = what_failed(failed.get("message").unwrap_or(""), &failed.text);
            out.push((name, Outcome::Failed, detail));
        } else if let Some(skipped) = case.child("skipped") {
            let xfail = skipped.get("type") == Some("pytest.xfail");
            let why = skip_reason(skipped.get("message").unwrap_or(""), &skipped.text);
            out.push((name, if xfail { Outcome::Xfailed } else { Outcome::Skipped }, why));
        } else {
            out.push((name, Outcome::Passed, String::new()));
        }
    }
    Ok(out)
}

/// (binary id, the test's path in its target) of `case`, a test case of cargo-nextest's JUnit report as
/// [`junit_outcomes`] names it: `calc::cli.tests::parses` is the test `tests::parses` of the binary `calc::cli`, the
/// target `cli` of the package `calc`, and `calc.adds` the test `adds` of `calc`'s library. None for a case with no
/// binary id, which no nextest report holds.
pub fn nextest_case(case: &str) -> Option<(&str, &str)> {
    case.rsplit_once('.')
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
    fn each_case_s_outcome() {
        let dir = ScratchDir::new();
        let path = dir.join("junit.xml");
        std::fs::write(
            &path,
            r#"<testsuites><testsuite>
            <testcase classname="t.T" name="a"><failure message="boom">trace</failure></testcase>
            <testcase classname="t.T" name="b"><error>only text</error></testcase>
            <testcase name="c"><skipped type="pytest.xfail"/></testcase>
            <testcase classname="t" name="d"><skipped/></testcase>
            <testcase classname="t" name="f">
                <skipped type="pytest.skip" message="no network">t.py:3: no network</skipped></testcase>
            <testcase classname="m" name="TestG"><skipped
                message="=== RUN   TestG&#xA;    g_test.go:5: later&#xA;--- SKIP: TestG (0.00s)&#xA;"></skipped></testcase>
            <testcase classname="t" name="h"><skipped>only text</skipped></testcase>
            <testcase classname="t" name="e"/>
            </testsuite></testsuites>"#,
        )
        .unwrap();
        let got = junit_outcomes(&path).unwrap();
        assert_eq!(
            got,
            [
                ("t.T.a".into(), Outcome::Failed, "boom".into()),
                ("t.T.b".into(), Outcome::Failed, "only text".into()),
                ("c".into(), Outcome::Xfailed, "".into()),
                ("t.d".into(), Outcome::Skipped, "".into()),
                ("t.f".into(), Outcome::Skipped, "no network".into()),
                ("m.TestG".into(), Outcome::Skipped, "g_test.go:5: later".into()),
                ("t.h".into(), Outcome::Skipped, "only text".into()),
                ("t.e".into(), Outcome::Passed, "".into()),
            ]
        );
        assert_eq!(failing_tests(&path).unwrap().len(), 2);
        std::fs::write(&path, "<testsuite>").unwrap();
        assert!(failing_tests(&path).unwrap_err().0.starts_with("cannot read the test report "));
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
