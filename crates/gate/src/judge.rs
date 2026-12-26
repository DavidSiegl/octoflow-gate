//! The gate's judgement of one change: what it reads of the change, and the report it gives on it, from the linters
//! and the checks beside them, over Python, Rust and Go.

use std::cell::Cell;
use std::collections::{BTreeMap, HashMap};
use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::time::Instant;

use crate::advisories::advisories;
use crate::change::{Change, MUTMUT_STATE};
use crate::changed_cases::changed_cases;
use crate::config_edits::{cargo_home_in, edited_config, tool_config, touched_paths};
use crate::coverage::new_coverage;
use crate::declared_dependencies::declared_dependencies;
use crate::diff::ChangedLines;
use crate::doc_names::doc_names;
use crate::doc_references::doc_references;
use crate::flaky_tests::flaky_tests;
use crate::generated_edit::generated_edits;
use crate::licenses::licenses;
use crate::linters::{Linter, LINTERS};
use crate::linters_at_base::new_since_base;
use crate::lock_edits::{lock_edits, lock_files, LockEdit, LockFile};
use crate::lock_files::stale_lock_files;
use crate::loosened::config_loosenings;
use crate::metrics::{Duplication, Metrics, Size};
use crate::misses_change::misses_change;
use crate::never_ran::never_ran;
use crate::parser_checks::{
    added_sleeps, complexity_sums, dependency_cycles, duplicated_blocks, import_layers, too_complex, vague_names,
    weakened_tests,
};
use crate::passes_at_base::passes_at_base;
use crate::process::tool_env;
use crate::report::{Finding, QualityReport};
use crate::settings::{JudgedBy, Settings};
use crate::slow_tests::slow_tests;
use crate::sources::Sources;
use crate::suppressions::{added_suppressions, stray_line_end_condition, stray_line_ends};
use crate::surviving_mutants::surviving_mutants;
use crate::surviving_mutants::Mutmut;
use crate::test_commands::{test_results, GivenReport, TestResults};
use crate::text::{self, series};
use crate::timings::{Laps, Skipped, Step, Timings};
use crate::tool::JudgedFiles;
use crate::untested_edit::untested_edit;
use crate::{git, Unjudged};

/// What the command line names for the judgement beside the base; each left empty means the tree's own, or none.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Given {
    /// `--config`: the gate.toml to judge by, as [`JudgedBy::for_tree`] takes it.
    pub settings: Option<PathBuf>,
    /// `--tests` and `--prefixed-tests`: JUnit reports of the tree's tests. With [`Given::coverage`], these replace
    /// gate.toml's `[[test]]` commands when either is given (test_commands::test_results).
    pub tests: Vec<GivenReport>,
    /// `--coverage`: coverage reports of the tree's tests, as [`Given::tests`] says.
    pub coverage: Vec<PathBuf>,
    /// Seconds the surviving-mutants check's runs may take, in place of gate.toml's `budgets.mutation`.
    pub mutation_budget: Option<u64>,
    /// Seconds the passes-at-base check's runs may take, in place of gate.toml's `budgets.base-run`.
    pub base_run_budget: Option<u64>,
    /// Seconds the misses-change check's runs may take, in place of gate.toml's `budgets.test-reach`.
    pub test_reach_budget: Option<u64>,
    /// The judged project's Python, in place of gate.toml's `python`: a path, absolute or relative to the current
    /// directory, or a name without a slash, which PATH finds.
    pub python: Option<PathBuf>,
    /// A coverage.py data file of the tree's test run with a context per test, by which the surviving-mutants check
    /// narrows mutmut's tests (surviving_mutants::Mutmut::test_contexts) and misses-change reads the changed Python
    /// tests' reach (misses_change::misses_change): absolute or relative to the current directory.
    pub test_contexts: Option<PathBuf>,
}

