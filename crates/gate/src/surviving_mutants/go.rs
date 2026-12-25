//! The surviving-mutants check's Go half: gremlins (<https://gremlins.dev>) mutates the Go functions a change edits
//! and runs each mutant against all of its module's tests. The check itself is mod.rs.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::Duration;

use checks::{ChangedFile, Finding, Side};
use regex::bytes::Regex;

use crate::budget::{run_in_turn, Budget, Turn, BUDGET_REACHED};
use crate::change::MUTMUT_STATE;
use crate::copies::{finding, remove_entry, ScratchCopy};
use crate::git::shell_quote_bytes;
use crate::languages::GO_MANIFEST;
use crate::metrics::MutantCounts;
use crate::paths::{file_at, rel_path, Unstatable};
use crate::process::{run, run_with, Extras, Finished};
use crate::sources::{project_dir, GoChange};
use crate::text;

use super::{dir_name, edits, not_reached, not_run, unread_not_run, Edited, Tally, STOP_GRACE, SURVIVOR_EXAMPLES};

/// This half's language, as its `not-run` findings name it.
const LANGUAGE: &str = "Go";

/// How each status gremlins 0.6 to 0.10 prints for a mutant counts: a mutant that LIVED survived its module's tests; a
/// KILLED one did not, nor did one whose tests outlived gremlins' timeout, TIMED OUT, or from 0.9 RUN TIMED OUT, which
/// tells a test binary that ran past its `-timeout` apart from a run stopped while it still built. A FLAKY one (0.9,
/// only under `--confirm-kills`, which the gate never passes but a module's .gremlins.yaml can set) was KILLED, then
/// passed every test on a rerun: it counts as surviving, since the module asked for kills to be confirmed and its tests
/// failed to confirm this one. One NOT COVERED is on a line no test runs, so gremlins did not try it, and could not
/// have found it caught. NOT VIABLE, which does not build, and SKIPPED, outside the lines the gate gave it or, from
/// 0.8, under a `//nomutant:` directive, were not tried, nor was 0.8's ERRORED, one whose tests could not be run or
/// ended without a verdict (a crash, a signal, `--test-memory-limit`, and from 0.9.1 a build tool killed by a signal).
const SURVIVED: [&str; 2] = ["LIVED", "FLAKY"];
const TRIED: [&str; 5] = ["LIVED", "FLAKY", "KILLED", "TIMED OUT", "RUN TIMED OUT"];
const NOT_COVERED: &str = "NOT COVERED";
const ERRORED: &str = "ERRORED";
const SKIPPED: &str = "SKIPPED";

/// The statuses gremlins exits with once it has finished, every mutant's line printed (internal/report/report.go
/// `assess`): 0; 10 and 11 for a threshold missed, in 0.9 also one a module's .gremlins.yaml sets for a package, which
/// no flag overrides; 12 for a mutant in a status of `--fail-on`; and, from 0.8, 19 for a run with no mutant KILLED or
/// LIVED, but with one at least TIMED OUT, RUN TIMED OUT, ERRORED, NOT VIABLE or FLAKY.
const FINISHED: [i32; 5] = [0, 10, 11, 12, 19];

/// Flags only some gremlins from 0.6 on have, that pin a key a module's .gremlins.yaml, or for `mutant` gremlins'
/// environment, could set, each with the value that leaves it off, or at gremlins' default: `--threshold-mcover` up to
/// 0.9, renamed `--threshold-mutant-coverage` in 0.10, which warns of the old name; `--compile-allowance` from 0.9; the
/// others from 0.8. A coverage profile the module names would stand in for the first run of its tests, so that tests
/// that fail without any mutant would count every one as caught. gremlins refuses a flag it does not know, so a run is
/// given those its help defines ([`pins_in`]). The module can still set any key neither here nor among the flags
/// [`Gremlins::unleash`] always gives.
const VARYING_PINS: [&str; 8] = [
    "--threshold-mcover=0",
    "--threshold-mutant-coverage=0",
    "--fail-on=",
    "--timeout-min=0s",
    "--timeout-max=0s",
    "--mutant=",
    "--coverage-profile=",
    "--compile-allowance=0s",
];

/// How many times as long as the module's tests took in gremlins' first run of them, with their coverage, a mutant's
/// tests may run before gremlins counts them timed out (its `--timeout-coefficient`; 3 by default up to 0.8, 5 from
/// 0.9). Up to 0.8 the timeout also covers building the module's packages anew, which the first run took from the build
/// cache, so 3 left too little on a small module. From 0.9 the build has an allowance of its own, two minutes, and the
/// timeout bounds the test binary's run alone; the 60-second floor 0.9 puts under a package's own timeout does not
/// apply, since `--integration` times every mutant by the whole run.
const TIMEOUT_COEFFICIENT: u32 = 10;

/// The Go functions the change that `go` reads edits, in path and line order, and a `not-run` finding for each file
/// whose functions cannot be told, as one that does not parse.
///
/// A function counts when the change edits it (surviving_mutants::edits): a function or method, with a body, of a Go
/// file that is code under test (GoChange::is_code) and read in the working tree, so not generated, vendored or a
/// symlink. One whose file's base has a function of its name with the same declaration, its receiver, parameters,
/// results and body, whatever its comments and layout ([`unchanged_declarations`]), does not count: an edit to its
/// comments or layout alone changes nothing gremlins mutates, while one to its signature alone can change what its body
/// does.
pub(super) fn edited_functions(go: &GoChange) -> (Vec<Edited>, Vec<Finding>) {
    let (mut edited, mut unread) = (vec![], vec![]);
    let none = BTreeSet::new();
    for file in &go.files {
        let Some(after) = file.after.as_ref().filter(|side| !side.among_tests && go.is_code(&side.path)) else {
            continue;
        };
        let removed = go.change.removal_points.get(&after.path).unwrap_or(&none);
        match edited_in(go, file, after, removed) {
            Ok(functions) => edited.extend(functions),
            Err(not_run) => unread.push(not_run),
        }
    }
    (edited, unread)
}

/// The functions of `file`, whose working-tree side is `after`, that the change edits, as [`edited_functions`] counts
/// them, in line order; `removed` is the lines of `after` that lines removed from the base lay between, as
/// Change::removal_points gives them. Errs with the `not-run` finding for `after` where it cannot be read as Go.
fn edited_in(go: &GoChange, file: &ChangedFile, after: &Side, removed: &BTreeSet<u32>) -> Result<Vec<Edited>, Finding> {
    if file.added.is_empty() && removed.is_empty() {
        return Ok(vec![]);
    }
    let source = after.source.as_ref().map_err(|unreadable| unread_not_run(&after.path, unreadable))?;
    let touched: Vec<(usize, &model::Function)> =
        (source.functions.iter().enumerate()).filter(|(_, f)| edits(f, &file.added, removed)).collect();
    // A body unchanged is the rare case, and only it needs the declarations, which are read anew.
    let base = file.before.as_ref().and_then(|side| side.source.as_ref().ok());
    let same_body = |f: &model::Function| {
        base.is_some_and(|base| base.functions.iter().any(|b| b.name == f.name && b.body == f.body))
    };
    let unchanged = if touched.iter().any(|(_, f)| same_body(f)) { unchanged_declarations(go, file) } else { vec![] };
    let edited = touched.into_iter().filter(|(k, _)| !unchanged.get(*k).copied().unwrap_or(false));
    Ok(edited.map(|(_, f)| Edited::of(&after.path, f)).collect())
}

