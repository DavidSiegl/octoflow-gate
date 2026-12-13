//! Python's half of the misses-change check (mod.rs): each changed Python test's reach, as coverage.py's contexts
//! record it, from `--test-contexts` or from a run of the changed tests under pytest-cov.

use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::path::Path;

use crate::budget::{run_in_turn, Budget, Turn};
use crate::copies::{failed, finding, OnCopy, ScratchCopy};
use crate::diff::ChangedLines;
use crate::junit::{junit_outcomes, Outcome};
use crate::pytest::{self, changed_tests, junit_case, labels, node_parts, Group, Tests};
use crate::report::Finding;
use crate::sources::PythonChange;
use crate::test_contexts::{self, Recorded};

use super::{budget_reached, changed_code, misses, not_reached, unjudged, unread_not_run};

/// What the runs under coverage are doing, as their problems name it.
const RUNNING: &str = "running the changed tests under coverage";

/// Python's findings of the misses-change check on `python`, in no order: those it gives before any run, and the run
/// on the check's copy of the working tree, None when there is no test to run there.
///
/// When the change adds or edits lines of Python code under test (mod.rs's changed_code), judges each Python test it
/// touched (pytest::changed_tests) by the lines of that code coverage.py records it running, as pytest-cov's
/// `--cov-context=test` records each test's lines under its node id, every parameter set of it counted.
///
/// With `test_contexts`, the absolute path of such a data file of the tree's test run, the record is that file, read
/// as test_contexts::read reads it, and no test runs: a file that cannot tell it is one `not-run` finding saying why,
/// and a test it records no context of a `not-run` finding at its def.
///
/// Without it, the changed tests run in the check's copy, once for each pytest configuration they fall under
/// (pytest::groups), by the judged project's Python (change::Change::python), with pytest-cov measuring the copy into
/// a data file of the run's own, under coverage.py's ctrace core, which records each line for every test that runs it.
/// They run until `budget`'s deadline; a stop there is a `budget-reached` finding saying when, and the configurations
/// after it are each a `not-run` finding. A test the run skipped or did not report is a `not-run` finding at its def;
/// a pytest that cannot start or fails otherwise, as one without pytest-cov does on its options, a report it does not
/// write and a data file that cannot be read are each one `not-run` finding on the configuration's tests. A changed
/// test file that cannot be read or parsed is a `not-run` finding too.
pub(super) fn python_reach<'a>(
    python: &'a PythonChange,
    test_contexts: Option<&'a Path>,
    budget: &'a Budget,
) -> (Vec<Finding>, Option<OnCopy<'a>>) {
    let code = changed_code(&python.files, |p| python.is_code(p));
    if code.is_empty() {
        return (vec![], None);
    }
    let (tests, unreadable) = changed_tests(python);
    let mut out: Vec<Finding> =
        unreadable.iter().map(|(path, unreadable)| unread_not_run((path, unreadable))).collect();
    if tests.is_empty() {
        return (out, None);
    }
    let Some(data_file) = test_contexts else {
        let run: OnCopy = Box::new(move |copy| run_findings(python, copy, &tests, &code, budget));
        return (out, Some(run));
    };
    let change = python.change;
    let spans = spans(&code);
    let paths: Vec<&OsStr> = spans.iter().map(|(path, _, _)| *path).collect();
    match test_contexts::read(&change.python, &change.root, data_file, &spans) {
        Ok(recorded) => out.extend(recorded_findings(&recorded, &paths, &tests, &code)),
        Err(why) => {
            let message = format!("`--test-contexts` could not tell the changed Python tests' reach: {why}.");
            out.push(finding(None, None, "not-run", message));
        }
    }
    (out, None)
}

/// The spans of `code`, each run of consecutive lines of a file, as (its path, its first line, its last line), in
/// order.
fn spans(code: &ChangedLines) -> Vec<(&OsStr, u32, u32)> {
    let mut out: Vec<(&OsStr, u32, u32)> = vec![];
    for (path, lines) in code {
        for &n in lines {
            match out.last_mut() {
                Some((last_path, _, last)) if *last_path == path.as_os_str() && *last + 1 == n => *last = n,
                _ => out.push((path.as_os_str(), n, n)),
            }
        }
    }
    out
}

