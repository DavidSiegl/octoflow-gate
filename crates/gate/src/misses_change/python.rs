//! Python's half of the misses-change check (mod.rs): each changed Python test's reach, as coverage.py's contexts
//! record it, from `--test-contexts` or from a run of the changed tests under pytest-cov.

use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::path::Path;

use crate::budget::{Budget, Turn};
use crate::copies::{failed, OnCopy, ScratchCopy};
use crate::diff::ChangedLines;
use crate::junit::{junit_outcomes, Outcome};
use crate::pytest::{self, changed_tests, junit_case, node_parts, Group, Tests};
use crate::report::Finding;
use crate::sources::PythonChange;
use crate::test_contexts::{self, Recorded};

use super::{budget_reached, changed_code, judged, not_reached, unjudged, unread_not_run};

/// What the runs under coverage are doing, as their problems name it.
const RUNNING: &str = "running the changed tests under coverage";

/// Python's findings of the misses-change check on `python`, in no order: those it gives before any run, and the run
/// on the check's copy of the working tree, None when there is no test to run there.
///
/// When the change adds or edits lines of Python code under test (mod.rs's changed_code), judges each Python test it
/// touched (pytest::changed_tests) by the lines of that code coverage.py records it running, as pytest-cov's
/// `--cov-context=test` records each test's lines under its node id, every parameter set of it counted, and as mod.rs's
/// judged weighs them.
///
/// With `test_contexts`, the absolute path of such a data file of the tree's test run, the record is that file, read
/// as test_contexts::read_suite reads it, and no test runs: a file that cannot tell it, and a test it records no
/// context of, are each a `not-run` finding at the test's def.
///
/// Without it, the changed tests run in the check's copy, once for each pytest configuration they fall under
/// (pytest::groups), by the judged project's Python (change::Change::python), with pytest-cov measuring the copy into
/// a data file of the run's own, under coverage.py's ctrace core, which records each line for every test that runs it.
/// They run until `budget`'s deadline; a stop there is a `budget-reached` finding at each test of the run it stopped,
/// and each test of the configurations after it a `not-run` one. A test the run skipped or did not report is a
/// `not-run` finding at its def, and so is each test of a run whose pytest cannot start or fails otherwise, as one
/// without pytest-cov does on its options, writes no report, or writes a data file that cannot be read. A changed test
/// file that cannot be read or parsed is a `not-run` finding on the file.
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
    match test_contexts::read_suite(&change.python, &change.root, data_file, &spans) {
        Ok(recorded) => out.extend(recorded_findings(&recorded, &paths, &tests, &code, false)),
        Err(why) => out.extend(each_unjudged(&tests, &format!("`--test-contexts` could not tell its reach: {why}"))),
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
/// record of the spans whose files are `paths`, from the tree's top, says of each, as mod.rs's judged judges it; their
/// paths are as `tests` keys them. A test `recorded` holds no context of is a `not-run` finding, unless `ran`, which
/// says a run's report has each of `tests` running: then it ran none of the lines the file measured.
fn recorded_findings(
    recorded: &Recorded,
    paths: &[&OsStr],
    tests: &Tests,
    code: &ChangedLines,
    ran: bool,
) -> Vec<Finding> {
    let mut out = vec![];
    for ((path, name), line) in tests {
        let ids: BTreeSet<&String> = (recorded.tests.iter())
            .filter(|id| {
                let (id_path, id_name, _) = node_parts(OsStr::new(id));
                id_path == *path && id_name == *name
            })
            .collect();
        if ids.is_empty() && !ran {
            out.push(unjudged(path, *line, name, "the coverage data records no context of it"));
            continue;
        }
        let mut reached = ChangedLines::new();
        for (file, span_tests) in paths.iter().zip(&recorded.reached) {
            let Some(span_tests) = span_tests else { continue };
            let lines = reached.entry(file.to_os_string()).or_default();
            if span_tests.iter().any(|id| ids.contains(id)) {
                // The span's lines are all lines of code the change adds: reaching one of them is enough.
                lines.extend(&code[*file]);
            }
        }
        out.extend(judged(path, *line, name, code, &reached));
    }
    out
}

/// A `not-run` finding on each of `tests`, at its def, whose reach `why`, a clause, kept from being judged.
fn each_unjudged(tests: &Tests, why: &str) -> Vec<Finding> {
    tests.iter().map(|((path, name), line)| unjudged(path, *line, name, why)).collect()
}

/// [`python_reach`]'s findings on `tests`, run under coverage in `copy`, within `budget` for all the runs, and judged
/// by `code`: once for each pytest configuration the changed test files take there, one after another while the
/// budget lasts, with each run's TMPDIR, JUnit report and data file in the copy's scratch directory, and the copy's
/// code ahead of an editable install's (pytest::copy_python_path). Each test whose configuration cannot be told is a
/// `not-run` finding.
fn run_findings(
    python: &PythonChange,
    copy: &ScratchCopy,
    tests: &Tests,
    code: &ChangedLines,
    budget: &Budget,
) -> Vec<Finding> {
    let (tree, tmp) = (&copy.tree, &copy.scratch);
    let scratch = tmp.join("pytest-tmp");
    if let Err(e) = std::fs::create_dir(&scratch) {
        return each_unjudged(tests, &format!("{}; it was not run under coverage", failed("make", &scratch, &e)));
    }
    let files: BTreeSet<OsString> = tests.keys().map(|(path, _)| path.clone()).collect();
    let grouping = match pytest::groups(&python.change.python, tree, tmp, &files) {
        Ok(grouping) => grouping,
        Err(why) => return each_unjudged(tests, &why),
    };
    let python_path = pytest::copy_python_path(tree, &[]);
    // No bytecode: a test that imports through a tracked link out of the tree would write it there.
    let env = [
        ("TMPDIR", scratch.as_os_str()),
        ("PYTHONDONTWRITEBYTECODE", OsStr::new("1")),
        ("COVERAGE_CORE", OsStr::new("ctrace")),
        ("PYTHONPATH", python_path.as_os_str()),
    ];
    let spans = spans(code);
    let paths: Vec<&OsStr> = spans.iter().map(|(path, _, _)| *path).collect();
    let in_copy: Vec<OsString> = paths.iter().map(|path| tree.join(path).into_os_string()).collect();
    let in_copy: Vec<(&OsStr, u32, u32)> =
        in_copy.iter().zip(&spans).map(|(path, (_, first, last))| (path.as_os_str(), *first, *last)).collect();
    let run = Run { tree, tmp, env: &env, spans: &in_copy, paths: &paths, code, budget };
    // As budget::run_in_turn runs projects, but each test of a group the budget leaves unrun is a finding of its own.
    let (mut out, mut stopped) = (vec![], false);
    for unplaced in &grouping.unplaced {
        let own = tests.iter().filter(|((path, _), _)| unplaced.paths.contains(path));
        out.extend(own.map(|((path, name), line)| unjudged(path, *line, name, &unplaced.why)));
    }
    for (n, group) in grouping.groups.iter().enumerate() {
        let own = group.own(tests);
        if stopped {
            let unrun =
                own.iter().map(|((path, name), line)| not_reached(budget, &format!("`{name}`"), Some((path, *line))));
            out.extend(unrun.map(|f| group.in_tree(f)));
            continue;
        }
        match run.group_findings(n, group, &own) {
            Turn::Finished(found) => out.extend(found),
            Turn::Stopped(found) => {
                out.extend(found);
                stopped = true;
            }
        }
    }
    out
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
    /// by `group`'s configuration; one pytest does not collect is a `not-run` finding, and keeps none of the others
    /// from running, as its id on pytest's command line would. The findings' paths are from the tree's top
    /// (pytest::Group::in_tree).
    /// [`Turn::Stopped`] when the budget stopped the run, or left no time to start it.
    fn group_findings(&self, n: usize, group: &Group, tests: &Tests) -> Turn {
        let in_tree = |found: Vec<Finding>| found.into_iter().map(|f| group.in_tree(f)).collect::<Vec<_>>();
        let reached = |when: &str| {
            let each = tests.iter().map(|((path, name), line)| {
                let when = format!("{when} `{name}` under coverage");
                budget_reached(self.budget, "pytest", &when, Some((path, *line)))
            });
            Turn::Stopped(in_tree(each.collect()))
        };
        let not_run = |why: String| Turn::Finished(in_tree(each_unjudged(tests, &why)));
        let left = self.budget.left();
        if left.is_zero() {
            return reached("before it ran");
        }
        let problem = |problem: pytest::Problem, when: &str| match problem.stopped {
            Some(_) => reached(when),
            None => not_run(problem.clause),
        };
        let collected: BTreeSet<(OsString, String)> = match pytest::collect(&group.setup, tests, left, self.env) {
            Ok(ids) => ids.iter().map(|id| node_parts(id)).map(|(path, name, _)| (path, name)).collect(),
            Err(e) => return problem(e, "before it ran"),
        };
        let (tests, uncollected): (Tests, Tests) =
            tests.iter().map(|(test, line)| (test.clone(), *line)).partition(|(test, _)| collected.contains(test));
        let mut out = each_unjudged(&uncollected, "pytest does not collect it");
        if tests.is_empty() {
            return Turn::Finished(in_tree(out));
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
        let ran = match pytest::run(&group.setup, RUNNING, &args, self.budget.left(), &[0, 1], &env) {
            Ok(ran) => ran,
            Err(e) => return problem(e, "while it ran"),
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
        let mut judged = Tests::new();
        for (((path, name), line), id) in tests.iter().zip(&ids) {
            match ran_test(id) {
                true => _ = judged.insert((path.clone(), name.clone()), *line),
                false => {
                    out.push(unjudged(path, *line, name, "the run under coverage skipped it or did not report it"))
                }
            }
        }
        if !judged.is_empty() {
            // pytest-cov ran at the copy's top; the node ids are from the configuration's directory.
            let setup = &group.setup;
            match test_contexts::read(&setup.python, &data_file, self.spans, &setup.top, &setup.root) {
                Ok(recorded) => out.extend(recorded_findings(&recorded, self.paths, &judged, self.code, true)),
                Err(why) => {
                    out.extend(each_unjudged(&judged, &format!("the run under coverage could not tell it: {why}")))
                }
            }
        }
        Turn::Finished(in_tree(out))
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