/// For each function of `file`'s working-tree side, in the order lang_go::read gives them, whether its base side has
/// a function of its name with the same declaration (lang_go::declarations): an edit of it, if any, touched only its
/// comments and layout. Both sides' declarations are read anew from the bytes `go` read of them; where either side
/// was not read as Go or does not parse, as where the file has no base, none is unchanged, so its functions count as
/// edited.
fn unchanged_declarations(go: &GoChange, file: &ChangedFile) -> Vec<bool> {
    let (Some(before), Some(after)) = (&file.before, &file.after) else { return vec![] };
    let declarations = |source: Option<&[u8]>| source.and_then(|bytes| lang_go::declarations(bytes).ok());
    let base = declarations(go.source_at_base(&before.path));
    let now = declarations(go.source_now(&after.path));
    let (Some(base), Some(now)) = (base, now) else { return vec![] };
    now.iter().map(|declared| base.contains(declared)).collect()
}

/// Go's findings of the surviving-mutants check on `functions`, [`edited_functions`]' of `go`, in no order.
///
/// Runs gremlins, until `budget` runs out, on each Go module that holds one of them, the directory of the go.mod
/// nearest above its file, in path order of the modules, in `copy`, a copy of the working tree, beside each run's
/// files in its scratch directory, after removing mutmut's state from the copy. gremlins is told to diff against
/// `base`, the change's.
///
/// gremlins mutates only the lines it reads as changed from `git diff --merge-base <base>`, run in the module's
/// directory (`git -C <it> diff --relative --merge-base <base>` from 0.7.0), whose names it takes as paths from there:
/// the git a run finds first on PATH gives it the module's edited functions as a diff ([`diff_of`]) instead, and
/// answers the question gremlins asks from 0.8.0 for the files git does not track with none, and passes any other
/// command to git. So it mutates the edited functions whole, though the copy has no repository to diff; from 0.9 it
/// asks only where the module lies in one, which [`mark_repository`] makes it seem to. Each function with mutants that
/// survived is a `survived` finding at its `func` line, with how many of the mutants tried of it they were and the
/// first [`SURVIVOR_EXAMPLES`] of them; one with mutants on lines no test runs an `untested` one, with how many; and
/// one with mutants whose tests gremlins could not run (ERRORED) a `not-run` one at its `func` line, with how many and
/// the first [`SURVIVOR_EXAMPLES`] of them. One the module's configuration keeps from being mutated by its
/// `exclude-files` is a `not-mutated` one ([`hidden_functions`]); any other gremlins makes no mutant of gives nothing.
/// The budget running out is a `budget-reached` finding; a function whose file lies under no go.mod in the copy, as
/// where the change deletes it, or under one that cannot be stat'ed, a `not-mutated` one; a run that cannot be made or
/// fails, and mutmut's state that cannot be removed, a `not-run` one saying why. A run the deadline stops is a
/// `budget-reached` finding beside what the mutants it had tried showed, and each module after it a `not-run` one.
///
/// What `exclude-files` hides is asked once every module's mutants were tried, so that it costs only the budget they
/// left. Those runs try no mutant and count nothing.
///
/// Each run adds to `tally` what gremlins made of its mutants ([`run_findings`]), and a run the budget kept from
/// starting, or a module it left unreached, the counts of one cut short.
pub(super) fn go_mutants(
    copy: &ScratchCopy,
    base: &str,
    functions: &[Edited],
    budget: &Budget,
    tally: &Tally,
) -> Vec<Finding> {
    let tree = &copy.tree;
    let mut out = vec![];
    let mut modules: BTreeMap<PathBuf, Vec<&Edited>> = BTreeMap::new();
    for f in functions {
        let why = match project_dir(tree, &f.path, GO_MANIFEST) {
            Ok(Some(module)) => {
                modules.entry(module.to_path_buf()).or_default().push(f);
                continue;
            }
            Ok(None) => "no go.mod lies above its file".to_string(),
            Err(unstatable) => format!("its module cannot be told, since the gate cannot stat {unstatable}"),
        };
        let message = format!("`{}` was not mutation-tested: {why}.", f.name);
        out.push(finding(Some(&f.path), Some(f.line), "not-mutated", message));
    }
    // mutmut, run in the copy before gremlins, leaves its state there: copies of its source paths and tests, which
    // gremlins' `./...` would take for more of a module's packages, whose tests may fail there.
    if let Err(e) = remove_entry(&tree.join(MUTMUT_STATE)) {
        out.push(not_run(&format!("could not remove mutmut's state, `{MUTMUT_STATE}/`, from the copy: {e}"), LANGUAGE));
        return out;
    }
    let mut excluding = vec![];
    out.extend(run_in_turn(
        modules.iter().enumerate(),
        |(n, (module, mine))| {
            let run = Run { tree, scratch: copy.scratch.join(format!("gremlins-{n}")), base };
            run_module(&run, module, mine, budget, tally, &mut excluding)
        },
        |(_, (later, _))| {
            tally.add("go", MutantCounts::cut_short());
            not_reached("gremlins", &format!("the module at `{}`", dir_name(later.as_os_str())), LANGUAGE)
        },
    ));
    out.extend(run_in_turn(&excluding, |module| hidden_functions(module, tree, budget), Excluding::not_reached));
    out
}

/// The diff gremlins reads as the change to the module at `module`, a directory from the tree's top: for each file of
/// `functions`, each in the module, a section named by the file's path from the module's directory, with a hunk that
/// adds the lines of each function, from its `func` line to its last. The lines added are blank, as gremlins reads only
/// where they are.
fn diff_of(module: &Path, functions: &[&Edited]) -> Vec<u8> {
    let mut by_file: BTreeMap<&OsStr, Vec<&Edited>> = BTreeMap::new();
    for f in functions {
        by_file.entry(f.path.as_os_str()).or_default().push(f);
    }
    let mut out = vec![];
    for (path, mut mine) in by_file {
        mine.sort_by_key(|f| f.line);
        let name = rel_path(Path::new(path), module).into_os_string().into_vec();
        let name = name.as_slice();
        out.extend([b"diff --git a/", name, b" b/", name, b"\n--- a/", name, b"\n+++ b/", name, b"\n"].concat());
        for f in mine {
            let n = f.last - f.line + 1;
            out.extend(format!("@@ -0,0 +{},{n} @@\n", f.line).bytes());
            out.extend(b"+\n".repeat(n as usize));
        }
    }
    out
}

/// What a run of gremlins on one module reads and where it writes.
struct Run<'a> {
    /// The copy of the working tree, in which gremlins makes its own copies to mutate.
    tree: &'a Path,
    /// A directory the run makes for the diff it reads and the git that gives it, outside the copy.
    scratch: PathBuf,
    /// The change's base, as gremlins' `--diff` names it.
    base: &'a str,
}

/// `module`, a Go module's directory from the tree's top, as findings name it.
fn place_of(module: &Path) -> String {
    format!("the module at `{}`", dir_name(module.as_os_str()))
}