/// The gate's report on the change from `base` to the working tree of the git repository at `cwd`.
///
/// The change is [`Change::from_tree`]'s, read by the settings [`JudgedBy::for_tree`] gives for `given.settings`.
/// Runs each of [`LINTERS`] whose files the repository tracks outside [`MUTMUT_STATE`] over those files, with the
/// rules that go with those settings, and lists the findings on lines the change added and the lineless ones on
/// files it touched, and those elsewhere the base did not have (linters_at_base::new_since_base), but for those on a
/// file a tool generated ([`by_hand`]). A base run that could not be made is a finding to weigh, listed before the
/// checks'.
///
/// The gate is ERROR when the change adds or edits files under [`MUTMUT_STATE`], which is always mutmut's scratch
/// state committed by accident; when there is such a linter finding; when a linter is missing, fails or prints
/// nothing readable; when a file a linter reads and the change adds lines to holds a line end git does not count
/// (suppressions::stray_line_ends); when a Cargo.toml or go.mod above code the change edits cannot be stat'ed
/// (Sources::unstatable_manifests); when the change leaves a lock file out of step with what it locks, or it cannot be
/// checked (lock_files::stale_lock_files, checked before the tests run); when a check beside the linters
/// ([`judge_checks`]) has a finding of severity "error", each of which is listed beside the linters' while the others
/// are listed to weigh; when a test fails, or a test command's tests could not be judged; when the settings turn the
/// advisories check on and it could not run (advisories::advisories), the advisories it finds being listed to weigh
/// after the other checks', or the licenses check on and it could not run (licenses::licenses), the packages it finds
/// being listed to weigh after the advisories; or when the coverage reports put new code below the minimum
/// (coverage::NewCoverage::condition), new code being the lines the change added but Rust test code's and a generated
/// file's ([`lines_to_cover`]). The tests are those test_commands::test_results gives, run before the linters. Once
/// the gate is ERROR, it skips [`SKIPPED_ONCE_FAILED`].
/// Suppressions the change added are listed, not counted against it, and so is what its edit to the configuration
/// loosens (loosened::config_loosenings). The report times the judgement and each test command, linter and check it
/// ran (timings::Timings).
///
/// Errs when it cannot judge: `cwd` is not in a git work tree, `base` names no commit, the settings cannot be read
/// or the rules are no file, a test or coverage report cannot be read, a report a test command names cannot be
/// removed before it runs, a file the change adds lines to cannot be read, or a source file the parser checks read
/// cannot be shown at the base or read in the working tree. Ctrl-C, SIGTERM or SIGHUP during a process it runs ends the
/// gate (process::run).
pub fn judge_change(cwd: &Path, base: &str, given: &Given) -> Result<QualityReport, Unjudged> {
    let start = Instant::now();
    let done = git::run(cwd, &["rev-parse", "--show-toplevel"])?;
    if done.status != 0 {
        return Err(Unjudged(format!("{} is not in a git work tree", text::shown_path(cwd.as_os_str()))));
    }
    let root = PathBuf::from(OsString::from_vec(git::first_line(done.stdout)));
    let done = git::run(&root, &["rev-parse", "--verify", "--quiet", &format!("{base}^{{commit}}")])?;
    if done.status != 0 {
        return Err(Unjudged(format!("{base} names no commit in {}", text::shown_path(root.as_os_str()))));
    }
    let base_sha = text::lossless(&git::first_line(done.stdout));
    let JudgedBy { settings, settings_from, rules, rules_from } = JudgedBy::for_tree(&root, given.settings.as_deref())?;
    let rules = rules.as_deref();
    let change = Change::from_tree(&root, &base_sha, settings, given.python.as_deref())?;
    let changed = &change.changed;
    // Before the test commands run: one may rewrite a lock file, as `uv run` without `--locked` does a stale one, and
    // the change is judged by the lock files it left.
    let stale_locks = stale_lock_files(&change);
    let locks = lock_files(&change)?;
    let loosened = config_loosenings(&change)?;
    let mut tests = test_results(&root, &change.settings.test_commands, &given.tests, &given.coverage)?;

    let sources = Sources::read(&change)?;
    let judged = JudgedFiles::new(change.judged.clone());
    let mut conditions = [mutmut_state_condition(&change.mutmut_state), unstatable_conditions(&sources)].concat();
    let mut findings = vec![];
    let mut reads: Vec<(&Linter, Vec<OsString>)> = vec![];
    let mut steps = std::mem::take(&mut tests.steps);
    for linter in &LINTERS {
        let files = linter.files(&root, &judged, &change.settings);
        if !files.is_empty() {
            let ran = Instant::now();
            let (found, problems) = linter.run(&root, rules, &files, &judged, changed);
            let found = by_hand(linter, found, &sources);
            steps.push(Step::linter(linter.name, ran.elapsed(), found.len()));
            findings.extend(found);
            conditions.extend(problems);
        }
        reads.push((linter, files));
    }
    let (mut issues, off_line) = on_changed_lines(findings, changed);
    let since_base = new_since_base(&change, rules, &mut issues, off_line);
    steps.extend(since_base.step);
    let elsewhere = since_base.counted;
    let mut failed = vec![];
    if !issues.is_empty() {
        failed.push(format!("{} findings on lines the change added; each is listed below.", issues.len()));
    }
    if !since_base.new.is_empty() {
        failed.push(format!(
            "{} findings off the lines the change added, which the base did not have as many of; each is listed below.",
            since_base.new.len()
        ));
    }
    conditions.splice(0..0, failed);
    issues.extend(since_base.new);
    by_place(&mut issues);
    for (path, n, end) in stray_line_ends(&root, changed, &reads)? {
        conditions.push(stray_line_end_condition(&path, n, end));
    }
    conditions.extend(stale_locks);
    // The tests' failed conditions, which the report lists after the checks'.
    let mut of_tests = tests.conditions();
    let coverage = match tests.coverage.is_empty() {
        true => None,
        false => Some(new_coverage(&tests.coverage, &root, &lines_to_cover(&sources))?),
    };
    of_tests.extend(coverage.as_ref().and_then(|c| c.condition()));
    let budgets = Budgets::chosen(given, &change.settings);
    let test_contexts = given.test_contexts.as_deref().map(crate::paths::abs_path);
    let mutmut = Mutmut { rules, test_contexts: test_contexts.as_deref() };
    let already_failed = !conditions.is_empty() || !of_tests.is_empty();
    let checked = judge_checks(&sources, &tests, &mutmut, budgets, already_failed, &mut steps)?;
    conditions.extend(checked.conditions);
    issues.extend(checked.issues);
    let mut to_weigh = since_base.warnings;
    to_weigh.extend(checked.to_weigh);
    let edits = lock_edits(&locks);
    to_weigh.extend(judge_lock_files(&change, &locks, &edits, &mut conditions, &mut steps));
    conditions.extend(of_tests);
    let touched = touched_paths(&change.diff, changed);

    Ok(QualityReport {
        head: text::lossless(&git::first_line(git::output(&root, &["rev-parse", "HEAD"])?)),
        base: base_sha,
        conditions,
        elsewhere,
        issues,
        to_weigh,
        failing_tests: tests.failing(),
        coverage,
        suppressions: added_suppressions(&root, &sources.added_or_brought_into_effect()?, &|path| {
            sources.before(path)
        })?,
        edited_config: edited_config(&touched, &change.settings),
        tool_config: tool_config(&root, &touched, cargo_home_in(&root, &tool_env()).as_deref()),
        lock_edits: edits,
        loosened,
        rules_from,
        settings_from,
        config_notes: change.settings.build_config.clone(),
        timings: Timings { seconds: start.elapsed(), steps, skipped: checked.skipped },
        metrics: checked.metrics,
    })
}

