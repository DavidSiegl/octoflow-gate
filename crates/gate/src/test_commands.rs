//! The tree's tests, as the gate judges them: by running gate.toml's `[[test]]` commands and reading the reports they
//! write, or by reading the reports `--tests` and `--coverage` name.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::time::Instant;

use crate::junit::{junit_outcomes, Case, JunitPrefix, Outcome, Writer};
use crate::process;
use crate::settings::TestCommand;
use crate::timings::Step;
use crate::Unjudged;

/// What the gate judges of a tree's tests.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct TestResults {
    /// Each test case of the JUnit reports read, report by report, each with its [`Writer`]; None when none was read.
    pub cases: Option<Vec<Case>>,
    /// Whether gate.toml's `[[test]]` commands gave these results; false for the reports `--tests` and `--coverage`
    /// name.
    pub by_commands: bool,
    /// The Cobertura or LCOV reports to read, absolute paths.
    pub coverage: Vec<PathBuf>,
    /// A failed condition for each command whose tests could not be judged.
    pub problems: Vec<String>,
    /// The time each command took to run, its reports' reading included, in the order they ran; none when no command
    /// ran.
    pub steps: Vec<Step>,
}

impl TestResults {
    /// (test, what failed) of each failing case of [`TestResults::cases`]; None when no JUnit report was read.
    pub fn failing(&self) -> Option<Vec<(String, String)>> {
        let failed = |case: &Case| (case.outcome == Outcome::Failed).then(|| (case.name.clone(), case.detail.clone()));
        self.cases.as_ref().map(|cases| cases.iter().filter_map(failed).collect())
    }

    /// The tests' failed conditions: [`TestResults::problems`], then one that counts the failing tests, if any. That of
    /// their coverage is not among them (coverage::NewCoverage::condition).
    pub fn conditions(&self) -> Vec<String> {
        let mut out = self.problems.clone();
        if let Some(failing) = self.failing().filter(|failing| !failing.is_empty()) {
            out.push(format!("{} tests fail; each is listed below.", failing.len()));
        }
        out
    }
}

/// A JUnit report of the tree's tests given on the command line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GivenReport {
    /// Absolute or relative to the current directory.
    pub path: PathBuf,
    /// `--prefixed-tests`' PREFIX, which also says that every case of the report is pytest's; None for `--tests`, whose
    /// report is known by its suites' names.
    pub prefix: Option<JunitPrefix>,
}

impl GivenReport {
    /// The report's cases; errs when it cannot be read.
    fn cases(&self) -> Result<Vec<Case>, Unjudged> {
        let mut cases = junit_outcomes(&crate::paths::abs_path(&self.path))?;
        if self.prefix.is_some() {
            for case in &mut cases {
                case.writer = Writer::Pytest;
                case.prefix = self.prefix.clone();
            }
        }
        Ok(cases)
    }
}

/// What the gate judges of the tests of the work tree at `root`.
///
/// `tests` and `coverage`, JUnit and coverage reports given on the command line, the latter's paths absolute or
/// relative to the current directory, replace `commands` when either is given: a CI that already ran the tests then
/// reads their reports. Otherwise [`run_test_commands`] runs `commands`. Errs when one of `tests` cannot be read, or as
/// [`run_test_commands`] does.
pub fn test_results(
    root: &Path,
    commands: &[TestCommand],
    tests: &[GivenReport],
    coverage: &[PathBuf],
) -> Result<TestResults, Unjudged> {
    if !tests.is_empty() || !coverage.is_empty() || commands.is_empty() {
        let cases = if tests.is_empty() {
            None
        } else {
            let mut cases = vec![];
            for report in tests {
                cases.extend(report.cases()?);
            }
            Some(cases)
        };
        let coverage = coverage.iter().map(|p| crate::paths::abs_path(p)).collect();
        return Ok(TestResults { cases, coverage, ..Default::default() });
    }
    run_test_commands(root, commands)
}

/// Runs each of `commands`, in order, at the top level of the work tree at `root`, as [`process::run_to_stderr`]
/// runs a program, and gives back what the reports of those whose tests could be judged say: the test cases of
/// their JUnit reports, None when none of them names one; their coverage reports; and a failed condition for each
/// command whose tests could not be judged, whose reports are not read.
///
/// Before a command runs, the reports it names are removed, so that one an earlier run left is never read. Its tests
/// could not be judged when it cannot start, when it leaves a report it names missing, or a JUnit report that cannot
/// be read, or when it exits non-zero while its JUnit reports list no failing test: then what failed was not a test.
/// A coverage report is read later, by coverage::new_coverage. The commands take as long as they take. Errs when a
/// report cannot be removed.
pub fn run_test_commands(root: &Path, commands: &[TestCommand]) -> Result<TestResults, Unjudged> {
    let mut results = TestResults { by_commands: true, ..Default::default() };
    for command in commands {
        for report in command.junit.iter().chain(&command.coverage) {
            match std::fs::remove_file(root.join(report)) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                    return Err(Unjudged(format!(
                        "cannot remove {report}, which the test command {} writes: {e}",
                        command.name
                    )))
                }
                _ => {}
            }
        }
        let start = Instant::now();
        let done = run_test_command(root, command);
        results.steps.push(Step::test(&command.name, start.elapsed()));
        match done {
            Err(problem) => results
                .problems
                .push(format!("The test command `{}` {problem}, so its tests were not judged.", command.name)),
            Ok(found) => {
                if !command.junit.is_empty() {
                    results.cases.get_or_insert_with(Vec::new).extend(found);
                }
                results.coverage.extend(command.coverage.iter().map(|report| root.join(report)));
            }
        }
    }
    Ok(results)
}

