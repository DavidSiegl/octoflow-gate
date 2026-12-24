//! Rust's half of the surviving-mutants check (mod.rs): cargo-mutants mutates the functions the change edits in Rust
//! code under test.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::Path;

use checks::Finding;
use serde_json::Value;

use crate::budget::{run_in_turn, Budget, Turn, BUDGET_REACHED};
use crate::clippy::workspaces;
use crate::copies::{finding, ScratchCopy};
use crate::metrics::MutantCounts;
use crate::process::{run_with, Extras, Finished};
use crate::sources::{project_dir, RustChange};
use crate::text;

use super::{dir_name, edits, not_reached, not_run, unread_not_run, Edited, Tally, STOP_GRACE, SURVIVOR_EXAMPLES};

/// This half's language, as its `not-run` findings name it.
const LANGUAGE: &str = "Rust";

/// How each outcome cargo-mutants 27 writes in mutants.out/outcomes.json (a scenario's "summary") counts: a missed
/// mutant survived; a caught one, and one whose tests outlived cargo-mutants' timeout ([`MINIMUM_TEST_TIMEOUT`]), did
/// not; an unviable one, which does not build, was not tried. "Success" and "Failure" are the unmutated baseline's.
const SURVIVED: &str = "MissedMutant";
const TRIED: [&str; 3] = ["MissedMutant", "CaughtMutant", "Timeout"];

/// The fewest seconds cargo-mutants gives one mutant's tests before it counts them a timeout
/// (`--minimum-test-timeout`); it gives them [`TIMEOUT_MULTIPLIER`] times as long as the unmutated baseline's tests
/// took where that is longer. The baseline itself runs unbounded but for the check's budget: no `--timeout`, which
/// would bound it too, so a workspace whose tests outlast a mutant's floor still has its mutants tried (cargo-mutants
/// 27.1.0's `src/timeouts.rs`).
const MINIMUM_TEST_TIMEOUT: u64 = 60;
/// cargo-mutants' `--timeout-multiplier`, as [`MINIMUM_TEST_TIMEOUT`] says: room for a mutant's tests to run slower
/// than the baseline's, without a mutant that hangs them taking five times the baseline (cargo-mutants' default).
const TIMEOUT_MULTIPLIER: u64 = 2;

/// The Rust functions the change that `rust` reads edits, as [`edits`] says, in the change's order of their files and
/// then by line, and a `not-run` finding for each file whose functions cannot be told, as one that does not parse.
///
/// A function counts when it is a `fn` with a body, outside test code (model::Function's `exempt`), of a `.rs` file
/// that is Rust code under test ([`RustChange::is_code`]) and read in the working tree, so a regular file there
/// (sources::Sources).
pub(super) fn edited_rust(rust: &RustChange) -> (Vec<Edited>, Vec<Finding>) {
    let none = BTreeSet::new();
    let (mut edited, mut unread) = (vec![], vec![]);
    for file in &rust.files {
        let Some(after) = &file.after else { continue };
        let path = after.path.as_os_str();
        let removed = rust.change.removal_points.get(path).unwrap_or(&none);
        if (file.added.is_empty() && removed.is_empty()) || !rust.is_code(path) {
            continue;
        }
        match &after.source {
            Ok(source) => edited.extend(
                (source.functions.iter())
                    .filter(|f| !f.exempt && edits(f, &file.added, removed))
                    .map(|f| Edited::of(path, f)),
            ),
            Err(unreadable) => unread.push(unread_not_run(path, unreadable)),
        }
    }
    (edited, unread)
}

/// Rust's findings of the surviving-mutants check on `functions`, [`edited_rust`]'s, in no order.
///
/// Runs cargo-mutants, until `budget` runs out, on each Cargo workspace that holds one of `functions`, in `copy`, a
/// copy of the working tree, in path order of the workspaces, each run's output and build in its scratch directory.
/// cargo-mutants mutates only `functions` ([`run_workspace`]), and its tests run with `--test-tool nextest`, each
/// mutant's within its timeout ([`MINIMUM_TEST_TIMEOUT`]). Each function with mutants that survived is a `survived`
/// finding at the line its fn starts, with how many of the mutants tried of it they were and the first
/// [`SURVIVOR_EXAMPLES`] of them. A function with nothing to mutate gives nothing. The budget running out is a
/// `budget-reached` finding; a file in no workspace cargo can tell ([`cargo_roots`]), or whose workspace's directory is
/// not above it, is a `not-mutated` one on it; a run that cannot be made or read is a `not-run` finding saying why. A
/// run the deadline stops is a `budget-reached` finding beside what the mutants it had tried showed, and each workspace
/// after it a `not-run` one. A cargo-mutants killed past its grace may leave one of the copy's `.rs` files mutated,
/// which gremlins, the one tool to run in the copy after it, never builds.
///
/// Each run adds to `tally` what cargo-mutants made of its mutants ([`run_findings`]), and a run the budget kept from
/// starting, or a workspace it left unreached, the counts of one cut short.
pub(super) fn rust_mutants(copy: &ScratchCopy, functions: &[Edited], budget: &Budget, tally: &Tally) -> Vec<Finding> {
    let tree = &copy.tree;
    let mut out = vec![];
    let mut by_path: BTreeMap<&OsStr, Vec<&Edited>> = BTreeMap::new();
    for f in functions {
        by_path.entry(&f.path).or_default().push(f);
    }
    let mut roots: BTreeMap<OsString, Vec<&Edited>> = BTreeMap::new();
    let mut root_of = cargo_roots(tree, by_path.keys().copied());
    for (path, mine) in by_path {
        let why = match root_of.remove(path).expect("cargo_roots answers each path it is given") {
            Ok(root) if Path::new(path).starts_with(&root) => {
                roots.entry(root).or_default().extend(mine);
                continue;
            }
            Ok(root) => format!("its workspace at `{}` is not above it", dir_name(&root)),
            Err(why) => why,
        };
        out.push(finding(Some(path), None, "not-mutated", format!("was not mutation-tested: {why}.")));
    }
    out.extend(run_in_turn(
        roots.iter().enumerate(),
        |(n, (root, mine))| {
            let run = Run { tree, scratch: &copy.scratch.join(format!("cargo-mutants-{n}")) };
            run_workspace(&run, root, mine, budget, tally)
        },
        |(_, (later, _))| {
            tally.add("rust", MutantCounts::cut_short());
            not_reached("cargo-mutants", &format!("the workspace at `{}`", dir_name(later)), LANGUAGE)
        },
    ));
    out
}

