//! Go's half of the passes-at-base check (mod.rs): the Go tests a change adds or edits, run with go test against the
//! code the change started from.

use std::path::Path;

use checks::Finding;

use crate::budget::{run_in_turn, Budget, Turn};
use crate::copies::{finding, OnCopy, ScratchCopy};
use crate::changed_tests::ChangedTest;
use crate::gotest::{self, Packages, Ran};
use crate::junit::Outcome;
use crate::sources::GoChange;

use super::{budget_reached, not_reached, unread_not_run};

/// Go's findings of the passes-at-base check on `go`, in no order: those it gives before the run at the base, and that
/// run on the check's copy of the base, None when there is no test to run there.
///
/// When the change edits Go code under test ([`GoChange::edits_code`]), runs the Go tests it adds or edits
/// (gotest::changed_tests) against the base's code, by `budget`'s deadline, and reports at its func each one that
/// passed there (rule `passes-at-base`): it does not test the change. A change to the tests alone has no "without the
/// change" to run them in.
///
/// Each package's changed tests run together, once, from the package's directory in the copy, as `go test -json
/// -count=1 -run '^(TestA|TestB)$' .`. A package whose tests do not build there counts as failing each of them, which
/// is what the check expects of a test that needs the change, and gives nothing; so does a test that fails or skips
/// there, or that the run does not report.
///
/// The budget running out is a `budget-reached` finding, and each package after it a `not-run` one. A changed test
/// file that cannot be read or parsed, and a go test that cannot start or tells nothing (gotest::run), are `not-run`
/// findings saying so.
pub(super) fn go_at_base<'a>(go: &'a GoChange, budget: &'a Budget) -> (Vec<Finding>, Option<OnCopy<'a>>) {
    if !go.edits_code() {
        return (vec![], None);
    }
    let (packages, unread) = gotest::changed_tests(go);
    let out = unread.into_iter().map(unread_not_run).collect();
    let run = (!packages.is_empty())
        .then(|| -> OnCopy { Box::new(move |copy| base_run_findings(copy, &packages, budget)) });
    (out, run)
}

/// The findings on `packages`, run within `budget` in `copy`, a copy of the base.
fn base_run_findings(copy: &ScratchCopy, packages: &Packages, budget: &Budget) -> Vec<Finding> {
    run_in_turn(
        packages.iter(),
        |(package, tests)| package_findings(&copy.tree.join(package), &gotest::label(package), tests, budget),
        |(later, _)| not_reached(budget, &gotest::label(later)),
    )
}

/// The findings on `tests`, the changed tests of the package in `dir`, named `label` in findings (gotest::label), run
/// there within `budget`: [`Turn::Stopped`] when the budget was spent before go test started, or go test overran it.
fn package_findings(dir: &Path, label: &str, tests: &[ChangedTest], budget: &Budget) -> Turn {
    let left = budget.left();
    let names: Vec<&str> = tests.iter().map(|t| t.name.as_str()).collect();
    let doing = format!("running the changed tests of {label} at the base");
    let ran = (!left.is_zero()).then(|| gotest::run(dir, &names, &[], left, &doing));
    let outcomes = match ran {
        Some(Ok(Ran::Outcomes(outcomes))) => outcomes,
        Some(Ok(Ran::Unbuilt)) => return Turn::Finished(vec![]),
        None | Some(Err(gotest::Problem { overran: true, .. })) => {
            let when = if left.is_zero() { "before it ran" } else { "while it ran" };
            let found = budget_reached(budget, "go test", &format!("{when} the changed tests of {label}"));
            return Turn::Stopped(vec![found]);
        }
        Some(Err(problem)) => {
            let found = finding(None, None, "not-run", format!("{}; they were not run there.", problem.clause));
            return Turn::Finished(vec![found]);
        }
    };
    let passed = tests.iter().filter(|t| outcomes.get(&t.name) == Some(&Outcome::Passed)).map(|t| {
        let message = format!("`{}` passes without the change, so it does not test it.", t.name);
        finding(Some(t.path.as_os_str()), Some(t.line), "passes-at-base", message)
    });
    Turn::Finished(passed.collect())
}