/// The turn of a module, named as `place`, that `budget` left too little time to run gremlins on and stop it: adds the
/// counts of a run cut short to `tally`.
fn too_late(place: &str, budget: &Budget, tally: &Tally) -> Turn {
    tally.add("go", MutantCounts::cut_short());
    let message = format!(
        "budget reached before gremlins started on {place}: the {} seconds of `--mutation-budget` left too little \
         to run and stop it, so its mutants were not tried.",
        budget.seconds()
    );
    Turn::Stopped(vec![finding(None, None, BUDGET_REACHED, message)])
}

/// Those of [`VARYING_PINS`] that the gremlins on PATH has a flag for, as its help says, asked in `dir`, the directory
/// in the copy of the module named as `place`. Its version would not tell: one built with `go install` calls itself
/// `dev`. Errs with the module's turn when gremlins cannot say, or not within `budget`, whose cut-short run goes to
/// `tally`.
fn varying_pins(dir: &Path, place: &str, budget: &Budget, tally: &Tally) -> Result<Vec<&'static str>, Turn> {
    let failed = |problem: String| Err(Turn::Finished(vec![not_run(&problem, LANGUAGE)]));
    let Some(left) = budget.before_soft_stop(STOP_GRACE) else { return Err(too_late(place, budget, tally)) };
    match run(&["gremlins", "unleash", "--help"].map(OsStr::new), dir, left) {
        Err(e) => failed(format!("could not start gremlins: {e}")),
        Ok(help) if help.stopped => Err(too_late(place, budget, tally)),
        Ok(help) if help.status != 0 => failed(format!(
            "`gremlins unleash --help`, which lists the flags it has, failed in {place} with exit status {}: {}",
            help.status,
            help.said()
        )),
        Ok(help) => Ok(pins_in(&help.stdout)),
    }
}

/// Those of [`VARYING_PINS`] whose flag `help`, what `gremlins unleash --help` prints, defines: on a line of its own
/// that begins with the flag, after its shorthand if it has one. A flag named elsewhere, as 0.9's exit statuses name
/// `--mutant`, is not defined there.
fn pins_in(help: &[u8]) -> Vec<&'static str> {
    static DEFINED: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?m-u)^ +(?:-[A-Za-z], )?(--[a-z0-9-]+)").expect("a valid regex"));
    let defined: BTreeSet<&[u8]> =
        DEFINED.captures_iter(help).filter_map(|m| m.get(1)).map(|flag| flag.as_bytes()).collect();
    let flag = |pin: &'static str| pin.split('=').next().unwrap_or(pin).as_bytes();
    VARYING_PINS.into_iter().filter(|pin| defined.contains(flag(pin))).collect()
}

/// The findings of gremlins on the module at `module`, a directory from the tree's top, on `functions`, as `run` says,
/// within `budget`: [`Turn::Stopped`] when the deadline stopped it, or was too near to start it; adds its counts to
/// `tally`, as [`go_mutants`] says. Where the run finished and printed no mutant of some of `functions`, and the
/// module's configuration may be why, adds the module to `excluding`. gremlins is not run, a `not-run` finding, where the
/// configuration it would take cannot be told ([`configuration`]), since it passes over such a file without a word.
fn run_module<'a>(
    run: &Run<'a>,
    module: &'a Path,
    functions: &[&'a Edited],
    budget: &Budget,
    tally: &Tally,
    excluding: &mut Vec<Excluding<'a>>,
) -> Turn {
    let (dir, place) = (run.tree.join(module), place_of(module));
    let configuration = match configuration(run.tree, module) {
        Ok(configuration) => configuration,
        Err(unstatable) => {
            let problem = format!("could not run gremlins in {place}: cannot stat {unstatable}");
            return Turn::Finished(vec![not_run(&problem, LANGUAGE)]);
        }
    };
    // Read before gremlins runs the module's tests here, which may put anything in its place, a named pipe too.
    let mentions = configuration.map(|name| (name, mentions_exclude_files(&dir.join(name))));
    let varying_pins = match varying_pins(&dir, &place, budget, tally) {
        Ok(pins) => pins,
        Err(turn) => return turn,
    };
    let path = match git_for_gremlins(&run.scratch, &diff_of(module, functions)) {
        Ok(path) => path,
        Err(e) => {
            let problem = format!("could not write the change's diff for gremlins: {e}");
            return Turn::Finished(vec![not_run(&problem, LANGUAGE)]);
        }
    };
    if let Err(e) = mark_repository(&dir) {
        let problem = format!("could not mark {place} in the copy as a git repository for gremlins: {e}");
        return Turn::Finished(vec![not_run(&problem, LANGUAGE)]);
    }
    let gremlins = Gremlins { dir, base: run.base, varying_pins, path };
    let Some(left) = budget.before_soft_stop(STOP_GRACE) else { return too_late(&place, budget, tally) };
    let done = match gremlins.unleash(&TRYING, left) {
        Ok(done) => done,
        Err(e) => return Turn::Finished(vec![not_run(&format!("could not start gremlins: {e}"), LANGUAGE)]),
    };
    let (mut found, counts) = run_findings(&done, run.tree, module, functions, budget.seconds());
    if let Some(counts) = counts {
        tally.add("go", counts);
    }
    if done.stopped {
        return Turn::Stopped(found);
    }
    if failure(&done, run.tree, module).is_some() {
        return Turn::Finished(found);
    }
    let printed = printed_mutants(&done.stdout, module);
    let unmutated: Vec<&Edited> = functions.iter().copied().filter(|f| mutants_of(f, &printed).is_empty()).collect();
    if unmutated.is_empty() {
        return Turn::Finished(found);
    }
    match mentions {
        Some((configuration, Ok(true))) => excluding.push(Excluding { gremlins, module, configuration, unmutated }),
        None | Some((_, Ok(false))) => {}
        Some((_, Err(e))) => {
            let message = format!(
                "could not read gremlins' configuration in {place}: {e}; so which changed functions its \
                 `exclude-files` hides is not known."
            );
            found.push(finding(None, None, "not-run", message));
        }
    }
    Turn::Finished(found)
}

/// What a run of gremlins is for, as the flags that say it: trying the mutants, whatever a module's `dry-run` says; or
/// listing those it would try had the module set no `exclude-files`, without trying them.
const TRYING: [&str; 1] = ["--dry-run=false"];
const LISTING_WITH_EXCLUDED: [&str; 2] = ["--dry-run=true", "--exclude-files="];

/// gremlins on one module, as each of its runs there is started.
struct Gremlins<'a> {
    /// The module's directory in the copy.
    dir: PathBuf,
    /// The change's base, as gremlins' `--diff` names it.
    base: &'a str,
    /// Those of [`VARYING_PINS`] it has a flag for.
    varying_pins: Vec<&'static str>,
    /// The PATH that finds the git which gives it the edited functions as the diff ([`git_for_gremlins`]).
    path: OsString,
}