/// For each of `paths`, Rust files by their repository paths, the directory, from `tree`'s top, empty for the top
/// itself, that cargo-mutants runs in to mutate it: that of the root manifest of the workspace, as cargo tells it
/// (clippy::workspaces), of the package whose Cargo.toml is nearest above it; or why it has none, a clause, when no
/// Cargo.toml lies above it, one that may be the nearest cannot be stat'ed, or cargo cannot tell its workspace.
/// Cargo is asked once a package.
fn cargo_roots<'p>(
    tree: &Path,
    paths: impl Iterator<Item = &'p OsStr>,
) -> HashMap<&'p OsStr, Result<OsString, String>> {
    let mut by_package: HashMap<&Path, Result<OsString, String>> = HashMap::new();
    let mut out = HashMap::new();
    for path in paths {
        let root = match project_dir(tree, path, "Cargo.toml") {
            Ok(Some(package)) => by_package.entry(package).or_insert_with(|| package_root(tree, package)).clone(),
            Ok(None) => Err("no Cargo.toml lies above it".to_string()),
            Err(unstatable) => Err(format!("its package cannot be told, since the gate cannot stat {unstatable}")),
        };
        out.insert(path, root);
    }
    out
}

/// The directory, from `tree`'s top, of the root manifest of the workspace of the package in `package`, a directory
/// from `tree`'s top, as cargo tells it. Errs with why, a clause, when cargo cannot tell it.
fn package_root(tree: &Path, package: &Path) -> Result<OsString, String> {
    let nearest = package.join("Cargo.toml");
    let (manifests, problems) = workspaces("cargo-mutants", tree, &[nearest.clone().into_os_string()]);
    match (manifests.first(), problems.first()) {
        (Some(manifest), _) => Ok(manifest.parent().unwrap_or(Path::new("")).as_os_str().to_os_string()),
        (None, Some(problem)) => Err(problem.strip_suffix('.').unwrap_or(problem).to_string()),
        (None, None) => Err(format!("cargo cannot tell the workspace of `{}`", text::shown_path(nearest.as_os_str()))),
    }
}

/// cargo-mutants' `--re` for the mutants of `f`, a function in the workspace at `root`, a directory from the tree's
/// top, empty for the top, that `f`'s path lies under: each mutant's name, as `--list` shows it, opens with its file's
/// path from the workspace's directory, its line and its column, as `src/lib.rs:2:5: replace add -> u32 with 0`, and
/// the lines of `f` hold every mutant of it.
fn mutants_of(root: &OsStr, f: &Edited) -> String {
    let path = f.path.as_bytes();
    let path = if root.is_empty() { path } else { &path[root.len() + 1..] };
    let lines: Vec<String> = (f.line..=f.last).map(|n| n.to_string()).collect();
    format!("^{}:(?:{}):", regex::escape(&String::from_utf8_lossy(path)), lines.join("|"))
}

/// Where a run of cargo-mutants on one workspace mutates and writes.
struct Run<'a> {
    /// The copy of the working tree, which `--in-place` mutates.
    tree: &'a Path,
    /// A directory the run makes for its mutants.out and its build, outside the copy.
    scratch: &'a Path,
}

