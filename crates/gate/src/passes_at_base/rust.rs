//! Rust's half of the passes-at-base check (mod.rs): the Rust tests a change adds or edits, run with cargo-nextest
//! against the code the change started from.

use std::ffi::OsStr;
use std::path::Path;

use checks::Finding;

use crate::budget::{run_in_turn, Budget, Turn};
use crate::built_tests::BuiltTests;
use crate::cargo_targets::{write_nextest_config, CopyOf, CrateLayout, Target, Unplaced};
use crate::changed_tests::{changed_tests, ChangedTest};
use crate::copies::{finding, OnCopy, ScratchCopy};
use crate::junit::{junit_outcomes, nextest_path, Outcome};
use crate::process::{run_with, Extras};
use crate::rust_test::{told_by_build, RustTest};
use crate::sources::RustChange;
use crate::{text, Unjudged};

use super::{budget_reached, not_reached, unread_not_run};

/// The profile of the nextest configuration the runs at the base take (cargo_targets::write_nextest_config).
const NEXTEST_PROFILE: &str = "gate-base";

/// cargo-nextest's exit status when the tests could not be built (nextest-metadata's `NextestExitCode::BUILD_FAILED`).
/// Cargo exits with it for any error, rustc's among them.
const NEXTEST_BUILD_FAILED: i32 = 101;

/// Rust's findings of the check on `rust`, in no order: those it gives before the run at the base, and that run on the
/// check's copy of the base, None when there is no test to run there.
///
/// When the change edits Rust code under test ([`RustChange::edits_code`]), runs the Rust tests it adds or edits
/// (changed_tests::changed_tests) against the base's code with cargo-nextest, by `budget`'s deadline, and reports at
/// its fn each one that passed there (rule `passes-at-base`): it does not test the change. A change to the tests
/// alone has no "without the change" to run them in.
///
/// A test in a file the change also edits outside its test code, its items marked `#[cfg(test)]`, cannot be separated
/// from the code it tests: it is a `not-run` finding at its fn. Each Cargo target the tests are in
/// ([`CrateLayout::targets`]) is built and run on its own, `cargo nextest run` filtered to its tests, `--locked` when
/// the base tracks its workspace's Cargo.lock (the rule of crate::clippy), with a target directory of its own outside
/// the copy; one whose tests do not compile there counts as failing, which is what the check expects of a test that
/// needs the change, and gives nothing. A test the run did not report, as one a cfg leaves out at the base, gives
/// nothing, and one built in several targets is reported only when it passed in each.
///
/// The budget running out is a `budget-reached` finding, and each target after it a `not-run` one. A changed test
/// file that does not parse, a test whose target cannot be placed, and a cargo-nextest that cannot start or fails
/// otherwise are `not-run` findings saying so.
pub(super) fn rust_at_base<'a>(rust: &'a RustChange, budget: &'a Budget) -> (Vec<Finding>, Option<OnCopy<'a>>) {
    if !rust.edits_code() {
        return (vec![], None);
    }
    let (tests, unread) = changed_tests(rust.change, &rust.files, |_| true);
    let mut out: Vec<Finding> = unread.into_iter().map(unread_not_run).collect();
    let mut separable = vec![];
    for t in tests {
        if !rust.is_code(&t.path) {
            separable.push(t);
        } else {
            let message = format!(
                "`{}` is in a file whose code the change also edits outside its `#[cfg(test)]` items, so it cannot be \
                 run apart from the code it tests, at the base.",
                t.name
            );
            out.push(finding(Some(t.path.as_os_str()), Some(t.line), "not-run", message));
        }
    }
    let run = (!separable.is_empty())
        .then(|| -> OnCopy { Box::new(move |copy| base_run_findings(copy, &separable, budget)) });
    (out, run)
}