/// The seconds each budgeted check's runs may take, from the command line, else gate.toml.
struct Budgets {
    /// surviving-mutants'.
    mutation: u64,
    /// passes-at-base's.
    base_run: u64,
    /// misses-change's.
    test_reach: u64,
}

impl Budgets {
    /// Each budget `given` sets on the command line, else the one `settings` read from gate.toml or its default.
    fn chosen(given: &Given, settings: &Settings) -> Budgets {
        Budgets {
            mutation: given.mutation_budget.unwrap_or(settings.mutation_budget),
            base_run: given.base_run_budget.unwrap_or(settings.base_run_budget),
            test_reach: given.test_reach_budget.unwrap_or(settings.test_reach_budget),
        }
    }
}

/// The checks a gate that has failed skips: they fail nothing, so the change need not answer them to pass, and their
/// tool runs may take minutes, to the end of a budget. In the order [`judge_checks`] runs them.
const SKIPPED_ONCE_FAILED: [&str; 4] = ["flaky-tests", "surviving-mutants", "passes-at-base", "misses-change"];

/// The environment variable that, set to anything, has the gate run [`SKIPPED_ONCE_FAILED`] though it has failed, so
/// that their tests see what they find in a change that fails the gate too (lib.rs).
const RUN_EVERY_CHECK_VARIABLE: &str = "GATE_TEST_RUN_EVERY_CHECK";