/// The findings of one run of cargo-mutants in the workspace at `root`, a directory from the tree's top, on the
/// mutants of `functions` alone ([`mutants_of`]), as `run` says, within `budget`: [`Turn::Stopped`] when the deadline
/// stopped it, or was too near to start it; adds its counts to `tally`, as [`rust_mutants`] says.
fn run_workspace(run: &Run, root: &OsStr, functions: &[&Edited], budget: &Budget, tally: &Tally) -> Turn {
    let Some(left) = budget.before_soft_stop(STOP_GRACE) else {
        tally.add("rust", MutantCounts::cut_short());
        let message = format!(
            "budget reached before cargo-mutants started on the workspace at `{}`: the {} seconds of \
             `--mutation-budget` left too little to run and stop it, so its mutants were not tried.",
            dir_name(root),
            budget.seconds()
        );
        return Turn::Stopped(vec![finding(None, None, BUDGET_REACHED, message)]);
    };
    if let Err(e) = std::fs::create_dir_all(run.scratch) {
        let problem = format!("could not make the directory for cargo-mutants' output: {e}");
        return Turn::Finished(vec![not_run(&problem, LANGUAGE)]);
    }
    // --in-place mutates the copy itself, which cargo-mutants would otherwise copy once more; mutants.out and the
    // build go to scratch, outside it, as the tools after it run in the copy.
    let dir = run.tree.join(root);
    let (minimum, multiplier) = (MINIMUM_TEST_TIMEOUT.to_string(), TIMEOUT_MULTIPLIER.to_string());
    // --workspace: at a workspace whose root is a package too, cargo-mutants would mutate that package alone.
    let mut argv: Vec<&OsStr> =
        ["cargo", "mutants", "--in-place", "--no-shuffle", "--workspace", "--dir"].map(OsStr::new).to_vec();
    argv.push(dir.as_os_str());
    let wanted: Vec<OsString> = functions.iter().map(|f| mutants_of(root, f).into()).collect();
    argv.extend(wanted.iter().flat_map(|re| [OsStr::new("--re"), re.as_os_str()]));
    let timeouts = ["--minimum-test-timeout", &minimum, "--timeout-multiplier", &multiplier];
    argv.extend(["--test-tool", "nextest"].into_iter().chain(timeouts).map(OsStr::new));
    argv.push(OsStr::new("--output"));
    argv.extend([run.scratch.as_os_str(), OsStr::new("--colors"), OsStr::new("never")]);
    // An argument of cargo's, not CARGO_TARGET_DIR, which the project's tests would inherit, and with it every cargo
    // they start on fixtures of their own.
    let mut target = OsString::from("--cargo-arg=--target-dir=");
    target.push(run.scratch.join("target"));
    argv.push(&target);
    let env = [("CARGO_TERM_COLOR", OsStr::new("never"))];
    let extras = Extras { env: &env, soft_stop: Some(STOP_GRACE), ..Extras::default() };
    match run_with(&argv, run.tree, left, &extras) {
        Ok(done) => {
            let (found, counts) = run_findings(&done, &run.scratch.join("mutants.out"), root, budget.seconds());
            if let Some(counts) = counts {
                tally.add("rust", counts);
            }
            if done.stopped {
                Turn::Stopped(found)
            } else {
                Turn::Finished(found)
            }
        }
        Err(e) => Turn::Finished(vec![not_run(&format!("could not start cargo-mutants: {e}"), LANGUAGE)]),
    }
}

/// The findings of a finished run of cargo-mutants, `done`, on the workspace at `root`, whose mutants.out is
/// `output`, under a budget of `budget` seconds, as findings name it: a `survived` finding for each function with
/// missed mutants ([`survivors`]), and a `budget-reached` one when the deadline stopped it; none when it found nothing
/// to mutate. A `not-run` finding alone when its outcomes cannot be read, as they may not be when it was stopped, or
/// its unmutated baseline failed.
///
/// With the findings, what the run made of its mutants ([`counted`]); None where it made none to count: it had
/// nothing to mutate, finished without a mutant's outcome, failed, or its baseline did.
fn run_findings(done: &Finished, output: &Path, root: &OsStr, budget: u64) -> (Vec<Finding>, Option<MutantCounts>) {
    // cargo-mutants writes no outcomes when no mutant matches the `--re` filters, and exits 0.
    if done.status == 0 && !done.stopped && output.join("outcomes.json").symlink_metadata().is_err() {
        return (vec![], None);
    }
    let outcomes = match (outcomes(output), done.stopped) {
        (Ok(outcomes), _) => outcomes,
        (Err(_), true) => vec![],
        (Err(problem), false) => {
            return (
                vec![not_run(
                    &format!(
                        "cargo-mutants, exiting with status {}, wrote no outcomes the gate can read ({problem}): {}",
                        done.status,
                        done.said()
                    ),
                    LANGUAGE,
                )],
                None,
            )
        }
    };
    let place = format!("the workspace at `{}`", dir_name(root));
    let baseline = outcomes.iter().find(|o| o.scenario == "Baseline").and_then(|o| o.summary.as_str());
    if let Some(summary) = baseline.filter(|&s| s != "Success") {
        // The log goes with the gate's scratch directory, so the finding carries what it says.
        let log = output.join("log/baseline.log");
        let said = match std::fs::read(&log) {
            Ok(bytes) => format!("its log said: {}", baseline_cause(&text::lossless(&bytes))),
            Err(e) => format!("its log could not be read: {}: {e}", text::shown_path(log.as_os_str())),
        };
        return (
            vec![not_run(
                &format!(
            "the unmutated baseline of {place} did not pass ({summary}, as cargo-mutants words it), so it tried no \
             mutant; {said}"
        ),
                LANGUAGE,
            )],
            None,
        );
    }
    let prefix = if root.is_empty() { vec![] } else { [root.as_bytes(), b"/"].concat() };
    let mut out = match survivors(&prefix, &outcomes) {
        Ok(out) => out,
        Err(e) => {
            let problem = format!("cargo-mutants wrote a mutant's outcome the gate cannot read ({e})");
            return (vec![not_run(&problem, LANGUAGE)], None);
        }
    };
    let mut counts = counted(&outcomes, total_mutants(output));
    counts.budget_reached = done.stopped;
    if done.stopped {
        let tried = outcomes.iter().filter(|o| o.summary.as_str().is_some_and(|s| TRIED.contains(&s))).count();
        let when = if outcomes.is_empty() {
            format!("before cargo-mutants had tested the unmutated baseline of {place}")
        } else {
            format!("after {tried} of the mutants cargo-mutants made of {place}")
        };
        let message = format!(
            "budget reached {when}: it was stopped at {budget} seconds (`--mutation-budget`), so the mutants it did \
             not try may survive too."
        );
        out.push(finding(None, None, BUDGET_REACHED, message));
    }
    // A run that wrote no mutant's outcome and was not stopped made none, and has no counts.
    let made = outcomes.iter().any(|o| o.scenario != "Baseline");
    (out, (done.stopped || made).then_some(counts))
}