/// The findings on `tests`, built and run within `budget` in `copy`, a copy of the base, with the runs' target
/// directory and nextest configuration in its scratch directory.
fn base_run_findings(copy: &ScratchCopy, tests: &[ChangedTest], budget: &Budget) -> Vec<Finding> {
    let (tree, dir) = (&copy.tree, &copy.scratch);
    let (config, store) = (dir.join("nextest.toml"), dir.join("nextest"));
    if let Err(e) = write_nextest_config(&config, &store, NEXTEST_PROFILE) {
        let message = format!(
            "could not configure nextest for the run at the base: {e}; the changed Rust tests were \
                               not run there."
        );
        return vec![finding(None, None, "not-run", message)];
    }
    let mut out = vec![];
    let layout = match CrateLayout::of(tree, budget, CopyOf::Base) {
        Ok(layout) => layout,
        Err(e) => {
            let message = format!(
                "could not read the copy of the base's Rust files: {e}; the changed Rust tests were \
                                   not run there."
            );
            out.push(finding(None, None, "not-run", message));
            return out;
        }
    };
    let (placed, groups) = group_by_target(layout, tests, budget);
    out.extend(placed);
    let run = Run { tree, target_dir: &dir.join("cargo-target"), config: &config, store: &store };
    out.extend(run_groups(&run, &groups, tests, budget));
    out
}

/// A Cargo target with the changed tests it builds, each by its index in the changed tests and as the target has it.
type Group = (Target, Vec<(usize, RustTest)>);

/// The Cargo targets that build `tests`, as `layout` places their files, each in the order its first test comes, with
/// the tests it builds; and a `not-run` finding for each test no target builds. When `cargo metadata` is stopped at
/// `budget`'s deadline, there are no targets to run: the findings are then a `budget-reached` one and a `not-run` one
/// for each target placed before it.
fn group_by_target(mut layout: CrateLayout, tests: &[ChangedTest], budget: &Budget) -> (Vec<Finding>, Vec<Group>) {
    let (mut out, mut groups): (Vec<Finding>, Vec<Group>) = (vec![], vec![]);
    for (i, t) in tests.iter().enumerate() {
        let targets = match layout.targets(t) {
            Ok(targets) => targets,
            Err(Unplaced::Unbuilt(why)) => {
                let message = format!("`{}` was not run at the base: {why}.", t.name);
                out.push(finding(Some(t.path.as_os_str()), Some(t.line), "not-run", message));
                continue;
            }
            Err(Unplaced::Stopped(at)) => {
                out.push(budget_reached(budget, "cargo metadata", &format!("while it read the Cargo targets at {at}")));
                out.extend(groups.iter().map(|(target, _)| not_reached(budget, &target.label())));
                return (out, vec![]);
            }
        };
        for (target, test) in targets {
            match groups.iter_mut().find(|(seen, _)| *seen == target) {
                Some((_, mine)) => mine.push((i, test)),
                None => groups.push((target, vec![(i, test)])),
            }
        }
    }
    (out, groups)
}

/// The findings of running `groups`, [`group_by_target`]'s of `tests`, as [`run_target`] runs one, in turn, within
/// `budget`. A test built in several targets, as a module two integration tests share, passes at the base only if it
/// passes in each of them. When the budget stops a run, each target after it is a `not-run` finding, and a test of
/// the stopped target or a later one did not pass; one built only in targets that finished is judged by them.
fn run_groups(run: &Run, groups: &[Group], tests: &[ChangedTest], budget: &Budget) -> Vec<Finding> {
    // For each group, whether each of its tests passed there, in its order; None for a target whose run did not
    // finish or was not made.
    let mut outcomes: Vec<Option<Vec<bool>>> = vec![None; groups.len()];
    let mut out = run_in_turn(
        groups.iter().zip(&mut outcomes),
        |((target, mine), outcome)| {
            let there: Vec<_> = mine.iter().map(|(_, test)| test).collect();
            match run_target(run, target, &there, budget) {
                Ran::Outcomes(each) => {
                    *outcome = Some(each);
                    Turn::Finished(vec![])
                }
                Ran::NotRun(f) => Turn::Finished(vec![f]),
                Ran::Stopped(f) => Turn::Stopped(vec![f]),
            }
        },
        |((later, _), _)| not_reached(budget, &later.label()),
    );
    // Whether each test passed in every target that builds it; false for one in no target.
    let mut passed = vec![false; tests.len()];
    for (_, mine) in groups {
        mine.iter().for_each(|&(i, _)| passed[i] = true);
    }
    for ((_, mine), outcome) in groups.iter().zip(outcomes) {
        match outcome {
            Some(each) => mine.iter().zip(each).for_each(|(&(i, _), ok)| passed[i] &= ok),
            None => mine.iter().for_each(|&(i, _)| passed[i] = false),
        }
    }
    let found = tests.iter().zip(passed).filter(|(_, ok)| *ok).map(|(t, _)| {
        let message = format!("`{}` passes without the change, so it does not test it.", t.name);
        finding(Some(t.path.as_os_str()), Some(t.line), "passes-at-base", message)
    });
    out.extend(found);
    out
}

