//! Rust's half of the misses-change check (mod.rs): each changed Rust test's reach, from a `cargo llvm-cov` run of it
//! alone.

use std::ffi::OsStr;
use std::path::Path;

use crate::budget::{run_in_turn, Budget, Turn};
use crate::built_tests::BuiltTests;
use crate::cargo_targets::{write_nextest_config, CopyOf, CrateLayout, Target, Unplaced};
use crate::changed_tests::{changed_tests, ChangedTest};
use crate::copies::{failed, OnCopy, ScratchCopy};
use crate::coverage::covered_lines;
use crate::diff::ChangedLines;
use crate::junit::{junit_outcomes, nextest_path, Outcome};
use crate::process::{run_with, Extras};
use crate::report::Finding;
use crate::rust_test::{told_by_build, RustTest};
use crate::sources::RustChange;
use crate::{text, Unjudged};

use super::rust_dependencies::copy_dependencies;
use super::{budget_reached, changed_code, judged, not_reached, unjudged, unread_not_run};

/// The profile of the nextest configuration the runs take (cargo_targets::write_nextest_config).
const NEXTEST_PROFILE: &str = "gate-reach";

/// The script for `sh -c` that runs `cargo nextest list` with its arguments over the build `cargo llvm-cov nextest`
/// makes in the target directory both are given, as CARGO_TARGET_DIR here, so that neither compiles what the other has.
const LIST_UNDER_COVERAGE: &str =
    r#"env=$(cargo llvm-cov show-env --export-prefix) && eval "$env" && exec cargo nextest list "$@""#;

/// Rust's findings of the misses-change check on `rust`, in no order: those it gives before any run, and the runs on
/// the check's copy of the working tree, None when there is no test to run there.
///
/// When the change adds or edits lines of Rust code under test outside its test code (mod.rs's changed_code), runs
/// each Rust test it touched (changed_tests::changed_tests) alone, one after another, in each Cargo target that builds
/// it (cargo_targets::CrateLayout::targets), as `cargo llvm-cov nextest` filtered to that test, with an LCOV report of
/// its whole workspace, `--locked` when the copy holds its workspace's Cargo.lock, with one target directory for all
/// the runs, outside the copy, so that a run rebuilds nothing an earlier one built, nor a dependency that the working
/// tree's own cargo-llvm-cov build holds as the run needs it (rust_dependencies::copy_dependencies). It judges the test
/// by the lines of that code the reports of its targets cover (coverage::covered_lines), as mod.rs's judged weighs
/// them. A report lists the files of every workspace member whose binaries the target directory holds, an earlier
/// run's included. A test that fails still ran its lines, and is judged.
///
/// The runs go on until `budget`'s deadline; a test whose run the budget stops, or leaves no time to start, is a
/// `budget-reached` finding at its fn, and each test after it a `not-run` one. A test no run reported, or each run
/// skipped, one whose target cannot be told, a cargo-llvm-cov that cannot start or fails, as on a compile error, and a
/// report that cannot be read are `not-run` findings at its fn saying so, as is every test when the runs cannot be
/// set up; so is a changed test file that does not parse, on the file.
pub(super) fn rust_reach<'a>(rust: &'a RustChange, budget: &'a Budget) -> (Vec<Finding>, Option<OnCopy<'a>>) {
    let code = changed_code(&rust.files, |p| rust.is_code(p));
    if code.is_empty() {
        return (vec![], None);
    }
    let (tests, unread) = changed_tests(rust.change, &rust.files, |_| true);
    let out = unread.into_iter().map(unread_not_run).collect();
    let run = (!tests.is_empty())
        .then(|| -> OnCopy { Box::new(move |copy| run_findings(copy, &rust.change.root, &tests, &code, budget)) });
    (out, run)
}

/// The findings on `tests`, run in turn in `copy`, a copy of the working tree at `root`, within `budget` and judged by
/// `code`, with the runs' target directory, nextest configuration and reports in the copy's scratch directory.
fn run_findings(
    copy: &ScratchCopy,
    root: &Path,
    tests: &[ChangedTest],
    code: &ChangedLines,
    budget: &Budget,
) -> Vec<Finding> {
    let (tree, dir) = (&copy.tree, &copy.scratch);
    let whole = |why: String| -> Vec<Finding> {
        let why = format!("{why}; it was not run under coverage");
        tests.iter().map(|t| unjudged(&t.path, t.line, &t.name, &why)).collect()
    };
    let (config, store) = (dir.join("nextest.toml"), dir.join("nextest"));
    if let Err(e) = write_nextest_config(&config, &store, NEXTEST_PROFILE) {
        return whole(format!("could not configure nextest for the runs under coverage: {e}"));
    }
    let mut layout = match CrateLayout::of(tree, budget, CopyOf::WorkingTree) {
        Ok(layout) => layout,
        Err(e) => return whole(format!("could not read the copy of the working tree's Rust files: {e}")),
    };
    let run = Run { root, tree, scratch: dir, config: &config, store: &store, code, budget };
    run_in_turn(
        tests.iter().enumerate(),
        |(n, t)| run.test_findings(&mut layout, n, t),
        |(_, later)| not_reached(budget, &format!("`{}`", later.name), Some((&later.path, later.line))),
    )
}