/// What the checks beside the linters made of a change ([`judge_checks`]).
struct Checked {
    /// Their failed conditions: import-layers' on rules that can forbid nothing, then one for each check with findings
    /// of severity "error", in the order the checks ran.
    conditions: Vec<String>,
    /// The findings of severity "error", which fail the gate, check by check.
    issues: Vec<Finding>,
    /// The other findings, check by check.
    to_weigh: Vec<Finding>,
    /// [`SKIPPED_ONCE_FAILED`], when the gate had failed before their turn; None when they ran.
    skipped: Option<Skipped>,
    /// The change's metrics, `mutation` empty when surviving-mutants was skipped.
    metrics: Metrics,
}

/// Runs the checks beside the linters on `change`, in this order: test-integrity, test-sleeps, cognitive-complexity,
/// dependency-cycles, import-layers, run only when the settings hold `[layers]` rules, duplicated-blocks,
/// doc-references, doc-names, never-ran and slow-tests, both judging by the cases of `tests`, and run only when it
/// holds some JUnit report's and no command's tests could not be judged, flaky-tests, surviving-mutants, passes-at-base
/// and misses-change, the last three's runs within the seconds `budgets` gives, mutmut set up as `mutmut` says, whose
/// `test_contexts` misses-change reads too, vague-names, untested-edit, generated-edit and declared-dependencies.
/// Skips [`SKIPPED_ONCE_FAILED`] when the gate has failed before their turn: when `already_failed` says so, the
/// linters, the tests or their coverage having failed it, or when a check run before them did. Appends to `steps` the
/// time of each check that ran. Errs as [`dependency_cycles`], [`import_layers`], [`duplicated_blocks`],
/// [`doc_references`], [`doc_names`], [`changed_cases`] and [`declared_dependencies`] do.
fn judge_checks(
    sources: &Sources,
    tests: &TestResults,
    mutmut: &Mutmut,
    budgets: Budgets,
    already_failed: bool,
    steps: &mut Vec<Step>,
) -> Result<Checked, Unjudged> {
    let mut found = vec![];
    // Whether the gate has failed by now; a Cell, as `ran` sets it while the checks between its calls read it.
    let failed = Cell::new(already_failed);
    let mut laps = Laps::start();
    // Each check's findings, kept until all have run, and its step (timings::Step::seconds says what its time holds):
    // `findings` is evaluated before the call, so the lap ends after the check.
    let mut ran = |check: &str, findings: Vec<Finding>, budget| {
        steps.push(Step::check(check, laps.lap(), findings.len(), budget));
        failed.set(failed.get() || findings.iter().any(fails));
        found.push(findings);
    };
    ran("test-integrity", weakened_tests(sources), None);
    ran("test-sleeps", added_sleeps(sources), None);
    ran("cognitive-complexity", too_complex(sources), None);
    ran("dependency-cycles", dependency_cycles(sources)?, None);
    let mut dead_rules = vec![];
    if !sources.change.settings.layers.is_empty() {
        let findings;
        (findings, dead_rules) = import_layers(sources)?;
        failed.set(failed.get() || !dead_rules.is_empty());
        ran("import-layers", findings, None);
    }
    let copied = duplicated_blocks(sources)?;
    let duplication = Duplication { lines: copied.lines };
    ran("duplicated-blocks", copied.findings, None);
    ran("doc-references", doc_references(sources.change)?, None);
    ran("doc-names", doc_names(sources)?, None);
    // A command whose tests could not be judged left its cases out: its tests would be found unreported.
    if let Some(cases) = tests.cases.as_deref().filter(|_| tests.problems.is_empty()) {
        // Matching the cases to the changed tests, which slow-tests shares, counts in never-ran's step.
        let changed = changed_cases(sources, cases, tests.by_commands)?;
        ran("never-ran", never_ran(sources, &changed), None);
        ran("slow-tests", slow_tests(&changed, sources.change.settings.changed_test_budget), None);
    }
    let mut skipped = None;
    let mut mutation = BTreeMap::new();
    if failed.get() && std::env::var_os(RUN_EVERY_CHECK_VARIABLE).is_none() {
        skipped = Some(Skipped {
            checks: SKIPPED_ONCE_FAILED.map(String::from).into(),
            reason: "the gate had already failed when their turn came, and what they find fails nothing. They run \
                     once nothing before them fails it."
                .into(),
        });
    } else {
        ran("flaky-tests", named("flaky-tests", flaky_tests(sources)), None);
        let (mutants, spent, counts) = surviving_mutants(sources, mutmut, budgets.mutation);
        mutation = counts;
        ran("surviving-mutants", named("surviving-mutants", mutants), Some(spent));
        let (at_base, spent) = passes_at_base(sources, budgets.base_run);
        ran("passes-at-base", named("passes-at-base", at_base), Some(spent));
        let (missing, spent) = misses_change(sources, mutmut.test_contexts, budgets.test_reach);
        ran("misses-change", named("misses-change", missing), Some(spent));
    }
    ran("vague-names", vague_names(sources), None);
    ran("untested-edit", untested_edit(sources), None);
    ran("generated-edit", generated_edits(sources), None);
    ran("declared-dependencies", named("declared-dependencies", declared_dependencies(sources)?), None);
    let (mut conditions, mut issues, mut to_weigh) = (dead_rules, vec![], vec![]);
    for found in found {
        let (errors, weighed): (Vec<Finding>, Vec<Finding>) = found.into_iter().partition(fails);
        if let Some(first) = errors.first() {
            conditions.push(format!(
                "{} findings of the `{}` check; each is listed below.",
                errors.len(),
                first.check()
            ));
        }
        issues.extend(errors);
        to_weigh.extend(weighed);
    }
    let metrics = Metrics { complexity: complexity_sums(sources), mutation, size: Size::of(sources), duplication };
    Ok(Checked { conditions, issues, to_weigh, skipped, metrics })
}