/// What cargo-mutants made of the mutants of `outcomes`, its run's, of which it made `total` in all, None when it does
/// not say: killed and survived as [`TRIED`] and [`SURVIVED`] count them, and untried those of the total it wrote no
/// outcome of. cargo-mutants tells no mutant untested.
fn counted(outcomes: &[Outcome], total: Option<usize>) -> MutantCounts {
    let mutants: Vec<&str> =
        outcomes.iter().filter(|o| o.scenario != "Baseline").filter_map(|o| o.summary.as_str()).collect();
    let survived = mutants.iter().filter(|&&s| s == SURVIVED).count();
    let tried = mutants.iter().filter(|s| TRIED.contains(s)).count();
    MutantCounts {
        killed: tried - survived,
        survived,
        untried: total.map(|total| total.saturating_sub(mutants.len())),
        ..MutantCounts::default()
    }
}

/// How many mutants cargo-mutants made, as it writes `total_mutants` to outcomes.json in `output`, its mutants.out,
/// once it has listed them; None when the file or the number cannot be read.
fn total_mutants(output: &Path) -> Option<usize> {
    let read: Value = serde_json::from_slice(&std::fs::read(output.join("outcomes.json")).ok()?).ok()?;
    usize::try_from(read.get("total_mutants")?.as_u64()?).ok()
}

/// One outcome cargo-mutants wrote, as it writes it: its scenario, "Baseline" or `{"Mutant": {...}}`, and its
/// summary, a string, as [`SURVIVED`] and [`TRIED`] name them.
#[derive(Debug, PartialEq)]
struct Outcome {
    scenario: Value,
    summary: Value,
}

/// What `log`, the log cargo-mutants writes of an unmutated baseline that failed (mutants.out/log/baseline.log),
/// says went wrong, in one line, from whichever comes first of: the first line that opens a Rust panic, with what
/// report::failure_summary keeps of a failing test's detail after it; the first unindented line that opens an error
/// of rustc's or cargo's (`error:` or `error[`), with the location rustc names on the line after it (`-->
/// file:line:col`). A build that fails does so before any test runs, and a failing test's panic comes before
/// nextest's closing error. Without either, the last line but those that open with `*** `, cargo-mutants' own;
/// "nothing" when there is none. Lines are taken without the whitespace at either end, as nextest indents what a test
/// printed; that indent is what tells an `error:` a test printed from cargo's.
fn baseline_cause(log: &str) -> String {
    let raw: Vec<&str> = log.split('\n').collect();
    let lines: Vec<&str> = raw.iter().map(|line| text::py_strip(line)).collect();
    for (k, line) in lines.iter().enumerate() {
        if line.starts_with("thread '") && line.contains(" panicked at ") {
            return crate::report::failure_summary(&lines[k..].join("\n"));
        }
        if raw[k].starts_with("error:") || raw[k].starts_with("error[") {
            let at = lines.get(k + 1).filter(|next| next.starts_with("--> "));
            return at.map_or(line.to_string(), |at| format!("{line} {at}"));
        }
    }
    let last = lines.iter().rev().find(|line| !line.is_empty() && !line.starts_with("*** "));
    last.map_or("nothing".into(), |line| line.to_string())
}

/// The outcomes cargo-mutants wrote to outcomes.json in `output`, its mutants.out; cargo-mutants rewrites the file
/// after each mutant, so a run it was stopped in leaves those it finished. Errs with the problem, a clause, when it
/// cannot be read, or an outcome has no scenario or no summary that is a string.
fn outcomes(output: &Path) -> Result<Vec<Outcome>, String> {
    let path = output.join("outcomes.json");
    let named = text::shown_path(path.as_os_str());
    let bytes = std::fs::read(&path).map_err(|e| format!("{named}: {e}"))?;
    let read: Value = serde_json::from_slice(&bytes).map_err(|e| format!("{named}: {e}"))?;
    let Some(Value::Array(outcomes)) = read.get("outcomes") else {
        return Err(format!("{named} holds no list of outcomes"));
    };
    outcomes
        .iter()
        .map(|o| match (o.get("scenario"), o.get("summary")) {
            (Some(scenario), Some(summary @ Value::String(_))) => {
                Ok(Outcome { scenario: scenario.clone(), summary: summary.clone() })
            }
            _ => Err(format!("{named} holds an outcome without a scenario or a summary")),
        })
        .collect()
}

/// A `survived` finding for each function of which `outcomes` hold a missed mutant, at the line its fn's span
/// starts, in the file cargo-mutants names with `prefix`, its workspace's directory and a slash, before it, in the
/// order cargo-mutants first tried a mutant of each: how many of its tried mutants survived, and what the first
/// [`SURVIVOR_EXAMPLES`] of them change, in the order cargo-mutants tried them, by the description in its name, as
/// `line 10: replace > with == in unchecked`. Errs, a clause, when a mutant tried has no file, span or name.
fn survivors(prefix: &[u8], outcomes: &[Outcome]) -> Result<Vec<Finding>, String> {
    // A function by its path, name and fn line; each with its mutants tried, and whether each survived.
    type Function = (OsString, String, u32);
    let mut functions: Vec<(Function, Vec<(bool, Mutant)>)> = vec![];
    for o in outcomes {
        let summary = o.summary.as_str().unwrap_or_default();
        let Some(mutant) = o.scenario.get("Mutant").filter(|m| truthy(m) && TRIED.contains(&summary)) else {
            continue;
        };
        let mutant = Mutant::read(mutant)?;
        let path = OsString::from_vec([prefix, mutant.file.as_bytes()].concat());
        let key = (path, mutant.function.clone(), mutant.fn_line);
        let tried = (summary == SURVIVED, mutant);
        match functions.iter_mut().find(|(k, _)| *k == key) {
            Some((_, mine)) => mine.push(tried),
            None => functions.push((key, vec![tried])),
        }
    }
    let mut out = vec![];
    for ((path, name, line), tried) in functions {
        let survived: Vec<&Mutant> = tried.iter().filter(|(s, _)| *s).map(|(_, m)| m).collect();
        if survived.is_empty() {
            continue;
        }
        let examples: Vec<String> = survived
            .iter()
            .take(SURVIVOR_EXAMPLES)
            .map(|m| format!("line {}: {}", m.line, m.name.split_once(": ").map_or(m.name.as_str(), |(_, d)| d)))
            .collect();
        let message = format!(
            "{} of {} mutants of `{name}` survived its tests: {}.",
            survived.len(),
            tried.len(),
            examples.join("; ")
        );
        out.push(finding(Some(&path), Some(line), "survived", message));
    }
    Ok(out)
}

