//! The misses-change check: the tests a change adds or edits, beside code it adds or edits, that run none of that
//! code. passes-at-base asks whether a changed test needs the change; this asks whether it touches it at all. Each
//! test's reach is its coverage alone: Python's from coverage.py's contexts (python.rs), Go's from a `go test
//! -coverprofile` of it (go.rs), Rust's from a `cargo llvm-cov` run of it (rust.rs). What the three share is here.

mod go;
mod python;
mod rust;
mod rust_dependencies;

use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::path::Path;

use checks::ChangedFile;
use model::Unreadable;

use crate::budget::{Budget, LanguageTimes, BUDGET_REACHED};
use crate::copies::{finding, in_working_tree_copy, sort_by_place};
use crate::diff::ChangedLines;
use crate::report::Finding;
use crate::sources::Sources;
use crate::text;
use crate::timings::BudgetSpent;

use go::go_reach;
use python::python_reach;
use rust::rust_reach;

/// The misses-change check's findings on `sources`, by path and line, a finding on no path or line first; each rule
/// is the check's own, without its name, and each severity "warning".
///
/// For each language whose code under test the change adds or edits lines of code in ([`changed_code`]), reports at
/// its def, fn or func each test of that language the change adds or edits whose coverage reaches none of those lines
/// (rule `misses-change`), naming the files of that code: it tests something the change did not touch. The tests are
/// those passes-at-base picks; their coverage is Python's as [`python_reach`] says, then Rust's as [`rust_reach`] does,
/// then Go's as [`go_reach`] does. A test whose coverage could not be collected or read, whose coverage data measured
/// no file of that code ([`judged`]), or that its run skipped or did not report, is a `not-run` finding at the test
/// saying why, never a `misses-change` one.
///
/// The runs of all three may take `budget` seconds, counted from the start of the check, so that Rust's have what
/// Python's left of them, and Go's what both left; a run the budget stops is a `budget-reached` finding at each test
/// it ran, and each test it leaves unrun a `not-run` one. They run in turn in one copy of the working tree
/// (copies::in_working_tree_copy), made only when one of them has tests to run, so that what a run writes, such as a
/// coverage file, never replaces the build's own. A copy that cannot be made is the one `not-run` finding in place of
/// their runs, and one that cannot be removed afterwards a `not-removed` one.
///
/// `test_contexts`, `--test-contexts`, is a coverage.py data file of the tree's test run with a context per test,
/// absolute: given, Python's tests' coverage is read from it and no Python test runs.
///
/// Gives with the findings how the check spent `budget`, each language's run timed (budget::LanguageTimes).
pub fn misses_change(sources: &Sources, test_contexts: Option<&Path>, budget: u64) -> (Vec<Finding>, BudgetSpent) {
    let budget = Budget::starting_now(budget);
    let times = LanguageTimes::default();
    let (mut out, python) = python_reach(&sources.python, test_contexts, &budget);
    let (rust_found, rust) = rust_reach(&sources.rust, &budget);
    let (go_found, go) = go_reach(&sources.go, &budget);
    out.extend(rust_found.into_iter().chain(go_found));
    let runs = (python.map(|run| times.timing("python", run)).into_iter())
        .chain(rust.map(|run| times.timing("rust", run)))
        .chain(go.map(|run| times.timing("go", run)))
        .collect();
    let unjudged = "the changed tests were not run under coverage";
    out.extend(in_working_tree_copy(sources.python.change, "not-run", unjudged, runs));
    sort_by_place(&mut out);
    let spent = times.spent(&budget, &out);
    (out, spent)
}

/// The lines of code the change adds to `files`, one language's, in the working tree, by path: of each file whose path
/// there `is_code` accepts, the lines the change added that its front end reads as code (model::SourceFile::code_lines)
/// outside test code (model::SourceFile::test_lines), as the untested-edit check counts a line of code. A file with
/// none, or whose working tree side could not be read, is left out.
fn changed_code(files: &[ChangedFile], is_code: impl Fn(&OsStr) -> bool) -> ChangedLines {
    let mut out = ChangedLines::new();
    for file in files {
        let Some(after) = file.after.as_ref().filter(|after| is_code(&after.path)) else {
            continue;
        };
        let Ok(source) = &after.source else { continue };
        let lines: BTreeSet<u32> = (file.added.iter().copied())
            .filter(|n| source.code_lines.contains(n) && !source.test_lines.iter().any(|l| l.holds(*n)))
            .collect();
        if !lines.is_empty() {
            out.insert(after.path.clone(), lines);
        }
    }
    out
}