impl Gremlins<'_> {
    /// Runs gremlins for `purpose`, [`TRYING`] or [`LISTING_WITH_EXCLUDED`], and stops it with SIGINT after `left`.
    /// Errs when it cannot be started.
    fn unleash(&self, purpose: &[&str], left: Duration) -> std::io::Result<Finished> {
        // gremlins also takes these from a .gremlins.yaml in the module, which could silence the lines the gate reads,
        // or from 0.9 send them to stderr with `output: -`, set a run-wide threshold, narrow the timeout's
        // coefficient, or try no mutant at all (`dry-run`): the command line pins them, no JSON report and every status
        // printed, 0.6 to 0.8 printing every one for a letter they do not know (`e` up to 0.7, `f` up to 0.8), and
        // VARYING_PINS those not every gremlins has a flag for. No flag reaches 0.9's `unleash.threshold.packages` and
        // `unleash.threshold.min-mutants`: a package below its threshold only changes the exit status (FINISHED), and a
        // key gremlins refuses the run for is named in its error, which the finding quotes. `exclude-files` stays the
        // module's to set, so the run that tries the mutants does not pin it: what it hides is a finding
        // (hidden_functions). --coverpkg and --integration measure coverage and try each mutant with the whole module's
        // tests, not those of the mutant's package alone, so that a mutant only another package's tests catch counts as
        // caught. Under --integration gremlins ignores `test-selection`, which 0.10 has on by default.
        let timeout = TIMEOUT_COEFFICIENT.to_string();
        let mut argv = vec![
            "gremlins",
            "unleash",
            "--silent=false",
            "--output-statuses",
            "lctkvsref",
            "--output=",
            "--threshold-efficacy",
            "0",
            "--timeout-coefficient",
            &timeout,
            "--diff",
            self.base,
            "--coverpkg",
            "./...",
            "--integration",
        ];
        argv.extend(purpose);
        argv.extend(&self.varying_pins);
        let argv: Vec<&OsStr> = argv.into_iter().map(OsStr::new).collect();
        // gremlins colours its output only on a terminal, which a process the gate starts has none of; NO_COLOR makes
        // sure.
        // gremlins times each mutant's tests by how long its first run of the module's tests took, which the go tool's
        // test cache can make a few milliseconds: then every mutant times out and counts as caught. -count=1 runs them.
        let mut goflags = std::env::var_os("GOFLAGS").unwrap_or_default();
        goflags.push(" -count=1");
        let env = [("PATH", self.path.as_os_str()), ("NO_COLOR", OsStr::new("1")), ("GOFLAGS", goflags.as_os_str())];
        run_with(&argv, &self.dir, left, &Extras { env: &env, soft_stop: Some(STOP_GRACE), ..Extras::default() })
    }
}

/// A module whose `exclude-files` may hide some of its edited functions.
struct Excluding<'a> {
    /// gremlins on it, which has tried its mutants.
    gremlins: Gremlins<'a>,
    /// Its directory from the tree's top.
    module: &'a Path,
    /// The one of [`CONFIGURATION_NAMES`] it is configured by, which mentions the key.
    configuration: &'static str,
    /// Its edited functions gremlins printed no mutant of; never empty.
    unmutated: Vec<&'a Edited>,
}

impl Excluding<'_> {
    /// What the key hides, as findings name it.
    fn mutants_hidden(&self) -> String {
        format!("the mutants that `exclude-files` in the `{}` of {} hides", self.configuration, place_of(self.module))
    }

    /// The `not-run` finding that the budget ran out before this module's turn to have them listed.
    fn not_reached(&self) -> Finding {
        let message = format!(
            "the budget ran out before gremlins listed {}, so which changed functions the key hides is not known.",
            self.mutants_hidden()
        );
        finding(None, None, "not-run", message)
    }
}

/// A `not-mutated` finding, at its `func` line, for each of the unmutated functions of `excluding`, a module of `tree`,
/// that its `exclude-files` keeps from being mutated.
///
/// gremlins does not say what the key hides, so another run lists the mutants it would try without it: a function
/// with one there is hidden by the key, while one without has nothing to mutate, or skips it by a `//nomutant:`
/// directive. That run costs the module's tests once more, for their coverage.
///
/// [`Turn::Stopped`] when `budget` ran out before that run ended, with a `budget-reached` finding beside those of the
/// functions it had listed; a `not-run` finding alone when it could not be made or failed.
fn hidden_functions(excluding: &Excluding, tree: &Path, budget: &Budget) -> Turn {
    let Excluding { gremlins, module, configuration, unmutated } = excluding;
    let unknown = |problem: String| {
        let message = format!(
            "{problem}; that was a dry run without the `exclude-files` of its `{configuration}`, so which changed \
             functions the key hides is not known."
        );
        Turn::Finished(vec![finding(None, None, "not-run", message)])
    };
    let listed = match budget.before_soft_stop(STOP_GRACE).map(|left| gremlins.unleash(&LISTING_WITH_EXCLUDED, left)) {
        Some(Ok(done)) => Some(done),
        Some(Err(e)) => return unknown(format!("could not start gremlins in {}: {e}", place_of(module))),
        None => None,
    };
    if let Some(problem) = listed.as_ref().and_then(|done| failure(done, tree, module)) {
        return unknown(problem);
    }
    let mutants = listed.as_ref().map(|done| printed_mutants(&done.stdout, module)).unwrap_or_default();
    let hidden = unmutated.iter().filter(|f| mutants_of(f, &mutants).iter().any(|m| m.status != SKIPPED));
    let mut out: Vec<Finding> = hidden
        .map(|f| {
            let message = format!(
                "`{}` was not mutation-tested: `exclude-files` in its module's `{configuration}` matches its file.",
                f.name
            );
            finding(Some(&f.path), Some(f.line), "not-mutated", message)
        })
        .collect();
    if listed.is_some_and(|done| !done.stopped) {
        return Turn::Finished(out);
    }
    let message = format!(
        "budget reached before gremlins had listed {}: the {} seconds of `--mutation-budget` ran out, so the key may \
         hide more changed functions.",
        excluding.mutants_hidden(),
        budget.seconds()
    );
    out.push(finding(None, None, BUDGET_REACHED, message));
    Turn::Stopped(out)
}

/// The names of the file gremlins takes a module's configuration from, in the order it looks for them, the first that is
/// there being the one it reads (viper 1.21.0's `SupportedExts` and `searchInPath`, as gremlins 0.8.0 to 0.10.0 set it
/// up).
const CONFIGURATION_NAMES: [&str; 13] = [
    ".gremlins.json",
    ".gremlins.toml",
    ".gremlins.yaml",
    ".gremlins.yml",
    ".gremlins.properties",
    ".gremlins.props",
    ".gremlins.prop",
    ".gremlins.hcl",
    ".gremlins.tfvars",
    ".gremlins.dotenv",
    ".gremlins.env",
    ".gremlins.ini",
    ".gremlins",
];

/// The one of [`CONFIGURATION_NAMES`] that gremlins reads in `module`, a directory from the top of `tree`; None when it
/// has none. Errs when a file that gremlins would read before any it has cannot be stat'ed.
fn configuration(tree: &Path, module: &Path) -> Result<Option<&'static str>, Unstatable> {
    for name in CONFIGURATION_NAMES {
        if file_at(tree, &module.join(name))? {
            return Ok(Some(name));
        }
    }
    Ok(None)
}