/// Whether a JSON value counts as true where Python's truth would: not null, false, 0, "", [] or {}.
fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64() != Some(0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

/// A mutant cargo-mutants tried, as [`survivors`] reads it from its scenario's "Mutant".
struct Mutant {
    /// Its file, from its workspace's directory.
    file: String,
    /// Its line, where its span starts.
    line: u32,
    /// Its name, its place, a colon and a space, then what it changes.
    name: String,
    /// Its function's name, `?` when cargo-mutants names none, and the line its fn starts at, the mutant's own when
    /// cargo-mutants gives the function no span.
    function: String,
    fn_line: u32,
}

impl Mutant {
    /// The mutant `m` describes; errs, naming what is missing, when it has no file, span or name.
    fn read(m: &Value) -> Result<Mutant, String> {
        let start_line = |span: Option<&Value>| {
            span.and_then(|s| s.get("start")?.get("line")?.as_u64()).and_then(|n| u32::try_from(n).ok())
        };
        let string = |key: &str| m.get(key).and_then(Value::as_str).map(String::from).ok_or(format!("no `{key}`"));
        let line = start_line(m.get("span")).ok_or("no `span` with a start line")?;
        let function = m.get("function").filter(|f| truthy(f));
        let name = function.and_then(|f| f.get("function_name")?.as_str()).unwrap_or("?");
        let fn_line = function
            .and_then(|f| f.get("span"))
            .map_or(Ok(line), |span| start_line(Some(span)).ok_or("no function `span` with a start line"))?;
        Ok(Mutant { file: string("file")?, line, name: string("name")?, function: name.to_string(), fn_line })
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use serde_json::json;

    use super::*;
    use crate::scratch::ScratchDir;

    /// One outcome as cargo-mutants 27 writes it to outcomes.json, of a mutant at `line` of src/lib.rs of `function`,
    /// whose fn starts at `fn_line`, named `name` after its place.
    fn mutant(name: &str, summary: &str, function: &str, fn_line: u32, line: u32) -> Value {
        json!({
            "scenario": {"Mutant": {
                "name": format!("src/lib.rs:{line}:7: {name}"),
                "file": "src/lib.rs",
                "span": {"start": {"line": line}},
                "function": {"function_name": function, "span": {"start": {"line": fn_line}}},
            }},
            "summary": summary,
        })
    }

    /// [`mutant`] of `unchecked`, whose fn starts at line 9, at line 10.
    fn unchecked(name: &str, summary: &str) -> Value {
        mutant(name, summary, "unchecked", 9, 10)
    }

    fn baseline(summary: &str) -> Value {
        json!({"scenario": "Baseline", "summary": summary})
    }

    /// `values` as [`outcomes`] reads them.
    fn read(values: &[Value]) -> Vec<Outcome> {
        let dir = ScratchDir::new();
        write_outcomes(&dir, values);
        outcomes(&dir).unwrap()
    }

    fn write_outcomes(dir: &Path, values: &[Value]) {
        std::fs::write(dir.join("outcomes.json"), json!({"outcomes": values}).to_string()).unwrap();
    }

    fn survived(path: &str, line: u32, message: &str) -> Finding {
        finding(Some(OsStr::new(path)), Some(line), "survived", message.into())
    }

    #[test]
    fn missed_survives_caught_and_timeout_are_tried_and_unviable_is_not() {
        let outcomes = read(&[
            baseline("Success"),
            unchecked("replace > with == in unchecked", "MissedMutant"),
            unchecked("replace > with < in unchecked", "CaughtMutant"),
            unchecked("replace unchecked -> bool with true", "Timeout"),
            unchecked("replace unchecked -> bool with false", "Unviable"),
            mutant("replace * with + in checked", "CaughtMutant", "checked", 5, 6),
        ]);
        assert_eq!(
            survivors(b"engine/", &outcomes),
            Ok(vec![survived(
                "engine/src/lib.rs",
                9,
                "1 of 3 mutants of `unchecked` survived its tests: line 10: replace > with == in unchecked."
            )])
        );
    }

    #[test]
    fn a_finding_shows_the_first_examples_only() {
        let outcomes: Vec<Value> =
            "<=>!".chars().map(|op| unchecked(&format!("replace > with {op} in unchecked"), "MissedMutant")).collect();
        let found = survivors(b"", &read(&outcomes)).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].message.matches("replace").count(), SURVIVOR_EXAMPLES);
        assert!(found[0].message.starts_with("4 of 4 mutants of `unchecked` survived its tests: "));
    }

    #[test]
    fn a_survivor_is_named_by_what_cargo_mutants_knows_of_its_function() {
        let mut bare = mutant("replace a: b with c in nameless", "MissedMutant", "unchecked", 9, 12);
        bare["scenario"]["Mutant"]["function"] = json!({});
        let mut spanless = mutant("replace x with y in spanless", "MissedMutant", "spanless", 9, 20);
        spanless["scenario"]["Mutant"]["function"].as_object_mut().unwrap().remove("span");
        let two: Vec<Value> =
            "<=".chars().map(|op| unchecked(&format!("replace > with {op} in unchecked"), "MissedMutant")).collect();
        let found = survivors(b"", &read(&[bare, spanless, two[0].clone(), two[1].clone()])).unwrap();
        let found: Vec<(Option<u32>, &str)> = found.iter().map(|f| (f.line, f.message.as_str())).collect();
        assert_eq!(
            found,
            vec![
                (Some(12), "1 of 1 mutants of `?` survived its tests: line 12: replace a: b with c in nameless."),
                (Some(20), "1 of 1 mutants of `spanless` survived its tests: line 20: replace x with y in spanless."),
                (
                    Some(9),
                    "2 of 2 mutants of `unchecked` survived its tests: line 10: replace > with < in unchecked; \
                       line 10: replace > with = in unchecked."
                ),
            ]
        );
    }

    #[test]
    fn unreadable_outcomes_are_a_problem() {
        let dir = ScratchDir::new();
        assert!(outcomes(&dir).unwrap_err().contains("outcomes.json: No such file"));
        write_outcomes(&dir, &[json!({"scenario": "Baseline"})]);
        let problem = outcomes(&dir).unwrap_err();
        assert!(problem.ends_with("outcomes.json holds an outcome without a scenario or a summary"), "{problem}");
        std::fs::write(dir.join("outcomes.json"), "{}").unwrap();
        assert!(outcomes(&dir).unwrap_err().ends_with("outcomes.json holds no list of outcomes"));
        write_outcomes(&dir, &[baseline("Success")]);
        assert_eq!(outcomes(&dir), Ok(vec![Outcome { scenario: json!("Baseline"), summary: json!("Success") }]));
    }

    /// A function of `path` from the line of its `fn` to `last`.
    fn edited(path: &str, line: u32, last: u32) -> Edited {
        Edited { path: path.into(), name: "f".into(), line, last }
    }

    #[test]
    fn cargo_mutants_selects_a_function_s_mutants_by_its_file_from_the_workspace_and_its_lines() {
        let re = mutants_of(OsStr::new("engine"), &edited("engine/src/a+b.rs", 9, 11));
        assert_eq!(re, r"^src/a\+b\.rs:(?:9|10|11):");
        let re = regex::Regex::new(&re).unwrap();
        for (name, selected) in [
            ("src/a+b.rs:10:5: replace f -> u32 with 0", true),
            ("src/a+b.rs:1:5: replace g -> u32 with 0", false),
            ("src/a+b.rs:110:5: replace h -> u32 with 0", false),
            ("src/x/a+b.rs:10:5: replace f -> u32 with 0", false),
        ] {
            assert_eq!(re.is_match(name), selected, "{name}");
        }
        assert_eq!(mutants_of(OsStr::new(""), &edited("src/lib.rs", 2, 2)), r"^src/lib\.rs:(?:2):");
        // Only the path's start is the workspace's directory, which may recur below it.
        let nested = edited("core/lib/core/src/x.rs", 4, 4);
        assert_eq!(mutants_of(OsStr::new("core"), &nested), r"^lib/core/src/x\.rs:(?:4):");
    }

    #[test]
    fn the_workspace_is_the_one_cargo_tells() {
        let dir = ScratchDir::new();
        let package = "\nversion = '0.1.0'\nedition = '2021'\n";
        for (path, text) in [
            ("Cargo.toml", "[workspace]\nmembers = ['engine']\nexclude = ['tools/x']\n".to_string()),
            ("engine/Cargo.toml", format!("[package]\nname = 'engine'{package}")),
            ("engine/src/lib.rs", String::new()),
            ("tools/x/Cargo.toml", format!("[package]\nname = 'x'{package}")),
            ("tools/x/src/main.rs", "fn main() {}\n".to_string()),
        ] {
            std::fs::create_dir_all(dir.join(path).parent().unwrap()).unwrap();
            std::fs::write(dir.join(path), text).unwrap();
        }
        let root = |path: &str| cargo_roots(&dir, [OsStr::new(path)].into_iter()).remove(OsStr::new(path)).unwrap();
        assert_eq!(root("engine/src/lib.rs"), Ok("".into()));
        std::fs::remove_file(dir.join("Cargo.toml")).unwrap();
        assert_eq!(root("engine/src/lib.rs"), Ok("engine".into()));
        assert_eq!(root("tools/x/src/main.rs"), Ok("tools/x".into()));
        assert_eq!(root("src/lib.rs"), Err("no Cargo.toml lies above it".into()));
        std::os::unix::fs::symlink("Cargo.toml", dir.join("Cargo.toml")).unwrap();
        let eloop = std::fs::metadata(dir.join("Cargo.toml")).unwrap_err();
        let why = format!("its package cannot be told, since the gate cannot stat `Cargo.toml`: {eloop}");
        assert_eq!(root("src/lib.rs"), Err(why));
    }

    /// A run that exited with `exit_code`, stopped by the deadline or not, having said "it said so".
    fn done(exit_code: i32, stopped: bool) -> Finished {
        Finished { status: exit_code, stdout: vec![], stderr: b"it said so\n".to_vec(), stopped }
    }

    /// [`run_findings`] of `done` in the workspace at engine, under a budget of 30 seconds, having written
    /// `outcomes`, when given, to its mutants.out.
    fn engine_findings(done: &Finished, outcomes: Option<&[Value]>) -> Vec<Finding> {
        let dir = ScratchDir::new();
        if let Some(outcomes) = outcomes {
            write_outcomes(&dir, outcomes);
        }
        run_findings(done, &dir, OsStr::new("engine"), 30).0
    }

    #[test]
    fn a_run_that_finds_nothing_to_mutate_gives_nothing_and_one_that_fails_without_outcomes_is_not_run() {
        assert_eq!(engine_findings(&done(0, false), None), vec![]);
        let found = engine_findings(&done(1, false), None);
        assert_eq!(found.len(), 1);
        assert_eq!((found[0].rule.as_str(), &found[0].path), ("not-run", &None));
        let message = &found[0].message;
        assert!(message.starts_with("cargo-mutants, exiting with status 1, wrote no outcomes the gate can read ("));
        assert!(message.contains("outcomes.json: No such file"), "{message}");
        assert!(message.ends_with("): it said so; the change's Rust was not mutation-tested."), "{message}");
    }

    #[test]
    fn the_survivors_of_a_run_that_ends_are_found_under_the_workspace() {
        let outcomes = [baseline("Success"), unchecked("replace > with == in unchecked", "MissedMutant")];
        assert_eq!(
            engine_findings(&done(0, false), Some(&outcomes)),
            vec![survived(
                "engine/src/lib.rs",
                9,
                "1 of 1 mutants of `unchecked` survived its tests: line 10: replace > with == in unchecked."
            )]
        );
    }

    #[test]
    fn a_run_stopped_before_its_baseline_is_budget_reached() {
        assert_eq!(
            engine_findings(&done(-2, true), None),
            vec![finding(None, None, "budget-reached",
            "budget reached before cargo-mutants had tested the unmutated baseline of the workspace at `engine`: it \
             was stopped at 30 seconds (`--mutation-budget`), so the mutants it did not try may survive too.".into())]
        );
    }

    #[test]
    fn a_run_stopped_after_some_mutants_counts_those_it_tried() {
        let outcomes = [
            baseline("Success"),
            unchecked("replace > with < in unchecked", "CaughtMutant"),
            unchecked("replace > with == in unchecked", "MissedMutant"),
            unchecked("replace unchecked -> bool with true", "Timeout"),
            unchecked("replace unchecked -> bool with false", "Unviable"),
        ];
        let found = engine_findings(&done(-2, true), Some(&outcomes));
        let rules: Vec<&str> = found.iter().map(|f| f.rule.as_str()).collect();
        assert_eq!(rules, ["survived", "budget-reached"]);
        assert_eq!(
            found[1].message,
            "budget reached after 3 of the mutants cargo-mutants made of the workspace at \
            `engine`: it was stopped at 30 seconds (`--mutation-budget`), so the mutants it did not try may survive \
            too."
        );
    }

    #[test]
    fn a_run_counts_its_mutants_and_those_of_the_total_it_wrote_no_outcome_of() {
        let outcomes = [
            baseline("Success"),
            unchecked("replace > with < in unchecked", "CaughtMutant"),
            unchecked("replace > with == in unchecked", "MissedMutant"),
            unchecked("replace unchecked -> bool with true", "Timeout"),
            unchecked("replace unchecked -> bool with false", "Unviable"),
        ];
        let counts = |done: &Finished, total: Option<u64>| {
            let dir = ScratchDir::new();
            let mut written = json!({"outcomes": outcomes});
            if let Some(total) = total {
                written["total_mutants"] = json!(total);
            }
            std::fs::write(dir.join("outcomes.json"), written.to_string()).unwrap();
            run_findings(done, &dir, OsStr::new("engine"), 30).1
        };
        let tried = MutantCounts { killed: 2, survived: 1, ..MutantCounts::default() };
        assert_eq!(counts(&done(0, false), Some(4)), Some(MutantCounts { untried: Some(0), ..tried }));
        assert_eq!(
            counts(&done(-2, true), Some(7)),
            Some(MutantCounts { untried: Some(3), budget_reached: true, ..tried })
        );
        assert_eq!(counts(&done(-2, true), None), Some(MutantCounts { budget_reached: true, ..tried }));
        let dir = ScratchDir::new();
        assert_eq!(run_findings(&done(-2, true), &dir, OsStr::new("engine"), 30).1, Some(MutantCounts::cut_short()));
        assert_eq!(run_findings(&done(0, false), &dir, OsStr::new("engine"), 30).1, None);
        write_outcomes(&dir, &[baseline("Success")]);
        assert_eq!(run_findings(&done(0, false), &dir, OsStr::new("engine"), 30).1, None, "no mutant made");
    }

    /// [`run_findings`] of a run in the workspace at engine whose unmutated baseline failed, having written `log`,
    /// when given, as its baseline.log.
    fn failed_baseline(log: Option<&str>) -> Vec<Finding> {
        let dir = ScratchDir::new();
        write_outcomes(&dir, &[baseline("Failure")]);
        if let Some(log) = log {
            std::fs::create_dir_all(dir.join("log")).unwrap();
            std::fs::write(dir.join("log/baseline.log"), log).unwrap();
        }
        let (found, counts) = run_findings(&done(4, false), &dir, OsStr::new("engine"), 30);
        assert_eq!(counts, None, "a failed baseline tried no mutant");
        found
    }

    /// The finding of a failed baseline whose log said `said`.
    fn baseline_not_run(said: &str) -> Vec<Finding> {
        vec![not_run(
            &format!(
            "the unmutated baseline of the workspace at `engine` did not pass (Failure, as cargo-mutants words it), \
             so it tried no mutant; its log said: {said}"
        ),
            "Rust",
        )]
    }

    #[test]
    fn a_baseline_that_fails_to_build_is_not_run_and_says_the_compiler_s_error() {
        let log = "\n*** baseline\n\n*** /bin/cargo nextest run --no-run --verbose --package=calc@0.1.0\n   \
                   Compiling calc v0.1.0 (/tmp/x)\nerror[E0583]: file not found for module `extra`\n --> \
                   src/lib.rs:1:1\n  |\n1 | mod extra;\n  | ^^^^^^^^^^\n\nerror: could not compile `calc` (lib) \
                   due to 1 previous error\n\n*** result: Failure(101)\n";
        assert_eq!(
            failed_baseline(Some(log)),
            baseline_not_run("error[E0583]: file not found for module `extra` --> src/lib.rs:1:1")
        );
        let full = "*** /bin/cargo nextest run --no-run\nerror: failed to write /tmp/x/target: No space left on \
                    device (os error 28)\n*** result: Failure(101)\n";
        assert_eq!(
            failed_baseline(Some(full)),
            baseline_not_run("error: failed to write /tmp/x/target: No space left on device (os error 28)")
        );
    }

    #[test]
    fn a_baseline_whose_test_fails_is_not_run_and_says_its_panic() {
        let log = "*** /bin/cargo nextest run --verbose\n        FAIL [   0.021s] (1/1) calc t\n  \
                   stderr ───\n    error: connection refused\n    \
                   thread 't' (13) panicked at src/lib.rs:4:8:\n    \
                   assertion `left == right` failed: sums differ\n      left: 3\n    OCTOFLOW_TEST_SEED=7 \
                   was this failing test's run seed\nerror: test run failed\n\
                   *** result: Failure(100)\n";
        assert_eq!(
            failed_baseline(Some(log)),
            baseline_not_run(
                "thread 't' (13) panicked at src/lib.rs:4:8: assertion `left == right` failed: sums differ \
                 OCTOFLOW_TEST_SEED=7 was this failing test's run seed"
            )
        );
    }

    #[test]
    fn a_failed_baseline_without_an_error_or_a_panic_says_its_last_line_or_that_its_log_is_missing() {
        let log = "*** /bin/cargo nextest run\nKilled\n\n*** result: Failure(137)\n";
        assert_eq!(failed_baseline(Some(log)), baseline_not_run("Killed"));
        assert_eq!(failed_baseline(Some("*** baseline\n")), baseline_not_run("nothing"));
        let [missing] = &failed_baseline(None)[..] else { panic!("not one finding") };
        let said = "so it tried no mutant; its log could not be read: ";
        let missing_file = "/log/baseline.log: No such file or directory (os error 2); ";
        assert!(missing.message.contains(said) && missing.message.contains(missing_file), "{}", missing.message);
    }

    #[test]
    fn a_mutant_s_outcome_the_gate_cannot_read_is_not_run() {
        let nameless = json!({"scenario": {"Mutant": {"name": "no file"}}, "summary": "MissedMutant"});
        let outcomes = [baseline("Success"), nameless];
        assert_eq!(
            engine_findings(&done(2, false), Some(&outcomes)),
            vec![not_run(
                "cargo-mutants wrote a mutant's outcome the gate cannot read (no `span` with a start line)",
                "Rust"
            )]
        );
    }

    /// [`run_workspace`] in the copy `tree`, writing under `scratch`, on a function of `path` in the workspace at
    /// `root`, with `seconds` left of a budget of 30.
    fn workspace_run(tree: &Path, scratch: &Path, root: &str, path: &str, seconds: u64) -> Turn {
        let run = Run { tree, scratch };
        let f = edited(path, 1, 3);
        let budget = Budget::ending_in(30, Duration::from_secs(seconds));
        run_workspace(&run, OsStr::new(root), &[&f], &budget, &Tally::default())
    }

    #[test]
    fn a_run_past_its_deadline_starts_nothing() {
        // The tree is missing, so a cargo-mutants started there would be a could-not-start finding.
        let dir = ScratchDir::new();
        let (tree, scratch) = (dir.join("missing"), dir.join("run"));
        let reached = |at: &str| {
            let message = format!(
                "budget reached before cargo-mutants started on the workspace at `{at}`: the 30 \
                                   seconds of `--mutation-budget` left too little to run and stop it, so its mutants \
                                   were not tried."
            );
            Turn::Stopped(vec![finding(None, None, BUDGET_REACHED, message)])
        };
        // 15 seconds are the stop's grace and the wait for what a killed run printed.
        assert_eq!(workspace_run(&tree, &scratch, "engine", "engine/src/a.rs", 15), reached("engine"));
        assert_eq!(workspace_run(&tree, &scratch, "", "src/a.rs", 0), reached("."));
        assert!(!scratch.exists());
    }

    #[test]
    fn an_output_directory_that_cannot_be_made_or_a_cargo_mutants_that_cannot_start_is_not_run() {
        let dir = ScratchDir::new();
        std::fs::write(dir.join("a-file"), "").unwrap();
        let found = workspace_run(&dir, &dir.join("a-file/run"), "engine", "engine/src/a.rs", 600);
        assert_eq!(
            found,
            Turn::Finished(vec![not_run(
                "could not make the directory for cargo-mutants' output: Not a \
                                                       directory (os error 20)",
                "Rust"
            )])
        );
        let found = workspace_run(&dir.join("missing"), &dir.join("run"), "engine", "engine/src/a.rs", 600);
        let problem = "could not start cargo-mutants: No such file or directory (os error 2)";
        assert_eq!(found, Turn::Finished(vec![not_run(problem, "Rust")]));
        assert_eq!(
            not_run("it failed", "Rust"),
            finding(None, None, "not-run", "it failed; the change's Rust was not mutation-tested.".into())
        );
    }
}