/// Where the runs build and what they read and write.
struct Run<'a> {
    /// The top of the working tree itself, whose build is read and never written.
    root: &'a Path,
    /// The copy of the working tree.
    tree: &'a Path,
    /// The copy's scratch directory: Cargo's target directory and the LCOV reports go there.
    scratch: &'a Path,
    /// The nextest configuration write_nextest_config wrote, and the store it names.
    config: &'a Path,
    store: &'a Path,
    /// The changed lines of code the tests are judged by.
    code: &'a ChangedLines,
    /// The time all the runs have, the check's.
    budget: &'a Budget,
}

/// What a run of a test in one target came to.
enum Reach {
    /// It ran there, and covered these of the changed lines of code.
    Covered(ChangedLines),
    /// nextest skipped it there, or did not report it.
    Unreported,
    /// It was not judged, for this reason, a clause.
    NotRun(String),
    /// The budget stopped the run, or left no time to start it.
    Stopped,
}

impl Run<'_> {
    /// The findings on `t`, the `n`th changed test, placed in its targets by `layout`: [`Turn::Stopped`] when the
    /// budget stopped one of its runs, `cargo metadata` included.
    fn test_findings(&self, layout: &mut CrateLayout, n: usize, t: &ChangedTest) -> Turn {
        let place = Some((t.path.as_os_str(), t.line));
        let not_run = |why: &str| Turn::Finished(vec![unjudged(&t.path, t.line, &t.name, why)]);
        let targets = match layout.targets(t) {
            Ok(targets) => targets,
            Err(Unplaced::Unbuilt(why)) => return not_run(&format!("no Cargo target is known to build it: {why}")),
            Err(Unplaced::Stopped(at)) => {
                let when = format!("while it read the Cargo targets at {at}");
                return Turn::Stopped(vec![budget_reached(self.budget, "cargo metadata", &when, place)]);
            }
        };
        let (mut reached, mut ran) = (ChangedLines::new(), false);
        for (k, (target, test)) in targets.iter().enumerate() {
            let report = self.scratch.join(format!("rust-{n}-{k}.lcov"));
            match self.run_target(target, test, &report) {
                Reach::Covered(lines) => {
                    ran = true;
                    for (path, lines) in lines {
                        reached.entry(path).or_default().extend(lines);
                    }
                }
                Reach::Unreported => {}
                Reach::NotRun(why) => return not_run(&why),
                Reach::Stopped => {
                    let when = format!("while it built or ran `{}` in {}", t.name, target.label());
                    return Turn::Stopped(vec![budget_reached(self.budget, "cargo llvm-cov", &when, place)]);
                }
            }
        }
        if !ran {
            return not_run("cargo nextest skipped it or did not report it");
        }
        Turn::Finished(judged(&t.path, t.line, &t.name, self.code, &reached).into_iter().collect())
    }

    /// The reach of `test`, as `target` has it, run there alone, in each of its parameter sets, under cargo-llvm-cov
    /// with its LCOV report written to `report`.
    fn run_target(&self, target: &Target, test: &RustTest, report: &Path) -> Reach {
        let junit = self.store.join(NEXTEST_PROFILE).join("junit.xml");
        // cargo-llvm-cov targets this directory, not `--target-dir`.
        let target_dir = self.scratch.join("cargo-target");
        // Before the listing: compiling the tests, which it does first, writes the profiles of the procedural macros
        // they use, and nothing writes them again.
        if let Err(why) = remove_earlier_reports(&junit, &target_dir) {
            return Reach::NotRun(why);
        }
        let tree_build_dir = self.root.join(&target.build_dir);
        copy_dependencies(&tree_build_dir, &target.name, &target.members, &target_dir, self.budget);
        let mut others: Vec<&OsStr> = vec![];
        for other in target.members.iter().filter(|member| **member != target.name) {
            others.extend([OsStr::new("--exclude-from-test"), OsStr::new(other)]);
        }
        let mut selection: Vec<&OsStr> = vec![];
        if target.locked {
            selection.push(OsStr::new("--locked"));
        }
        selection.push(OsStr::new("--config-file"));
        selection.extend([self.config.as_os_str(), OsStr::new("--profile"), OsStr::new(NEXTEST_PROFILE)]);
        selection.extend(target.args.iter().map(OsStr::new));
        let dir = self.tree.join(&target.package);
        let env = [("CARGO_TERM_COLOR", OsStr::new("never")), ("CARGO_LLVM_COV_TARGET_DIR", target_dir.as_os_str())];
        let told = told_by_build(&[test], || {
            let mut list = ["sh", "-c", LIST_UNDER_COVERAGE, "sh", "--message-format", "json"].map(OsStr::new).to_vec();
            // Its package alone, as cargo-llvm-cov builds it with every other excluded.
            list.extend([OsStr::new("--package"), OsStr::new(&target.name)]);
            list.extend(&selection);
            let env = [&env[..], &[("CARGO_TARGET_DIR", target_dir.as_os_str())]].concat();
            BuiltTests::listed(&list, &dir, &env, self.budget)
        });
        // --ignore-run-fail: a failing test still ran its lines, and cargo-llvm-cov writes its report all the same.
        // --no-clean: the runs share one build, which cargo-llvm-cov would otherwise remove before each.
        // --workspace, every other package left out of the test: the report covers the whole workspace, as a test can
        // run another member's code, where by default it covers only the package it runs in. Building the others too
        // would have Cargo turn on the features they ask of this package and of its dependencies, so that a test could
        // run other code than it does alone, and would need every one of them to compile.
        let mut argv: Vec<&OsStr> =
            ["cargo", "llvm-cov", "nextest", "--ignore-run-fail", "--no-tests=pass", "--no-clean", "--workspace"]
                .map(OsStr::new)
                .to_vec();
        argv.extend(others);
        argv.extend(selection);
        let filter = told[0].filter();
        argv.extend([OsStr::new("-E"), OsStr::new(&filter), OsStr::new("--lcov"), OsStr::new("--output-path")]);
        argv.push(report.as_os_str());
        let extras = Extras { env: &env, ..Extras::default() };
        let left = self.budget.left();
        if left.is_zero() {
            return Reach::Stopped;
        }
        let done = match run_with(&argv, &dir, left, &extras) {
            Ok(done) => done,
            Err(e) => return Reach::NotRun(format!("could not start cargo llvm-cov in {}: {e}", target.label())),
        };
        if done.stopped {
            return Reach::Stopped;
        }
        if done.status != 0 {
            return Reach::NotRun(format!(
                "cargo llvm-cov, running it in {}, exited with status {}: {}",
                target.label(),
                done.status,
                done.said()
            ));
        }
        let cases = match junit_outcomes(&junit) {
            Ok(cases) => cases,
            Err(Unjudged(e)) => {
                return Reach::NotRun(format!(
                    "cargo nextest, running it in {}, wrote no report the gate can read ({e})",
                    target.label()
                ))
            }
        };
        let ran = told[0].cases(&cases, nextest_path).iter().any(|case| case.outcome != Outcome::Skipped);
        if !ran {
            return Reach::Unreported;
        }
        match covered_lines(report, self.tree, self.code) {
            Ok(lines) => Reach::Covered(lines),
            Err(why) => Reach::NotRun(why),
        }
    }
}

/// Removes what an earlier run left that a run would read as its own: nextest's JUnit report at `junit`, and the raw
/// profiles in `target_dir`, cargo-llvm-cov's target directory, every `*.profraw` of which it merges into its report.
/// Errs, a clause, when one cannot be removed or the directory listed; neither need exist.
fn remove_earlier_reports(junit: &Path, target_dir: &Path) -> Result<(), String> {
    let gone = |path: &Path, removed: std::io::Result<()>| match removed {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(format!(
            "could not remove what an earlier run under coverage wrote, {}: {e}",
            text::shown_path(path.as_os_str())
        )),
        _ => Ok(()),
    };
    gone(junit, std::fs::remove_file(junit))?;
    let entries = match std::fs::read_dir(target_dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(failed("list", target_dir, &e)),
    };
    for entry in entries {
        let path = entry.map_err(|e| failed("list", target_dir, &e))?.path();
        if path.extension() == Some(OsStr::new("profraw")) {
            gone(&path, std::fs::remove_file(&path))?;
        }
    }
    Ok(())
}