/// Whether `finding`, of a check beside the linters, fails the gate rather than being one to weigh.
fn fails(finding: &Finding) -> bool {
    finding.severity == "error"
}

/// Runs the checks of the packages in `change`'s lock files, `locks`, whose edits are `edits`, each only when the
/// settings turn it on: advisories (advisories::advisories), then licenses (licenses::licenses). Appends to
/// `conditions` the failed conditions of a check that could not run, and to `steps` the time of each check that ran;
/// returns their findings, to weigh, in that order.
fn judge_lock_files(
    change: &Change,
    locks: &[LockFile],
    edits: &[LockEdit],
    conditions: &mut Vec<String>,
    steps: &mut Vec<Step>,
) -> Vec<Finding> {
    let settings = &change.settings;
    let ran = Instant::now();
    let (advised, problems) = advisories(change, locks, settings.advisories);
    if settings.advisories.is_some() {
        steps.push(Step::check("advisories", ran.elapsed(), advised.len(), None));
    }
    conditions.extend(problems);
    let ran = Instant::now();
    let (off_the_list, problems) = licenses(locks, edits, settings.licenses.as_deref());
    if settings.licenses.is_some() {
        steps.push(Step::check("licenses", ran.elapsed(), off_the_list.len(), None));
    }
    conditions.extend(problems);
    let mut out = named("advisories", advised);
    out.extend(named("licenses", off_the_list));
    out
}

/// The lines the change added that its coverage is judged on: all but those of a file a tool generated in the working
/// tree (Sources::changed_by_hand), which are the tool's to answer for and not its author's, and those of Rust test
/// code in the working tree, as its front end reads it (model::SourceFile::test_lines), a `#[cfg(test)]` item or a file
/// among the tests whole. A passing test runs its own lines, so they would cover the code it lacks tests of. A Rust
/// file the front end could not read keeps every line, unless the project's settings place it among the tests
/// (checks::Side::among_tests).
fn lines_to_cover(sources: &Sources) -> ChangedLines {
    let rust = &sources.rust;
    let mut out = sources.changed_by_hand.clone();
    for side in rust.files.iter().filter_map(|f| f.after.as_ref()) {
        let Some(added) = out.get_mut(&side.path) else { continue };
        match &side.source {
            Ok(source) => added.retain(|&n| !source.test_lines.iter().any(|l| l.holds(n))),
            Err(_) if side.among_tests => added.clear(),
            Err(_) => {}
        }
    }
    out
}