/// Whether the gremlins configuration at `path` mentions `exclude-files`. Any mention counts, in either case as
/// gremlins reads its keys, a comment's too: it costs a run that finds nothing hidden. A key spelled with escapes is
/// missed. Errs when the file cannot be read.
fn mentions_exclude_files(path: &Path) -> std::io::Result<bool> {
    static KEY: LazyLock<Regex> = LazyLock::new(|| Regex::new("(?i-u)exclude-files").expect("a valid regex"));
    Ok(KEY.is_match(&std::fs::read(path)?))
}

/// Writes into `scratch`, a directory it makes, `diff` and, beside it, an executable `git` that prints it when asked
/// for a diff, a command with `diff` and `--merge-base` among its arguments as gremlins 0.6.0 to 0.10.0 give them
/// (internal/diff/parse.go, git.go from 0.9); prints nothing when asked for the files git does not track, a command
/// with `ls-files` and `--others` as 0.8.0 to 0.10.0 give it, since the diff already holds every edited function,
/// tracked or not; and runs the git of the gate's PATH for anything else. Gives back the PATH that finds that `git`
/// first. Errs when a file cannot be written.
fn git_for_gremlins(scratch: &Path, diff: &[u8]) -> std::io::Result<OsString> {
    let bin = scratch.join("bin");
    std::fs::create_dir_all(&bin)?;
    let diff_file = scratch.join("change.diff");
    std::fs::write(&diff_file, diff)?;
    let path = std::env::var_os("PATH").unwrap_or_default();
    let mut script = b"#!/bin/sh\ncase \" $* \" in *\" diff \"*\"--merge-base \"*) exec cat ".to_vec();
    script.extend(shell_quote_bytes(diff_file.as_os_str().as_bytes()));
    script.extend(b";;\n*\" ls-files \"*\"--others \"*) exit 0;;\nesac\nPATH=");
    script.extend(shell_quote_bytes(path.as_bytes()));
    script.extend(b" exec git \"$@\"\n");
    let git = bin.join("git");
    std::fs::write(&git, script)?;
    std::fs::set_permissions(&git, std::fs::Permissions::from_mode(0o755))?;
    let mut found = bin.into_os_string();
    if !path.is_empty() {
        found.push(":");
        found.push(&path);
    }
    Ok(found)
}

/// Makes `dir`, a Go module's directory in the copy, the top of a git repository as gremlins 0.9 looks for one before
/// it asks git for the diff (internal/diff/vcs.go): an empty `.git` file where `dir` has no `.git` that leads anywhere,
/// and no `.jj` directory, for which gremlins would ask jj instead, past the git [`git_for_gremlins`] writes. gremlins
/// is the last tool to run in the copy, so nothing else reads either. Errs when either cannot be removed or written.
fn mark_repository(dir: &Path) -> std::io::Result<()> {
    remove_entry(&dir.join(".jj"))?;
    let git = dir.join(".git");
    if git.metadata().is_err() {
        remove_entry(&git)?;
        std::fs::write(&git, b"")?;
    }
    Ok(())
}

/// How `done`, a run of gremlins in the module at `module`, a directory from `tree`, failed, as a clause; None when it
/// finished or the deadline stopped it.
///
/// It failed when it exited with none of [`FINISHED`], as it does when a test fails before any mutant, since gremlins
/// first runs the module's tests for their coverage, or when it refuses a key of the module's .gremlins.yaml. The
/// clause quotes gremlins' `ERROR:` line, with the module's files named from its directory: the copy's path says
/// nothing to a reader, and is long enough to push the key out of the quote. Without such a line, as when gremlins is
/// killed, it quotes what gremlins last said ([`Finished::said`]), but none of its `WARNING:` lines, such as that the
/// module's configuration sets a key by a deprecated name, which are not why it failed.
fn failure(done: &Finished, tree: &Path, module: &Path) -> Option<String> {
    if done.stopped || FINISHED.contains(&done.status) {
        return None;
    }
    let dir = text::lossless(tree.join(module).join("").as_os_str().as_bytes());
    let stderr = text::lossless(&done.stderr).replace(&dir, "");
    let error = stderr.split('\n').find_map(|line| line.strip_prefix("ERROR: ")).map(text::shortened);
    let said = error.unwrap_or_else(|| {
        let lines = done.stderr.split_inclusive(|b| *b == b'\n');
        let stderr = lines.filter(|line| !line.starts_with(b"WARNING: ")).flatten().copied().collect();
        Finished { status: done.status, stdout: done.stdout.clone(), stderr, stopped: done.stopped }.said()
    });
    Some(format!("gremlins failed in {}, exiting with status {}: {said}", place_of(module), done.status))
}

/// The findings of a finished run of gremlins, `done`, in the module at `module`, a directory from `tree`, on
/// `functions`, under a budget of `budget` seconds: those of the mutants it printed ([`printed_mutants`],
/// [`function_findings`]), and a `budget-reached` one when the deadline stopped it. A `not-run` finding alone when it
/// failed ([`failure`]).
///
/// gremlins writes its JSON report only when it finishes, so the gate reads the line it prints for each mutant, which a
/// stopped run has printed for those it tried.
///
/// With the findings, what the run made of its mutants ([`counted`]), None when it failed, or finished without
/// printing a mutant. How many a stopped run left untried is never known: gremlins prints a mutant once it has tried
/// it.
fn run_findings(
    done: &Finished,
    tree: &Path,
    module: &Path,
    functions: &[&Edited],
    budget: u64,
) -> (Vec<Finding>, Option<MutantCounts>) {
    if let Some(problem) = failure(done, tree, module) {
        return (vec![not_run(&problem, LANGUAGE)], None);
    }
    let place = place_of(module);
    let mutants = printed_mutants(&done.stdout, module);
    let mut out = function_findings(functions, &mutants);
    // A run that printed no mutant and was not stopped found nothing to mutate, as cargo-mutants writing no outcomes
    // does, and has no counts.
    let counts = (done.stopped || !mutants.is_empty())
        .then(|| MutantCounts { budget_reached: done.stopped, ..counted(&mutants) });
    if done.stopped {
        let tried = mutants.iter().filter(|m| TRIED.contains(&m.status.as_str())).count();
        let when = match mutants.is_empty() {
            true => format!("before gremlins had tried a mutant of {place}"),
            false => format!("after {tried} of the mutants gremlins made of {place}"),
        };
        let message = format!(
            "budget reached {when}: it was stopped at {budget} seconds (`--mutation-budget`), so the mutants it did \
             not try may survive too."
        );
        out.push(finding(None, None, BUDGET_REACHED, message));
    }
    (out, counts)
}

/// What gremlins made of `mutants`, those it printed: killed and survived as [`TRIED`] and [`SURVIVED`] count them,
/// and untested those [`NOT_COVERED`]; how many it left untried is not known.
fn counted(mutants: &[Mutant]) -> MutantCounts {
    let survived = mutants.iter().filter(|m| SURVIVED.contains(&m.status.as_str())).count();
    let tried = mutants.iter().filter(|m| TRIED.contains(&m.status.as_str())).count();
    let untested = mutants.iter().filter(|m| m.status == NOT_COVERED).count();
    MutantCounts { killed: tried - survived, survived, untested, ..MutantCounts::default() }
}