/// The findings on `tests`, keyed by their paths as the node ids `recorded` holds name them, by what `recorded`, the
/// record of the spans whose files are `paths`, from the tree's top, says of each: `misses-change` when it records
/// the test running none of `code`, and `not-run` when it records no context of it. Their paths are as `tests` keys
/// them.
fn recorded_findings(recorded: &Recorded, paths: &[&OsStr], tests: &Tests, code: &ChangedLines) -> Vec<Finding> {
    let mut out = vec![];
    for ((path, name), line) in tests {
        let ids: BTreeSet<&String> = (recorded.tests.iter())
            .filter(|id| {
                let (id_path, id_name, _) = node_parts(OsStr::new(id));
                id_path == *path && id_name == *name
            })
            .collect();
        if ids.is_empty() {
            out.push(unjudged(path, *line, name, "the coverage data records no context of it"));
            continue;
        }
        let mut reached = ChangedLines::new();
        for (file, span_tests) in paths.iter().zip(&recorded.reached) {
            if span_tests.as_ref().is_some_and(|span_tests| span_tests.iter().any(|id| ids.contains(id))) {
                // The span's lines are all lines of code the change adds: reaching one of them is enough.
                reached.entry(file.to_os_string()).or_default().extend(&code[*file]);
            }
        }
        out.extend(misses(path, *line, name, code, &reached));
    }
    out
}

/// [`python_reach`]'s findings on `tests`, run under coverage in `copy`, within `budget` for all the runs, and judged
/// by `code`: once for each pytest configuration the changed test files take there, one after another while the
/// budget lasts, with each run's TMPDIR, JUnit report and data file in the copy's scratch directory.
fn run_findings(
    python: &PythonChange,
    copy: &ScratchCopy,
    tests: &Tests,
    code: &ChangedLines,
    budget: &Budget,
) -> Vec<Finding> {
    let whole = |why: String| {
        vec![finding(None, None, "not-run", format!("{why}; the changed Python tests were not run under coverage."))]
    };
    let (tree, tmp) = (&copy.tree, &copy.scratch);
    let scratch = tmp.join("pytest-tmp");
    if let Err(e) = std::fs::create_dir(&scratch) {
        return whole(failed("make", &scratch, &e));
    }
    let files: BTreeSet<OsString> = tests.keys().map(|(path, _)| path.clone()).collect();
    let groups = match pytest::groups(&python.change.python, tree, tmp, &files) {
        Ok(groups) => groups,
        Err(e) => return whole(format!("could not write an empty pytest configuration for the runs: {e}")),
    };
    // No bytecode: a test that imports through a tracked link out of the tree would write it there.
    let env = [
        ("TMPDIR", scratch.as_os_str()),
        ("PYTHONDONTWRITEBYTECODE", OsStr::new("1")),
        ("COVERAGE_CORE", OsStr::new("ctrace")),
    ];
    let spans = spans(code);
    let paths: Vec<&OsStr> = spans.iter().map(|(path, _, _)| *path).collect();
    let in_copy: Vec<OsString> = paths.iter().map(|path| tree.join(path).into_os_string()).collect();
    let in_copy: Vec<(&OsStr, u32, u32)> =
        in_copy.iter().zip(&spans).map(|(path, (_, first, last))| (path.as_os_str(), *first, *last)).collect();
    let run = Run { tree, tmp, env: &env, spans: &in_copy, paths: &paths, code, budget };
    run_in_turn(
        groups.iter().zip(labels(&groups)).enumerate(),
        |(n, (group, label))| run.group_findings(n, group, &group.own(tests), label.as_deref()),
        |(_, (later, _))| not_reached(budget, &later.label(), None),
    )
}

/// What every group's run under coverage shares.
struct Run<'a> {
    /// The copy's top, measured by each run.
    tree: &'a Path,
    /// The copy's scratch directory, where each run's report and data file go.
    tmp: &'a Path,
    /// The variables each pytest run takes beside process::tool_env's.
    env: &'a [(&'a str, &'a OsStr)],
    /// The spans of the changed code, by their absolute paths in the copy, as test_contexts::read is given them.
    spans: &'a [(&'a OsStr, u32, u32)],
    /// The path of each span's file from the tree's top, in the same order.
    paths: &'a [&'a OsStr],
    /// The changed lines of code the tests are judged by.
    code: &'a ChangedLines,
    /// The time all the runs have, the check's.
    budget: &'a Budget,
}