/// `found`, the findings of `linter`, but those on a file a tool generated in the working tree (Sources::generated),
/// as golangci-lint drops its linters' on one: the file is the tool's output, and the fix is the tool's input. Those of
/// gitleaks are all kept, as a secret is one wherever it is pasted.
fn by_hand(linter: &Linter, found: Vec<Finding>, sources: &Sources) -> Vec<Finding> {
    if linter.name == "gitleaks" {
        return found;
    }
    let mut generated: HashMap<OsString, bool> = HashMap::new();
    found
        .into_iter()
        .filter(|f| {
            let Some(path) = &f.path else { return true };
            !*generated.entry(path.clone()).or_insert_with(|| sources.generated(path, false))
        })
        .collect()
}

/// `findings` of the check named `check`, as its find gives them (copies::finding), with the check's name before
/// each rule, or as the whole rule of a finding that has none of its own. Their severity stays "warning": this is
/// for a check whose findings never fail the gate.
fn named(check: &str, findings: Vec<Finding>) -> Vec<Finding> {
    let rule = |own: String| if own.is_empty() { check.to_string() } else { format!("{check} {own}") };
    findings.into_iter().map(|f| Finding { rule: rule(f.rule), ..f }).collect()
}

/// The failed condition, as a list of one, naming the files a change commits under [`MUTMUT_STATE`], `committed`;
/// none when it commits none.
fn mutmut_state_condition(committed: &[OsString]) -> Vec<String> {
    if committed.is_empty() {
        return vec![];
    }
    let named: Vec<String> = committed.iter().map(|p| format!("`{}`", text::shown_path(p))).collect();
    vec![format!(
        "The change adds or edits {} under `{MUTMUT_STATE}/`, where mutmut keeps its scratch state, which is never \
         part of a change; the gate judged none of them. Remove them from the change.",
        series(&named, Some(5))
    )]
}

/// A failed condition for each manifest above code the change edits that cannot be stat'ed
/// ([`Sources::unstatable_manifests`]), naming it and the error.
fn unstatable_conditions(sources: &Sources) -> Vec<String> {
    let condition = |unstatable| {
        format!("The project of code the change edits cannot be told, since the gate cannot stat {unstatable}.")
    };
    sources.unstatable_manifests().iter().map(condition).collect()
}

/// The linter `findings` on lines the change added, and the lineless ones on files it touched, `changed` being its
/// lines, by path and line ([`by_place`]); then the rest, in the order given.
fn on_changed_lines(findings: Vec<Finding>, changed: &ChangedLines) -> (Vec<Finding>, Vec<Finding>) {
    let (mut on, off): (Vec<Finding>, Vec<Finding>) = findings.into_iter().partition(|f| {
        let added = f.path.as_ref().and_then(|p| changed.get(p));
        added.is_some_and(|added| f.line.is_none_or(|n| added.contains(&n)))
    });
    by_place(&mut on);
    (on, off)
}

/// Puts linter `findings` in the order the report lists them: by path and line, a lineless finding first.
fn by_place(findings: &mut [Finding]) {
    findings.sort_by(|a, b| (&a.path, a.line.unwrap_or(0)).cmp(&(&b.path, b.line.unwrap_or(0))));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn finding(path: &str, line: Option<u32>) -> Finding {
        Finding { path: Some(path.into()), line, severity: "error".into(), rule: "r".into(), message: "m".into() }
    }

    #[test]
    fn only_findings_on_added_lines_and_lineless_ones_on_touched_files_count() {
        let changed: ChangedLines = [("a.sh".into(), [3].into()), ("b.sh".into(), [].into())].into();
        let found = vec![
            finding("a.sh", Some(3)),
            finding("a.sh", Some(2)),
            finding("b.sh", None),
            finding("a.sh", None),
            finding("c.sh", None),
        ];
        let (kept, rest) = on_changed_lines(found, &changed);
        assert_eq!(kept, vec![finding("a.sh", None), finding("a.sh", Some(3)), finding("b.sh", None)]);
        assert_eq!(rest, vec![finding("a.sh", Some(2)), finding("c.sh", None)]);
    }

    #[test]
    fn the_mutmut_state_condition_names_at_most_five_files() {
        assert_eq!(mutmut_state_condition(&[]), Vec::<String>::new());
        let files: Vec<OsString> = (1..=7).map(|k| format!("mutants/{k}.py").into()).collect();
        let condition = &mutmut_state_condition(&files)[0];
        assert!(condition.starts_with("The change adds or edits `mutants/1.py`, "), "{condition}");
        assert!(condition.contains("`mutants/5.py` and 2 more under `mutants/`"), "{condition}");
    }
}