/// A mutant gremlins printed.
#[derive(Debug, PartialEq, Eq)]
struct Mutant {
    /// Its status and kind, as gremlins words them: `LIVED` and `CONDITIONALS_NEGATION`.
    status: String,
    kind: String,
    /// Its file, from the tree's top, and where in it the token it changes starts.
    path: OsString,
    line: u32,
    column: u32,
}

/// The mutants in `stdout`, what gremlins printed in the module at `module`, a directory from the tree's top, in the
/// order it printed them: a line each, `<status> <kind> at <file>:<line>:<column>`, the status padded on the left and
/// the file from the module's directory, which gremlins from 0.8.0 follows with the mutant's id in brackets. A status
/// is up to three words, as 0.9's `RUN TIMED OUT`. Any other line, as its summary or the tests 0.9 names below a LIVED
/// one, is none.
fn printed_mutants(stdout: &[u8], module: &Path) -> Vec<Mutant> {
    static MUTANT: LazyLock<Regex> = LazyLock::new(|| {
        let place = r"(?P<file>.+):(?P<line>[0-9]+):(?P<column>[0-9]+)";
        let id = r"(?: \[[^\]]*\])?";
        Regex::new(&format!(r"(?-u)^ *(?P<status>[A-Z]+(?: [A-Z]+){{0,2}}) (?P<kind>[A-Z_]+) at {place}{id}\r?$"))
            .expect("a valid regex")
    });
    let mut out = vec![];
    for line in stdout.split(|&b| b == b'\n') {
        let Some(m) = MUTANT.captures(line) else { continue };
        let number = |name: &str| std::str::from_utf8(&m[name]).ok()?.parse::<u32>().ok();
        let (Some(at), Some(column)) = (number("line"), number("column")) else { continue };
        out.push(Mutant {
            status: text::lossless(&m["status"]),
            kind: text::lossless(&m["kind"]),
            path: module.join(OsStr::from_bytes(&m["file"])).into_os_string(),
            line: at,
            column,
        });
    }
    out
}

/// Those of `mutants` on the lines of `f`, in their order.
fn mutants_of<'a>(f: &Edited, mutants: &'a [Mutant]) -> Vec<&'a Mutant> {
    mutants.iter().filter(|m| m.path == f.path && f.line <= m.line && m.line <= f.last).collect()
}

/// For each of `functions`, in their order, a `survived` finding when `mutants` hold mutants of it, on its lines,
/// that survived its tests, with how many of those tried and the first [`SURVIVOR_EXAMPLES`] of them ([`examples`]);
/// an `untested` one when they hold mutants of it on lines no test runs, with how many; and a `not-run` one when they
/// hold mutants of it that gremlins could not run its tests on ([`ERRORED`]), with how many and the first
/// [`SURVIVOR_EXAMPLES`] of them, as for `survived`. All three sit at its `func` line.
fn function_findings(functions: &[&Edited], mutants: &[Mutant]) -> Vec<Finding> {
    let mut out = vec![];
    for f in functions {
        let mine = mutants_of(f, mutants);
        let with = |statuses: &[&str]| -> Vec<&Mutant> {
            mine.iter().copied().filter(|m| statuses.contains(&m.status.as_str())).collect()
        };
        let tried = mine.iter().filter(|m| TRIED.contains(&m.status.as_str())).count();
        let survived = with(&SURVIVED);
        if !survived.is_empty() {
            let (n, name, shown) = (survived.len(), &f.name, examples(&survived));
            let message = format!("{n} of {tried} mutants of `{name}` survived its tests: {shown}.");
            out.push(finding(Some(&f.path), Some(f.line), "survived", message));
        }
        let untested = with(&[NOT_COVERED]).len();
        if untested > 0 {
            let message = format!(
                "{untested} mutants of `{}` are on lines no test runs, so none of them can make one fail.",
                f.name
            );
            out.push(finding(Some(&f.path), Some(f.line), "untested", message));
        }
        let errored = with(&[ERRORED]);
        if !errored.is_empty() {
            let (n, name, shown) = (errored.len(), &f.name, examples(&errored));
            let message = format!(
                "gremlins could not run the tests of {n} mutants of `{name}`, or they ended without a verdict, so its \
                 tests judged none of them: {shown}."
            );
            out.push(finding(Some(&f.path), Some(f.line), "not-run", message));
        }
    }
    out
}

