//! Go's half of the misses-change check (mod.rs): each changed Go test's reach, from a `go test -coverprofile` run of
//! it alone.

use std::path::{Path, PathBuf};

use crate::budget::{run_in_turn, Budget, Turn};
use crate::changed_tests::ChangedTest;
use crate::copies::{OnCopy, ScratchCopy};
use crate::coverage::covered_lines;
use crate::diff::ChangedLines;
use crate::gotest::{self, Ran};
use crate::junit::Outcome;
use crate::languages::GO_MANIFEST;
use crate::report::Finding;
use crate::sources::{project_dir, GoChange};

use super::{budget_reached, changed_code, judged, not_reached, unjudged, unread_not_run};

/// Go's findings of the misses-change check on `go`, in no order: those it gives before any run, and the runs on the
/// check's copy of the working tree, None when there is no test to run there.
///
/// When the change adds or edits lines of Go code under test (mod.rs's changed_code), runs each Go test it touched
/// (gotest::changed_tests) alone, one after another, from its package's directory in the copy, as `go test -json
/// -count=1 -coverprofile=<file> -coverpkg=<its module>/... -run '^TestX$' .`, so that the profile counts every
/// package of the test's module, and judges the test by the lines of that code the profile covers (coverage::
/// covered_lines), as mod.rs's judged weighs them.
///
/// The runs go on until `budget`'s deadline; a test whose run the budget stops, or leaves no time to start, is a
/// `budget-reached` finding at its func, and each test after it a `not-run` one. A test the run skipped or did not
/// report, one whose package's tests do not build, a go test that cannot start or tells nothing (gotest::run), and a
/// profile that cannot be read are `not-run` findings at its func saying so; so is a changed test file that cannot be
/// read or parsed, on the file.
pub(super) fn go_reach<'a>(go: &'a GoChange, budget: &'a Budget) -> (Vec<Finding>, Option<OnCopy<'a>>) {
    let code = changed_code(&go.files, |p| go.is_code(p));
    if code.is_empty() {
        return (vec![], None);
    }
    let (packages, unread) = gotest::changed_tests(go);
    let out = unread.into_iter().map(unread_not_run).collect();
    let tests: Vec<(PathBuf, ChangedTest)> =
        packages.into_iter().flat_map(|(dir, tests)| tests.into_iter().map(move |t| (dir.clone(), t))).collect();
    let run =
        (!tests.is_empty()).then(|| -> OnCopy { Box::new(move |copy| run_findings(copy, &tests, &code, budget)) });
    (out, run)
}

/// The findings on `tests`, each with its package's directory from the tree's top, run in turn in `copy` within
/// `budget` and judged by `code`.
fn run_findings(
    copy: &ScratchCopy,
    tests: &[(PathBuf, ChangedTest)],
    code: &ChangedLines,
    budget: &Budget,
) -> Vec<Finding> {
    run_in_turn(
        tests.iter().enumerate(),
        |(n, (dir, t))| {
            let profile = copy.scratch.join(format!("go-{n}.out"));
            test_findings(&copy.tree, dir, t, &profile, code, budget)
        },
        |(_, (_, later))| not_reached(budget, &format!("`{}`", later.name), Some((&later.path, later.line))),
    )
}

/// The findings on `t`, a test of the package in `dir`, a directory from the top of `tree`, the copy, run there
/// within `budget`, writing its profile to `profile`, and judged by `code`: [`Turn::Stopped`] when the budget was
/// spent before go test started, or go test overran it.
fn test_findings(
    tree: &Path,
    dir: &Path,
    t: &ChangedTest,
    profile: &Path,
    code: &ChangedLines,
    budget: &Budget,
) -> Turn {
    let place = Some((t.path.as_os_str(), t.line));
    let not_run = |why: &str| Turn::Finished(vec![unjudged(&t.path, t.line, &t.name, why)]);
    let left = budget.left();
    let module = match project_dir(tree, &t.path, GO_MANIFEST) {
        Ok(Some(module)) => module,
        Ok(None) => return not_run("no go.mod lies above its file"),
        Err(unstatable) => {
            return not_run(&format!("its module cannot be told, since the gate cannot stat {unstatable}"))
        }
    };
    let up = dir.strip_prefix(module).map_or(0, |below| below.components().count());
    let packages = if up == 0 { "./...".to_string() } else { format!("{}...", "../".repeat(up)) };
    let flags = [format!("-coverprofile={}", profile.display()), format!("-coverpkg={packages}")];
    let flags: Vec<&str> = flags.iter().map(String::as_str).collect();
    let doing = format!("running `{}` under coverage", t.name);
    let ran = (!left.is_zero()).then(|| gotest::run(&tree.join(dir), &[&t.name], &flags, left, &doing));
    let outcome = match ran {
        Some(Ok(Ran::Outcomes(outcomes))) => outcomes.get(&t.name).copied(),
        Some(Ok(Ran::Unbuilt)) => return not_run("its package's tests do not build in the copy of the working tree"),
        None | Some(Err(gotest::Problem { overran: true, .. })) => {
            let when = if left.is_zero() { "before it ran" } else { "while it ran" };
            return Turn::Stopped(vec![budget_reached(budget, "go test", &format!("{when} `{}`", t.name), place)]);
        }
        Some(Err(problem)) => return not_run(&problem.clause),
    };
    if !matches!(outcome, Some(Outcome::Passed | Outcome::Failed)) {
        return not_run("go test skipped it or did not report it");
    }
    match covered_lines(profile, tree, code) {
        Ok(reached) => Turn::Finished(judged(&t.path, t.line, &t.name, code, &reached).into_iter().collect()),
        Err(why) => not_run(&why),
    }
}