/// Where the runs at the base build and what they read.
struct Run<'a> {
    /// The copy of the base.
    tree: &'a Path,
    /// Cargo's target directory, outside the copy.
    target_dir: &'a Path,
    /// The nextest configuration [`write_nextest_config`] wrote, and the store it names.
    config: &'a Path,
    store: &'a Path,
}

/// What running a target's changed tests at the base came to.
enum Ran {
    /// Whether each test passed, in the order the tests were given: every case nextest reported under its name
    /// passed. A test nextest did not report, as one a cfg leaves out, did not pass, nor did any of a target whose
    /// tests do not compile, which is what the check expects of tests that need the change.
    Outcomes(Vec<bool>),
    /// The `not-run` finding saying why the tests were not judged.
    NotRun(Finding),
    /// The `budget-reached` finding of the budget that stopped the run.
    Stopped(Finding),
}

/// The outcome of `tests`, each as `target` has it, built and run there with cargo-nextest as `run` says, within
/// `budget`.
fn run_target(run: &Run, target: &Target, tests: &[&RustTest], budget: &Budget) -> Ran {
    let reached = |when: String| Ran::Stopped(budget_reached(budget, "cargo nextest", &when));
    let not_run = |message: String| Ran::NotRun(finding(None, None, "not-run", message));
    if budget.left().is_zero() {
        return reached(format!("before it built {}", target.label()));
    }
    let mut selection: Vec<&OsStr> = vec![];
    if target.locked {
        selection.push(OsStr::new("--locked"));
    }
    selection.extend([OsStr::new("--target-dir"), run.target_dir.as_os_str(), OsStr::new("--config-file")]);
    selection.extend([run.config.as_os_str(), OsStr::new("--profile"), OsStr::new(NEXTEST_PROFILE)]);
    selection.extend(target.args.iter().map(OsStr::new));
    let dir = run.tree.join(&target.package);
    let env = [("CARGO_TERM_COLOR", OsStr::new("never"))];
    let tests = told_by_build(tests, || {
        let list = ["cargo", "nextest", "list", "--message-format", "json"].map(OsStr::new);
        BuiltTests::listed(&[&list[..], &selection].concat(), &dir, &env, budget)
    });
    let left = budget.left();
    if left.is_zero() {
        return reached(format!("while it built {}", target.label()));
    }
    let mut filter: Vec<String> = tests.iter().map(|t| t.filter()).collect();
    filter.sort();
    filter.dedup();
    let report = run.store.join(NEXTEST_PROFILE).join("junit.xml");
    match std::fs::remove_file(&report) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            let report = text::shown_path(report.as_os_str());
            return not_run(format!("could not remove the report of an earlier run, {report}: {e}"));
        }
        _ => {}
    }
    let filter = filter.join(" | ");
    let mut argv: Vec<&OsStr> =
        ["cargo", "nextest", "run", "--no-fail-fast", "--no-tests=pass"].map(OsStr::new).to_vec();
    argv.extend(selection);
    argv.extend([OsStr::new("-E"), OsStr::new(&filter)]);
    let extras = Extras { env: &env, ..Extras::default() };
    let done = match run_with(&argv, &dir, left, &extras) {
        Ok(done) => done,
        Err(e) => {
            let label = target.label();
            return not_run(format!(
                "could not start cargo nextest to run the changed Rust tests of {label} at the base: {e}"
            ));
        }
    };
    if done.stopped {
        return reached(format!("while it built or ran {}", target.label()));
    }
    // Only a compile error is the tests not compiling.
    let compile_error = regex::Regex::new(r"(?m)^error: could not compile ").expect("a valid pattern");
    if done.status == NEXTEST_BUILD_FAILED && compile_error.is_match(&text::lossless(&done.stderr)) {
        return Ran::Outcomes(vec![false; tests.len()]);
    }
    let cases = match junit_outcomes(&report) {
        Ok(cases) => cases,
        Err(Unjudged(e)) => {
            return not_run(format!(
                "cargo nextest, running the changed Rust tests of {} at the base, exited with status {} and wrote no \
                 report the gate can read ({e}): {}",
                target.label(),
                done.status,
                done.said()
            ))
        }
    };
    // A name the target builds into several binaries, as --bins can, or that two tests of one module share under
    // cfgs, or that runs once per parameter set, passed only if each passed.
    let passed = |t: &RustTest| {
        let of_it = t.cases(&cases, nextest_path);
        !of_it.is_empty() && of_it.iter().all(|case| case.outcome == Outcome::Passed)
    };
    Ran::Outcomes(tests.iter().map(passed).collect())
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::scratch::ScratchDir;

    fn put(tree: &Path, path: &str) {
        let path = tree.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, "").unwrap();
    }

    /// The target `args` select of calc, a package at the top that is its whole workspace.
    fn target(args: &[&str]) -> Target {
        Target {
            package: "".into(),
            args: args.iter().map(|a| a.to_string()).collect(),
            locked: false,
            name: "calc".into(),
            members: vec!["calc".into()],
            build_dir: "target".into(),
        }
    }

    #[test]
    fn the_changed_tests_of_one_cargo_target_are_one_group_and_a_stopped_cargo_metadata_runs_none() {
        let tree = ScratchDir::new();
        for (path, source) in [
            ("Cargo.toml", "[package]\nname = \"calc\"\nversion = \"0.1.0\"\nedition = \"2021\"\n"),
            ("src/lib.rs", "mod a;\nmod b;\n"),
            ("src/a.rs", ""),
            ("src/b.rs", ""),
        ] {
            put(&tree, path);
            std::fs::write(tree.join(path), source).unwrap();
        }
        let test =
            |path: &str, name: &str| ChangedTest { path: path.into(), name: name.into(), line: 2, sets_at: None };
        let tests = [test("src/a.rs", "one"), test("src/b.rs", "two")];
        let budget = Budget::ending_in(60, Duration::from_secs(60));
        let (found, groups) = group_by_target(CrateLayout::of(&tree, &budget, CopyOf::Base).unwrap(), &tests, &budget);
        let lib = target(&["--lib"]);
        let there = |name: &str| RustTest::new(name.into(), false, []);
        assert_eq!((found, groups), (vec![], vec![(lib, vec![(0, there("a::one")), (1, there("b::two"))])]));
        let spent = Budget::ending_in(1, Duration::ZERO);
        let (found, groups) = group_by_target(CrateLayout::of(&tree, &spent, CopyOf::Base).unwrap(), &tests, &spent);
        let message = "cargo metadata was stopped at 1 seconds (`--base-run-budget`) while it read the Cargo targets \
                       at the top level, so none of them was judged.";
        assert_eq!((found, groups), (vec![finding(None, None, "budget-reached", message.into())], vec![]));
    }

    #[test]
    fn a_cargo_nextest_that_cannot_start_leaves_the_target_not_run() {
        let dir = ScratchDir::new();
        let missing = dir.join("missing");
        let run = Run { tree: &missing, target_dir: &dir, config: &dir, store: &dir };
        let target = target(&["--test", "calc"]);
        let budget = Budget::ending_in(60, Duration::from_secs(60));
        let Ran::NotRun(found) = run_target(&run, &target, &[&RustTest::new("adds".into(), false, [])], &budget) else {
            panic!("the run started")
        };
        assert!(
            found.message.starts_with(
                "could not start cargo nextest to run the changed Rust tests of `--test \
                                           calc` of the package at the top level at the base: "
            ),
            "{}",
            found.message
        );
    }

    #[test]
    fn a_budget_spent_before_a_target_is_built_stops_the_runs() {
        let dir = ScratchDir::new();
        let run = Run { tree: &dir, target_dir: &dir, config: &dir, store: &dir };
        let target = target(&["--test", "calc"]);
        let budget = Budget::ending_in(1, Duration::ZERO);
        let Ran::Stopped(found) = run_target(&run, &target, &[&RustTest::new("adds".into(), false, [])], &budget)
        else {
            panic!("the run went on")
        };
        assert_eq!(
            found,
            finding(
                None,
                None,
                "budget-reached",
                "cargo nextest was stopped at 1 seconds \
            (`--base-run-budget`) before it built `--test calc` of the package at the top level, so none of them was \
            judged."
                    .into()
            )
        );
    }
}