/// The first [`SURVIVOR_EXAMPLES`] of `mutants`, each by its line, column and kind, as `line 13, column 11:
/// CONDITIONALS_NEGATION`, between semicolons.
fn examples(mutants: &[&Mutant]) -> String {
    let shown: Vec<String> = (mutants.iter().take(SURVIVOR_EXAMPLES))
        .map(|m| format!("line {}, column {}: {}", m.line, m.column, m.kind))
        .collect();
    shown.join("; ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn edited(path: &str, name: &str, line: u32, last: u32) -> Edited {
        Edited { path: path.into(), name: name.into(), line, last }
    }

    #[test]
    fn the_diff_gremlins_reads_adds_each_function_s_lines_named_from_the_module() {
        let (big, add, other) =
            (edited("m/calc.go", "Big", 11, 14), edited("m/calc.go", "Add", 6, 8), edited("m/sub/s.go", "S", 3, 3));
        let diff = String::from_utf8(diff_of(Path::new("m"), &[&big, &other, &add])).unwrap();
        assert_eq!(
            diff,
            "diff --git a/calc.go b/calc.go\n--- a/calc.go\n+++ b/calc.go\n@@ -0,0 +6,3 @@\n+\n+\n+\n\
             @@ -0,0 +11,4 @@\n+\n+\n+\n+\n\
             diff --git a/sub/s.go b/sub/s.go\n--- a/sub/s.go\n+++ b/sub/s.go\n@@ -0,0 +3,1 @@\n+\n"
        );
        let at_top = String::from_utf8(diff_of(Path::new(""), &[&edited("calc.go", "Add", 6, 6)])).unwrap();
        assert!(at_top.starts_with("diff --git a/calc.go b/calc.go\n"), "{at_top}");
    }

    #[test]
    fn the_mutants_are_read_from_what_gremlins_prints() {
        let printed = b"Starting...\nGathering coverage... done in 1s\n     SKIPPED ARITHMETIC_BASE at calc.go:7:11\n\
                        \x20      LIVED CONDITIONALS_BOUNDARY at sub/a b.go:13:11\n\
                        \x20NOT COVERED INVERT_NEGATIVES at calc.go:20:2\n\
                        Killed: 0, Lived: 1, Not covered: 1\n";
        let mutant = |outcome: &str, kind: &str, path: &str, line, column| Mutant {
            status: outcome.into(),
            kind: kind.into(),
            path: path.into(),
            line,
            column,
        };
        assert_eq!(
            printed_mutants(printed, Path::new("m")),
            [
                mutant("SKIPPED", "ARITHMETIC_BASE", "m/calc.go", 7, 11),
                mutant("LIVED", "CONDITIONALS_BOUNDARY", "m/sub/a b.go", 13, 11),
                mutant("NOT COVERED", "INVERT_NEGATIVES", "m/calc.go", 20, 2),
            ]
        );
        let at_top = printed_mutants(b"       LIVED X at calc.go:1:2\n", Path::new(""));
        assert_eq!(at_top[0].path, OsString::from("calc.go"));
        // gremlins from 0.8.0 follows each with the mutant's id.
        let with_ids = b" NOT COVERED INVERT_NEGATIVES at calc.go:20:2 [calc.go:Untested:INVERT_NEGATIVES#1]\n\
                         \x20    ERRORED ARITHMETIC_BASE at sub/a b.go:5:11 [sub/a b.go:Add:ARITHMETIC_BASE#1]\n";
        assert_eq!(
            printed_mutants(with_ids, Path::new("m")),
            [
                mutant("NOT COVERED", "INVERT_NEGATIVES", "m/calc.go", 20, 2),
                mutant("ERRORED", "ARITHMETIC_BASE", "m/sub/a b.go", 5, 11),
            ]
        );
    }

    #[test]
    fn each_function_is_judged_by_its_own_mutants() {
        let printed = b"   LIVED CONDITIONALS_BOUNDARY at calc.go:13:11\n  KILLED ARITHMETIC_BASE at calc.go:13:15\n\
                        TIMED OUT INCREMENT_DECREMENT at calc.go:12:3\n\
                        \x20  LIVED CONDITIONALS_NEGATION at calc.go:13:11\n\
                        NOT VIABLE INVERT_NEGATIVES at calc.go:12:9\n NOT COVERED ARITHMETIC_BASE at calc.go:14:9\n\
                        \x20  KILLED ARITHMETIC_BASE at calc.go:7:11\n   LIVED ARITHMETIC_BASE at other.go:12:1\n";
        let mutants = printed_mutants(printed, Path::new(""));
        let (add, big) = (edited("calc.go", "Add", 6, 8), edited("calc.go", "Big", 11, 15));
        let found = function_findings(&[&add, &big], &mutants);
        assert_eq!(
            found,
            [
                finding(
                    Some(OsStr::new("calc.go")),
                    Some(11),
                    "survived",
                    "2 of 4 mutants of `Big` survived its tests: line 13, column 11: CONDITIONALS_BOUNDARY; line 13, \
                     column 11: CONDITIONALS_NEGATION."
                        .into()
                ),
                finding(
                    Some(OsStr::new("calc.go")),
                    Some(11),
                    "untested",
                    "1 mutants of `Big` are on lines no test runs, so none of them can make one fail.".into()
                ),
            ]
        );
    }

    #[test]
    fn a_function_with_errored_mutants_is_not_run_with_how_many_and_the_first_of_them() {
        let printed = b"  ERRORED ARITHMETIC_BASE at calc.go:12:3 [calc.go:Big:ARITHMETIC_BASE#1]\n\
                        \x20   LIVED CONDITIONALS_BOUNDARY at calc.go:13:11\n\
                        \x20  KILLED ARITHMETIC_BASE at calc.go:13:15\n\
                        \x20 ERRORED CONDITIONALS_NEGATION at calc.go:13:11\n\
                        \x20 ERRORED INVERT_NEGATIVES at calc.go:14:9\n\
                        \x20 ERRORED INCREMENT_DECREMENT at calc.go:15:2\n\
                        \x20 ERRORED ARITHMETIC_BASE at calc.go:7:11\n";
        let mutants = printed_mutants(printed, Path::new(""));
        let (add, big) = (edited("calc.go", "Add", 6, 8), edited("calc.go", "Big", 11, 15));
        let at =
            |line, rule: &str, message: &str| finding(Some(OsStr::new("calc.go")), Some(line), rule, message.into());
        assert_eq!(
            function_findings(&[&add, &big], &mutants),
            [
                at(
                    6,
                    "not-run",
                    "gremlins could not run the tests of 1 mutants of `Add`, or they ended without a verdict, so its \
                     tests judged none of them: line 7, column 11: ARITHMETIC_BASE."
                ),
                at(
                    11,
                    "survived",
                    "1 of 2 mutants of `Big` survived its tests: line 13, column 11: CONDITIONALS_BOUNDARY."
                ),
                at(
                    11,
                    "not-run",
                    "gremlins could not run the tests of 4 mutants of `Big`, or they ended without a verdict, so its \
                     tests judged none of them: line 12, column 3: ARITHMETIC_BASE; line 13, column 11: \
                     CONDITIONALS_NEGATION; line 14, column 9: INVERT_NEGATIVES."
                ),
            ]
        );
    }

    #[test]
    fn errored_mutants_outside_every_changed_function_and_killed_ones_give_no_not_run() {
        let printed = b" ERRORED ARITHMETIC_BASE at calc.go:20:3\n ERRORED ARITHMETIC_BASE at other.go:7:11\n\
                        \x20 KILLED CONDITIONALS_BOUNDARY at calc.go:7:11\n KILLED ARITHMETIC_BASE at calc.go:8:2\n";
        let mutants = printed_mutants(printed, Path::new(""));
        assert_eq!(mutants.len(), 4);
        assert_eq!(function_findings(&[&edited("calc.go", "Add", 6, 8)], &mutants), []);
    }

    /// What gremlins 0.9.2 prints for a mutant of each status it has, padded as it pads them, with the line naming the
    /// tests below a LIVED one and the reason below a NOT COVERED one, in Big at lines 11 to 15 of calc.go.
    const PRINTED_0_9_2: &[u8] = b"Gathering coverage... done in 7.3s\n\
        \x20        LIVED CONDITIONALS_BOUNDARY at calc.go:13:11 [calc.go:Big:CONDITIONALS_BOUNDARY#1]\n\
        \x20                not caught by: TestBig\n\
        \x20       KILLED ARITHMETIC_BASE at calc.go:13:15 [calc.go:Big:ARITHMETIC_BASE#1]\n\
        \x20    TIMED OUT INCREMENT_DECREMENT at calc.go:12:3 [calc.go:Big:INCREMENT_DECREMENT#1]\n\
        \x20RUN TIMED OUT INVERT_LOOPCTRL at calc.go:12:9 [calc.go:Big:INVERT_LOOPCTRL#1]\n\
        \x20        FLAKY CONDITIONALS_NEGATION at calc.go:13:11 [calc.go:Big:CONDITIONALS_NEGATION#1]\n\
        \x20  NOT COVERED INVERT_NEGATIVES at calc.go:14:9 [calc.go:Big:INVERT_NEGATIVES#1]\n\
        \x20                no test covers line 14\n\
        \x20   NOT VIABLE INVERT_LOGICAL at calc.go:12:5 [calc.go:Big:INVERT_LOGICAL#1]\n\
        \x20      SKIPPED ARITHMETIC_BASE at calc.go:7:11 [calc.go:Add:ARITHMETIC_BASE#1]\n\
        \x20      ERRORED REMOVE_SELF_ASSIGNMENTS at calc.go:15:2 [calc.go:Big:REMOVE_SELF_ASSIGNMENTS#1]\n\
        \n\
        Killed: 1, Lived: 1, Not covered: 1\n\
        Timed out: 1, Run timed out: 1, Not viable: 1, Skipped: 1, Errored: 1, Flaky: 1\n";

    #[test]
    fn every_status_gremlins_0_9_2_prints_is_read_and_nothing_else() {
        let statuses: Vec<String> =
            printed_mutants(PRINTED_0_9_2, Path::new("")).into_iter().map(|m| m.status).collect();
        assert_eq!(
            statuses,
            [
                "LIVED",
                "KILLED",
                "TIMED OUT",
                "RUN TIMED OUT",
                "FLAKY",
                "NOT COVERED",
                "NOT VIABLE",
                "SKIPPED",
                "ERRORED"
            ]
        );
    }

    #[test]
    fn a_run_timed_out_mutant_is_caught_and_a_flaky_one_survives() {
        let mutants = printed_mutants(PRINTED_0_9_2, Path::new(""));
        let big = edited("calc.go", "Big", 11, 15);
        let at = |rule: &str, message: &str| finding(Some(OsStr::new("calc.go")), Some(11), rule, message.into());
        assert_eq!(
            function_findings(&[&big], &mutants),
            [
                at(
                    "survived",
                    "2 of 5 mutants of `Big` survived its tests: line 13, column 11: CONDITIONALS_BOUNDARY; line 13, \
                     column 11: CONDITIONALS_NEGATION."
                ),
                at("untested", "1 mutants of `Big` are on lines no test runs, so none of them can make one fail."),
                at(
                    "not-run",
                    "gremlins could not run the tests of 1 mutants of `Big`, or they ended without a verdict, so its \
                     tests judged none of them: line 15, column 2: REMOVE_SELF_ASSIGNMENTS."
                ),
            ]
        );
        assert_eq!(counted(&mutants), MutantCounts { killed: 3, survived: 2, untested: 1, ..MutantCounts::default() });
    }

    #[test]
    fn the_module_s_directory_is_marked_a_git_repository_without_jj() {
        let dir = crate::scratch_directory::ScratchDirectory::new(&std::env::temp_dir()).unwrap();
        let module = dir.path();
        std::fs::create_dir_all(module.join(".jj/repo")).unwrap();
        mark_repository(module).unwrap();
        assert!(!module.join(".jj").exists());
        assert_eq!(std::fs::read(module.join(".git")).unwrap(), b"");
        // A .git already there, as a submodule's, stays; one that leads nowhere is replaced.
        std::fs::write(module.join(".git"), b"gitdir: ../.git/modules/m\n").unwrap();
        mark_repository(module).unwrap();
        assert_eq!(std::fs::read(module.join(".git")).unwrap(), b"gitdir: ../.git/modules/m\n");
        std::fs::remove_file(module.join(".git")).unwrap();
        std::os::unix::fs::symlink("nowhere", module.join(".git")).unwrap();
        mark_repository(module).unwrap();
        assert_eq!(std::fs::read(module.join(".git")).unwrap(), b"");
    }

    /// A run that exited with `exit_code`, stopped by the deadline or not, having printed `stdout` and `stderr`.
    fn done(exit_code: i32, stopped: bool, stdout: &[u8], stderr: &[u8]) -> Finished {
        Finished { status: exit_code, stdout: stdout.to_vec(), stderr: stderr.to_vec(), stopped }
    }

    #[test]
    fn a_run_that_fails_is_not_run_and_one_stopped_counts_what_it_tried() {
        let big = edited("m/calc.go", "Big", 11, 15);
        let found = |done: &Finished| run_findings(done, Path::new("/copy"), Path::new("m"), &[&big], 30).0;
        let failed = done(
            1,
            false,
            b"--- FAIL: TestNo\n",
            b"go: no module dependencies to download\n\
                                                          ERROR: failed to gather coverage: exit status 1\n",
        );
        assert_eq!(
            found(&failed),
            [not_run(
                "gremlins failed in the module at `m`, exiting with status 1: failed to gather coverage: exit status 1",
                "Go"
            )]
        );
        let unsaid = done(2, false, b"", b"panic: oh\n");
        let problem = "gremlins failed in the module at `m`, exiting with status 2: panic: oh";
        assert_eq!(found(&unsaid), [not_run(problem, "Go")]);
        let printed = b"   LIVED CONDITIONALS_BOUNDARY at calc.go:13:11\nNOT COVERED X at calc.go:14:1\n";
        let stopped = done(0, true, printed, b"");
        let rules: Vec<String> = found(&stopped).into_iter().map(|f| f.rule).collect();
        assert_eq!(rules, ["survived", "untested", "budget-reached"]);
        assert_eq!(
            found(&stopped)[2].message,
            "budget reached after 1 of the mutants gremlins made of the module at \
            `m`: it was stopped at 30 seconds (`--mutation-budget`), so the mutants it did not try may survive too."
        );
        let early = found(&done(0, true, b"Starting...\n", b""));
        assert_eq!(
            early[0].message,
            "budget reached before gremlins had tried a mutant of the module at `m`: it was \
            stopped at 30 seconds (`--mutation-budget`), so the mutants it did not try may survive too."
        );
        assert_eq!(found(&done(0, false, b"Starting...\n", b"")), []);
    }

    #[test]
    fn a_run_whose_mutants_reached_no_verdict_is_judged_as_one_that_exits_0() {
        let big = edited("m/calc.go", "Big", 11, 15);
        let judged = |exit_code, printed: &[u8]| {
            run_findings(&done(exit_code, false, printed, b""), Path::new("/copy"), Path::new("m"), &[&big], 30)
        };
        let printed = b"    TIMED OUT X at calc.go:12:3\nRUN TIMED OUT X at calc.go:12:9\n\
                        \x20  NOT VIABLE X at calc.go:12:5\n      ERRORED X at calc.go:13:2\n\
                        \x20       FLAKY X at calc.go:13:11\n";
        let (found, counts) = judged(19, printed);
        let rules: Vec<&str> = found.iter().map(|f| f.rule.as_str()).collect();
        assert_eq!(rules, ["survived", "not-run"], "{found:?}");
        assert_eq!(counts, Some(MutantCounts { killed: 2, survived: 1, ..MutantCounts::default() }));
        assert_eq!((found, counts), judged(0, printed));
        // gremlins 0.8's and 0.9's other statuses of its own still say the run failed.
        assert!(judged(20, printed).0[0].message.starts_with("gremlins failed in the module at `m`, exiting with"));
    }

    #[test]
    fn a_run_counts_the_mutants_it_printed_and_never_knows_those_it_left_untried() {
        let big = edited("m/calc.go", "Big", 11, 15);
        let counts = |done: &Finished| run_findings(done, Path::new("/copy"), Path::new("m"), &[&big], 30).1;
        let lines = b"   LIVED CONDITIONALS_BOUNDARY at calc.go:13:11\n  KILLED X at calc.go:12:1\n\
                        TIMED OUT X at calc.go:12:3\nNOT COVERED X at calc.go:14:1\nNOT VIABLE X at calc.go:14:2\n";
        let printed = MutantCounts { killed: 2, survived: 1, untested: 1, ..MutantCounts::default() };
        assert_eq!(counts(&done(0, false, lines, b"")), Some(printed));
        assert_eq!(counts(&done(0, true, lines, b"")), Some(MutantCounts { budget_reached: true, ..printed }));
        assert_eq!(counts(&done(1, false, b"", b"ERROR: no\n")), None);
        assert_eq!(counts(&done(0, false, b"Starting...\n", b"")), None);
        assert_eq!(counts(&done(0, true, b"Starting...\n", b"")), Some(MutantCounts::cut_short()));
    }
}