/// The finding on the test `name`, whose def, fn or func is at `path` and `line`, by `reached`, what its coverage says
/// of `code`, the lines of code of its language the change adds or edits ([`changed_code`]): for each file of `code`
/// the coverage data measured, the lines of `code` the test ran there, none perhaps. None when it ran one of them; a
/// `not-run` finding when the data measured no file of `code`, as when the project's coverage settings leave them all
/// out, since it then tells nothing of the test; else a `misses-change` finding naming every file of `code`, the files
/// it measured deciding: one it did not measure, as one outside the program the test ran, counts as run by no test.
fn judged(path: &OsStr, line: u32, name: &str, code: &ChangedLines, reached: &ChangedLines) -> Option<Finding> {
    if reached.iter().any(|(file, lines)| code.get(file).is_some_and(|code| !code.is_disjoint(lines))) {
        return None;
    }
    let files: Vec<String> = code.keys().map(|file| format!("`{}`", text::shown_path(file))).collect();
    let files = text::series(&files, Some(5));
    if !code.keys().any(|file| reached.contains_key(file)) {
        return Some(unjudged(path, line, name, &format!("the coverage data measured none of {files}")));
    }
    let message = format!(
        "`{name}` runs none of the lines of code the change adds or edits in {files}, so it tests something the change \
         does not touch."
    );
    Some(finding(Some(path), Some(line), "misses-change", message))
}

/// The `not-run` finding on the test `name`, at `path` and `line`, whose reach `why`, a clause, kept from being judged.
fn unjudged(path: &OsStr, line: u32, name: &str, why: &str) -> Finding {
    finding(Some(path), Some(line), "not-run", format!("{why}, so the reach of `{name}` was not judged."))
}

/// The check's finding that `budget` ran out `when`, a clause such as "while it ran `TestX`", stopping `runner`, the
/// tool as it is named, such as "go test": at `place`, a test's path and line, when the run was of one test.
fn budget_reached(budget: &Budget, runner: &str, when: &str, place: Option<(&OsStr, u32)>) -> Finding {
    let message = format!(
        "{runner} was stopped at {} seconds (`--test-reach-budget`) {when}, so its reach was not judged.",
        budget.seconds()
    );
    finding(place.map(|(path, _)| path), place.map(|(_, line)| line), BUDGET_REACHED, message)
}

/// The `not-run` finding on `which`, a changed test as a finding names it, or a group of them, whose run `budget` ran
/// out before: at `place`, the test's path and line, for one test.
fn not_reached(budget: &Budget, which: &str, place: Option<(&OsStr, u32)>) -> Finding {
    let message = format!(
        "the runs under coverage used their {} seconds (`--test-reach-budget`) before they reached {which}, so its \
         reach was not judged.",
        budget.seconds()
    );
    finding(place.map(|(path, _)| path), place.map(|(_, line)| line), "not-run", message)
}

/// The `not-run` finding on a test file the change edits that could not be read, at `path`, for `unreadable`'s reason:
/// the tests in it cannot be told.
fn unread_not_run((path, unreadable): (&OsStr, &Unreadable)) -> Finding {
    let message = format!("{}, so the reach of its tests was not judged.", unreadable.why);
    finding(Some(path), unreadable.line, "not-run", message)
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;

    use super::*;

    #[test]
    fn a_test_misses_the_change_when_it_reaches_no_changed_line_of_code_and_the_data_measured_some() {
        let code: ChangedLines = [("a.py".into(), [3, 4].into()), ("b.py".into(), [9].into())].into();
        let reached = |of: &[(&str, &[u32])]| -> ChangedLines {
            of.iter().map(|(path, lines)| (OsString::from(path), lines.iter().copied().collect())).collect()
        };
        let at = OsStr::new("t.py");
        assert_eq!(judged(at, 1, "test_b", &code, &reached(&[("b.py", &[9])])), None);
        let found = judged(at, 1, "test_c", &code, &reached(&[("a.py", &[]), ("b.py", &[8]), ("c.py", &[3])])).unwrap();
        assert_eq!((found.path.as_deref(), found.line, found.rule.as_str()), (Some(at), Some(1), "misses-change"));
        assert_eq!(
            found.message,
            "`test_c` runs none of the lines of code the change adds or edits in `a.py` and `b.py`, so it tests \
             something the change does not touch."
        );
        // A file the data did not measure counts as run by no test, as long as it measured another.
        let found = judged(at, 1, "test_d", &code, &reached(&[("b.py", &[])])).unwrap();
        assert_eq!((found.line, found.rule.as_str()), (Some(1), "misses-change"));
        let found = judged(at, 1, "test_e", &code, &reached(&[("c.py", &[3])])).unwrap();
        assert_eq!((found.line, found.rule.as_str()), (Some(1), "not-run"));
        assert_eq!(
            found.message,
            "the coverage data measured none of `a.py` and `b.py`, so the reach of `test_e` was not judged."
        );
    }
}