impl Run<'_> {
    /// The findings on `tests`, the `n`th group's, keyed by their paths from `group`'s directory, run under coverage
    /// by `group`'s configuration; the findings' paths are from the tree's top (pytest::Group::in_tree).
    /// [`Turn::Stopped`] when the budget stopped the run, or left no time to start it. `label` names the group's tests
    /// in a finding about all of them (pytest::labels).
    fn group_findings(&self, n: usize, group: &Group, tests: &Tests, label: Option<&str>) -> Turn {
        let which = label.unwrap_or("the changed Python tests");
        let reached = |when: &str| {
            Turn::Stopped(vec![budget_reached(self.budget, "pytest", &format!("{when} {which} under coverage"), None)])
        };
        let not_run = |why: String| {
            Turn::Finished(vec![finding(None, None, "not-run", format!("{why}; the reach of {which} was not judged."))])
        };
        let left = self.budget.left();
        if left.is_zero() {
            return reached("before it ran");
        }
        let (report, data_file) = (self.tmp.join(format!("pytest-{n}.xml")), self.tmp.join(format!("coverage-{n}")));
        let ids: Vec<OsString> = tests.keys().map(|(path, name)| node_id(path, name)).collect();
        let option = |name: &str, set_to: &OsStr| {
            let mut option = OsString::from(name);
            option.push(set_to);
            option
        };
        let mut args: Vec<OsString> =
            ["-p", "no:randomly", "--cov-context=test", "--cov-report="].map(OsString::from).into();
        args.push(option("--cov=", self.tree.as_os_str()));
        args.push(option("--junitxml=", report.as_os_str()));
        args.extend(ids.iter().map(|id| group.setup.argument(id)));
        let mut env = self.env.to_vec();
        env.push(("COVERAGE_FILE", data_file.as_os_str()));
        let ran = match pytest::run(&group.setup, RUNNING, &args, left, &[0, 1], &env) {
            Ok(ran) => ran,
            Err(pytest::Problem { stopped: Some(_), .. }) => return reached("while it ran"),
            Err(problem) => return not_run(problem.clause),
        };
        let cases = match junit_outcomes(&report) {
            Ok(cases) => cases,
            Err(e) => {
                return not_run(format!(
                    "pytest, {RUNNING}, wrote no report the gate can read ({}): {}",
                    e.0,
                    ran.said()
                ))
            }
        };
        // Whether each test ran a case that it did not skip, by its node id's JUnit name, which a case's name is, or
        // is followed by its parameters.
        let ran_test = |id: &OsStr| {
            let named = junit_case(id);
            cases.iter().any(|case| {
                case.outcome != Outcome::Skipped
                    && case.name.strip_prefix(&named).is_some_and(|rest| rest.is_empty() || rest.starts_with('['))
            })
        };
        let (mut out, mut judged) = (vec![], Tests::new());
        for (((path, name), line), id) in tests.iter().zip(&ids) {
            match ran_test(id) {
                true => _ = judged.insert((path.clone(), name.clone()), *line),
                false => out.push(group.in_tree(unjudged(
                    path,
                    *line,
                    name,
                    "the run under coverage skipped it or did not report it",
                ))),
            }
        }
        if judged.is_empty() {
            return Turn::Finished(out);
        }
        let recorded = match test_contexts::read(&group.setup.python, &group.setup.root, &data_file, self.spans) {
            Ok(recorded) => recorded,
            Err(why) => return not_run(format!("the run under coverage could not tell it: {why}")),
        };
        let found = recorded_findings(&recorded, self.paths, &judged, self.code);
        out.extend(found.into_iter().map(|f| group.in_tree(f)));
        Turn::Finished(out)
    }
}

/// The pytest node id of the test `name`, a qualified name such as `TestC.test_m`, in the file at `path`, as pytest
/// takes it on its command line: `path::TestC::test_m`, every parameter set of it.
fn node_id(path: &OsStr, name: &str) -> OsString {
    let mut id = path.to_os_string();
    for part in name.split('.') {
        id.push("::");
        id.push(part);
    }
    id
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_spans_of_changed_code_are_its_runs_of_consecutive_lines() {
        let code: ChangedLines = [("a.py".into(), [2, 3, 4, 7].into()), ("b.py".into(), [1].into())].into();
        let at = |path: &'static str, first, last| (OsStr::new(path), first, last);
        assert_eq!(spans(&code), [at("a.py", 2, 4), at("a.py", 7, 7), at("b.py", 1, 1)]);
    }

    #[test]
    fn a_test_s_node_id_names_its_class_and_method() {
        assert_eq!(node_id(OsStr::new("tests/t.py"), "TestC.test_m"), "tests/t.py::TestC::test_m");
        assert_eq!(node_id(OsStr::new("t.py"), "test_f"), "t.py::test_f");
    }
}