/// Runs `command` as [`run_test_commands`] says: the test cases of its JUnit reports, `command` their writer, or why
/// its tests could not be judged, a clause after "The test command `name`".
fn run_test_command(root: &Path, command: &TestCommand) -> Result<Vec<Case>, String> {
    let argv: Vec<&OsStr> = command.command.iter().map(OsStr::new).collect();
    let status = process::run_to_stderr(&argv, root).map_err(|e| format!("could not start: {}", strerror(&e)))?;
    for report in command.junit.iter().chain(&command.coverage) {
        if !root.join(report).is_file() {
            return Err(format!("wrote no `{report}`, which gate.toml names as its report"));
        }
    }
    let writer = Writer::Command { runs_pytest: command.runs_pytest, platform: command.platform };
    let mut found = vec![];
    for report in &command.junit {
        let cases = junit_outcomes(&root.join(report))
            .map_err(|_| format!("left `{report}`, which gate.toml names as its report, unreadable as JUnit"))?;
        found.extend(cases.into_iter().map(|case| Case { writer, prefix: command.junit_prefix.clone(), ..case }));
    }
    if status != 0 && !found.iter().any(|case| case.outcome == Outcome::Failed) {
        return Err(format!("exited {status}, but its JUnit reports list no failing test"));
    }
    Ok(found)
}

/// The system's words for `e`, as Python's `OSError.strerror` gives them: "No such file or directory" without
/// Rust's " (os error 2)".
fn strerror(e: &std::io::Error) -> String {
    let said = e.to_string();
    match said.rfind(" (os error ") {
        Some(k) => said[..k].to_string(),
        None => said,
    }
}

#[cfg(test)]
mod tests {
    use model::Platform;

    use super::*;
    use crate::scratch::ScratchDir;

    fn command(name: &str, script: &str, junit: &[&str], coverage: &[&str]) -> TestCommand {
        TestCommand {
            name: name.into(),
            command: ["sh", "-c", script].map(String::from).to_vec(),
            junit: junit.iter().map(|s| s.to_string()).collect(),
            coverage: coverage.iter().map(|s| s.to_string()).collect(),
            runs_pytest: false,
            junit_prefix: None,
            platform: None,
            list: None,
        }
    }

    #[test]
    fn each_command_is_judged_by_what_it_leaves() {
        let root = ScratchDir::new();
        // A report an earlier run left, which the run must not read.
        std::fs::write(root.join("stale.xml"), "<testsuite/>").unwrap();
        let failing = r#"<testsuite><testcase classname="t" name="x"><failure message="m"/></testcase></testsuite>"#;
        let commands = [
            command("ok", "echo '<testsuite/>' > j.xml; echo cov > c.xml", &["j.xml"], &["c.xml"]),
            command("fails", &format!("echo '{failing}' > f.xml; exit 1"), &["f.xml"], &[]),
            command("stale", "true", &["stale.xml"], &[]),
            command("broken", "echo '<testsuite/>' > b.xml; exit 101", &["b.xml"], &[]),
            command("garbled", "echo '<' > g.xml", &["g.xml"], &[]),
            TestCommand { command: vec!["gate-no-such-program".into()], ..command("missing", "", &[], &[]) },
        ];
        let results = run_test_commands(&root, &commands).unwrap();
        let ran: Vec<&str> = results.steps.iter().map(|step| step.name.as_str()).collect();
        assert_eq!(ran, ["ok", "fails", "stale", "broken", "garbled", "missing"]);
        assert_eq!(results.failing(), Some(vec![("t.x".into(), "m".into())]));
        assert_eq!(results.coverage, [root.join("c.xml")]);
        assert_eq!(
            results.problems,
            [
                "The test command `stale` wrote no `stale.xml`, which gate.toml names as its report, so its tests \
                 were not judged.",
                "The test command `broken` exited 101, but its JUnit reports list no failing test, so its tests were \
                 not judged.",
                "The test command `garbled` left `g.xml`, which gate.toml names as its report, unreadable as JUnit, \
                 so its tests were not judged.",
                "The test command `missing` could not start: No such file or directory, so its tests were not judged.",
            ]
        );
    }

    #[test]
    fn each_case_carries_the_command_that_wrote_its_report() {
        let root = ScratchDir::new();
        let case = |class: &str| format!("echo '<testsuite><testcase classname=\"{class}\" name=\"x\"/></testsuite>'");
        let pytest = command("pytest", &format!("{} > p.xml", case("tests.test_a")), &["p.xml"], &[]);
        let nextest = command("nextest", &format!("{} > n.xml", case("calc")), &["n.xml"], &[]);
        let platform = Platform::named("linux/386");
        let commands = [TestCommand { runs_pytest: true, ..pytest }, TestCommand { platform, ..nextest }];
        let results = run_test_commands(&root, &commands).unwrap();
        let writers: Vec<(&str, Writer)> =
            results.cases.iter().flatten().map(|case| (case.name.as_str(), case.writer)).collect();
        let marked = Writer::Command { runs_pytest: true, platform: None };
        let expected = [("tests.test_a.x", marked), ("calc.x", Writer::Command { runs_pytest: false, platform })];
        assert_eq!(writers, expected);
    }
}
