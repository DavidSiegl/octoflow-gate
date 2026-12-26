//! What a change's edit to the configuration that decides how the project is judged loosens, key by key, which the
//! quality file lists under the file's build configuration item for the reviewer (docs/quality-gate.md, "Build
//! configuration"). A loosening is listed, never failed: it bites on the changes after this one. This module reads
//! gate.toml, and `pyproject` the top-level pyproject.toml.

mod pyproject;

use std::cmp::Ordering;
use std::ffi::OsString;
use std::fmt::Display;

use crate::change::Change;
use crate::glob::Globs;
use crate::junit::JunitPrefix;
use crate::lock_edits::{file_sides, FileSide};
use crate::settings::{Settings, LINTER_NAMES, RULES_FILE, SETTINGS_FILE};
use crate::Unjudged;

/// What a change's edit to one configuration file loosens.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Loosened {
    /// Each loosening, a sentence without its full stop that names the key and what changed, as "`complexity.exempt`
    /// adds `gen/**`"; none when the edit loosens nothing, as one that only tightens or edits other keys.
    Listed(Vec<String>),
    /// A side could not be compared, and nothing is listed: why, a sentence fragment that follows the file's name, as
    /// "does not parse at the base".
    Uncompared(String),
}

/// The files, from the tree's top, whose loosenings are compared, in path order: the top-level gate.toml and
/// pyproject.toml.
const COMPARED: [&str; 2] = [SETTINGS_FILE, RULES_FILE];

/// What `change` loosens in each file it touches among those whose loosenings are compared (the top-level gate.toml
/// and pyproject.toml), in path order, by the file's path from the tree's top. A side the file is missing from stands
/// for the defaults judged by then: the base of one the change adds, and the working tree of one it deletes. Errs when
/// git cannot show the base's side or the working tree's side cannot be read.
pub fn config_loosenings(change: &Change) -> Result<Vec<(OsString, Loosened)>, Unjudged> {
    let mut names = vec![];
    let mut pairs = vec![];
    for name in COMPARED {
        let on = |side: fn(&crate::diff::ChangedFile) -> &Option<OsString>| {
            change.files.iter().any(|f| side(f).as_deref() == Some(name.as_ref())).then(|| OsString::from(name))
        };
        let pair = (on(|f| &f.before), on(|f| &f.after));
        if pair != (None, None) {
            names.push(name);
            pairs.push(pair);
        }
    }
    let sides = file_sides(change, &pairs)?;
    Ok(names.into_iter().zip(sides).map(|(name, (base, head))| (name.into(), loosened(name, &base, &head))).collect())
}

/// What the edit from `base` to `head`, the two sides of `name`, one of [`COMPARED`], loosens, a side the file is
/// missing from standing for the defaults: the gate's for gate.toml, the tools' for pyproject.toml.
fn loosened(name: &str, base: &FileSide, head: &FileSide) -> Loosened {
    if name == RULES_FILE {
        compared(base, head, pyproject::parse, pyproject::loosened)
    } else {
        compared(base, head, |text| Settings::parse(text, SETTINGS_FILE).ok(), settings_loosened)
    }
}

/// What the edit from `base` to `head` loosens by `loosened`, each side read by `parse`, which gives None where the
/// text does not parse, and a side the file is missing from standing for `T`'s default.
fn compared<T: Default>(
    base: &FileSide,
    head: &FileSide,
    parse: impl Fn(&str) -> Option<T>,
    loosened: fn(&T, &T) -> Vec<String>,
) -> Loosened {
    let parsed = |side: &FileSide, at: &str| -> Result<Option<T>, String> {
        let Some(bytes) = side.as_ref().map_err(|why| why.clone())? else { return Ok(None) };
        let text = std::str::from_utf8(bytes).map_err(|_| format!("does not parse{at}"))?;
        parse(text).map(Some).ok_or_else(|| format!("does not parse{at}"))
    };
    let sides = parsed(base, " at the base").and_then(|base| Ok((base, parsed(head, " in the working tree")?)));
    match sides {
        Err(why) => Loosened::Uncompared(why),
        Ok((base, head)) => Loosened::Listed(loosened(&base.unwrap_or_default(), &head.unwrap_or_default())),
    }
}

/// Each way `head` judges more leniently than `base` by a key docs/quality-gate.md's "Build configuration" names
/// for gate.toml, as [`Loosened::Listed`] words it: files left alone, thresholds, rules, linters, test commands, then
/// checks turned off. Globs and names are compared as written: none is matched against another.
fn settings_loosened(base: &Settings, head: &Settings) -> Vec<String> {
    [files_loosened, thresholds_loosened, rules_loosened, linters_loosened, tests_loosened, checks_off]
        .into_iter()
        .flat_map(|loosened| loosened(base, head))
        .collect()
}

/// A list of files gate.toml holds, by its key.
type FilesAt = (&'static str, fn(&Settings) -> &Globs);

/// Globs added to a list of files some check leaves alone or takes for tests, globs dropped from the golden files,
/// which test integrity reads as expected values only where they match, and `generated` entries or generator globs
/// added, either of which lets generated-edit take more edits for regenerations.
fn files_loosened(base: &Settings, head: &Settings) -> Vec<String> {
    let lenient: [FilesAt; 8] = [
        ("test-files.python", |s| &s.python_tests),
        ("test-files.rust", |s| &s.rust_tests),
        ("test-files.support", |s| &s.test_support),
        ("test-files.golden", |s| &s.golden),
        ("complexity.exempt", |s| &s.complexity_exempt),
        ("dependency-cycles.exempt", |s| &s.cycles_exempt),
        ("duplicated-blocks.exempt", |s| &s.duplicates_exempt),
        ("doc-references.exempt", |s| &s.doc_references_exempt),
    ];
    let mut out = vec![];
    for (key, globs) in lenient {
        out.extend(missing(globs(head).globs(), globs(base).globs()).map(|g| format!("`{key}` adds `{g}`")));
    }
    out.extend(missing(base.golden.globs(), head.golden.globs()).map(|g| format!("`test-files.golden` drops `{g}`")));
    let generated = |s: &Settings| s.generators.iter().flat_map(|(g, _)| g.globs().to_vec()).collect::<Vec<_>>();
    out.extend(missing(&generated(head), &generated(base)).map(|g| format!("`generated` adds `{g}`")));
    for (glob, generators) in &head.generators {
        let Some((_, was)) = base.generators.iter().find(|(g, _)| g.globs() == glob.globs()) else { continue };
        let key = glob.globs().join(", ");
        out.extend(missing(generators.globs(), was.globs()).map(|g| format!("`generated.{key}` adds `{g}`")));
    }
    out
}

/// Numbers moved the lenient way: a threshold raised, a budget cut, or the changed-test budget raised.
fn thresholds_loosened(base: &Settings, head: &Settings) -> Vec<String> {
    [
        moved("complexity.growth", base.complexity_growth, head.complexity_growth, true),
        moved("duplicated-blocks.min-tokens", base.duplicates_min_tokens, head.duplicates_min_tokens, true),
        moved("budgets.mutation", base.mutation_budget, head.mutation_budget, false),
        moved("budgets.base-run", base.base_run_budget, head.base_run_budget, false),
        moved("budgets.test-reach", base.test_reach_budget, head.test_reach_budget, false),
        moved("budgets.changed-test", base.changed_test_budget, head.changed_test_budget, true),
        moved("budgets.test-list", base.test_list_budget, head.test_list_budget, false),
    ]
    .into_iter()
    .flatten()
    .collect()
}

/// The sentence that says the number at `key` went from `was` to `now`, when it went up and `looser_up` is true, or
/// down and it is false; else None.
fn moved<T: PartialOrd + Display>(key: &str, was: T, now: T, looser_up: bool) -> Option<String> {
    match (looser_up, now.partial_cmp(&was)?) {
        (true, Ordering::Greater) => Some(format!("`{key}` is raised from {was} to {now}")),
        (false, Ordering::Less) => Some(format!("`{key}` is lowered from {was} to {now}")),
        _ => None,
    }
}

/// `layers` rules removed or forbidding fewer globs, and `build-config` entries removed.
fn rules_loosened(base: &Settings, head: &Settings) -> Vec<String> {
    let mut out = vec![];
    for (glob, forbidden) in &base.layers {
        match head.layers.iter().find(|(g, _)| g == glob) {
            None => out.push(format!("`layers.{glob}` is removed")),
            Some((_, now)) => out.extend(missing(forbidden, now).map(|f| format!("`layers.{glob}` drops `{f}`"))),
        }
    }
    let kept = |path: &String| head.build_config.iter().any(|(p, _)| p == path);
    out.extend(
        base.build_config.iter().filter(|(path, _)| !kept(path)).map(|(p, _)| format!("`build-config.{p}` is removed")),
    );
    out
}

/// Each linter's globs dropped, its entry's removal included, or set to `[]`, which runs it on no file. A linter
/// that ran on no file at the base loosens nothing, nor does one given globs where it read its own.
fn linters_loosened(base: &Settings, head: &Settings) -> Vec<String> {
    let mut out = vec![];
    for name in LINTER_NAMES {
        match (base.linter_globs(name).map(Globs::globs), head.linter_globs(name).map(Globs::globs)) {
            (Some([]), _) | (None, Some([_, ..]) | None) => {}
            (_, Some([])) => out.push(format!("`linters.{name}` is `[]`, which runs {name} on no file")),
            (Some(was), now) => {
                out.extend(missing(was, now.unwrap_or_default()).map(|g| format!("`linters.{name}` drops `{g}`")))
            }
        }
    }
    out
}

/// `[[test]]` commands, matched by name, removed, dropping a report path, whose `pytest` key changed: either way some
/// language's changed tests lose the command's cases (settings::TestCommand::runs_pytest); or whose `junit-prefix`
/// did while it stayed pytest's: a case that was no test's can then pass for the run of a changed one
/// (settings::TestCommand::junit_prefix); or whose platform changed
/// from a known one: a test only that one keeps on is no longer unreported (settings::TestCommand::platform); or whose
/// `list` is gone: a module's tests can then pass for a Rust test of its name (settings::TestCommand::list).
fn tests_loosened(base: &Settings, head: &Settings) -> Vec<String> {
    let mut out = vec![];
    for test in &base.test_commands {
        let named = format!("`[[test]]` named `{}`", test.name);
        let Some(now) = head.test_commands.iter().find(|t| t.name == test.name) else {
            out.push(format!("{named} is removed"));
            continue;
        };
        out.extend(missing(&test.junit, &now.junit).map(|p| format!("{named} drops `{p}` from `junit`")));
        out.extend(missing(&test.coverage, &now.coverage).map(|p| format!("{named} drops `{p}` from `coverage`")));
        match (test.runs_pytest, now.runs_pytest) {
            (true, false) => out.push(format!("{named} sets `pytest` from true to false")),
            (false, true) => {
                out.push(format!("{named} sets `pytest` from false to true, so its cases judge no Rust or Go test"))
            }
            (true, true) if test.junit_prefix != now.junit_prefix => {
                let shown = |prefix: &Option<JunitPrefix>| prefix.as_ref().map_or("none".into(), |p| format!("`{p}`"));
                out.push(format!(
                    "{named} sets `junit-prefix` from {} to {}, so other cases count as runs of the Python tests",
                    shown(&test.junit_prefix),
                    shown(&now.junit_prefix)
                ));
            }
            _ => {}
        }
        if let Some(was) = test.platform.filter(|_| now.platform != test.platform) {
            let on = now.platform.map_or("a platform the gate does not know".into(), |p| format!("`{p}`"));
            out.push(format!("{named} has its tests judged as run on {on}, not `{was}`"));
        }
        if test.list.is_some() && now.list.is_none() {
            out.push(format!("{named} drops `list`"));
        }
    }
    out
}

/// The advisories or the licenses check turned off, and licenses the latter takes added.
fn checks_off(base: &Settings, head: &Settings) -> Vec<String> {
    let mut out = vec![];
    if base.advisories.is_some() && head.advisories.is_none() {
        out.push("`[advisories]` is removed, which turns the advisories check off".into());
    }
    match (&base.licenses, &head.licenses) {
        (Some(_), None) => out.push("`[licenses]` is removed, which turns the licenses check off".into()),
        (Some(was), Some(now)) => out.extend(missing(now, was).map(|id| format!("`licenses.allow` adds `{id}`"))),
        _ => {}
    }
    out
}

/// Those of `these` that `those` does not hold, in `these`' order.
fn missing<'a>(these: &'a [String], those: &'a [String]) -> impl Iterator<Item = &'a String> {
    these.iter().filter(|s| !those.contains(s))
}

#[cfg(test)]
mod tests {
    use model::Platform;

    use super::*;

    /// What an edit of gate.toml from `base` to `head` loosens; None for a side stands for the file missing there.
    fn of(base: Option<&str>, head: Option<&str>) -> Loosened {
        let side = |s: Option<&str>| Ok(s.map(|s| s.as_bytes().to_vec()));
        loosened(SETTINGS_FILE, &side(base), &side(head))
    }

    fn listed(base: &str, head: &str) -> Vec<String> {
        match of(Some(base), Some(head)) {
            Loosened::Listed(found) => found,
            uncompared => panic!("{base:?} to {head:?}: {uncompared:?}"),
        }
    }

    #[test]
    fn a_glob_added_to_a_list_some_check_leaves_alone_or_takes_for_tests_is_listed() {
        let keys = [
            ("test-files", "python"),
            ("test-files", "rust"),
            ("test-files", "support"),
            ("test-files", "golden"),
            ("complexity", "exempt"),
            ("dependency-cycles", "exempt"),
            ("duplicated-blocks", "exempt"),
            ("doc-references", "exempt"),
        ];
        for (table, key) in keys {
            let base = format!("[{table}]\n{key} = [\"a/**\"]\n");
            let head = format!("[{table}]\n{key} = [\"a/**\", \"gen/**\"]\n");
            assert_eq!(listed(&base, &head), [format!("`{table}.{key}` adds `gen/**`")]);
            if key != "golden" {
                assert_eq!(listed(&head, &base), Vec::<String>::new(), "{table}.{key} narrowed");
            }
        }
    }

    #[test]
    fn a_glob_removed_from_the_golden_files_is_listed() {
        let base = "[test-files]\ngolden = [\"a/**\", \"tests/golden/**\"]\n";
        let head = "[test-files]\ngolden = [\"a/**\"]\n";
        assert_eq!(listed(base, head), ["`test-files.golden` drops `tests/golden/**`"]);
        assert_eq!(listed(head, base), ["`test-files.golden` adds `tests/golden/**`"]);
        assert_eq!(
            listed("", "[test-files]\ngolden = []\n"),
            [
                "`test-files.golden` drops `**/tests/**/golden/**`",
                "`test-files.golden` drops `**/testdata/**/*.golden`",
            ]
        );
    }

    #[test]
    fn a_generator_glob_added_to_an_existing_generated_entry_is_listed() {
        let base = "[generated]\n\"api/*.go\" = [\"gen/api.py\"]\n";
        let head = "[generated]\n\"api/*.go\" = [\"gen/api.py\", \"**\"]\n";
        assert_eq!(listed(base, head), ["`generated.api/*.go` adds `**`"]);
        assert!(listed(head, base).is_empty());
    }

    #[test]
    fn a_generated_entry_added_is_listed() {
        let base = "[generated]\n\"a.go\" = [\"gen.py\"]\n";
        let head = "[generated]\n\"a.go\" = [\"gen.py\"]\n\"b.go\" = [\"gen.py\"]\n";
        assert_eq!(listed(base, head), ["`generated` adds `b.go`"]);
        assert!(listed(head, base).is_empty());
    }

    #[test]
    fn a_linter_s_globs_dropped_or_set_to_none_are_listed() {
        let base = "[linters]\nruff = [\"src/**\", \"bin/*\"]\nmypy = [\"src/**\"]\nshellcheck = []\n";
        let head = "[linters]\nruff = [\"src/**\"]\nmypy = []\nshellcheck = []\n";
        assert_eq!(
            listed(base, head),
            ["`linters.ruff` drops `bin/*`", "`linters.mypy` is `[]`, which runs mypy on no file"]
        );
        assert_eq!(listed("", "[linters]\nruff = []\n"), ["`linters.ruff` is `[]`, which runs ruff on no file"]);
        assert_eq!(listed("[linters]\nruff = [\"src/**\"]\n", ""), ["`linters.ruff` drops `src/**`"]);
        assert!(listed(head, base).is_empty());
    }

    #[test]
    fn a_budget_cut_or_a_threshold_raised_is_listed() {
        let base = "[budgets]\nmutation = 600\nbase-run = 120\ntest-reach = 120\nchanged-test = 5\n\
                    [complexity]\ngrowth = 8\n[duplicated-blocks]\nmin-tokens = 50\n";
        let head = "[budgets]\nmutation = 300\nbase-run = 60\ntest-reach = 30\nchanged-test = 60\n\
                    [complexity]\ngrowth = 12\n[duplicated-blocks]\nmin-tokens = 80\n";
        assert_eq!(
            listed(base, head),
            [
                "`complexity.growth` is raised from 8 to 12",
                "`duplicated-blocks.min-tokens` is raised from 50 to 80",
                "`budgets.mutation` is lowered from 600 to 300",
                "`budgets.base-run` is lowered from 120 to 60",
                "`budgets.test-reach` is lowered from 120 to 30",
                "`budgets.changed-test` is raised from 5 to 60",
            ]
        );
        assert!(listed(head, base).is_empty());
    }

    #[test]
    fn licenses_grown_or_removed_and_advisories_removed_are_listed() {
        let base = "[licenses]\nallow = [\"MIT\"]\n[advisories]\ndatabase = \"local\"\n";
        assert_eq!(
            listed(base, "[licenses]\nallow = [\"MIT\", \"GPL-3.0\"]\n"),
            ["`[advisories]` is removed, which turns the advisories check off", "`licenses.allow` adds `GPL-3.0`"]
        );
        assert_eq!(
            listed(base, "[advisories]\ndatabase = \"download\"\n"),
            ["`[licenses]` is removed, which turns the licenses check off"]
        );
        assert!(listed("", base).is_empty());
        assert!(listed("[licenses]\nallow = [\"MIT\", \"0BSD\"]\n", "[licenses]\nallow = [\"MIT\"]\n").is_empty());
    }

    #[test]
    fn a_layers_rule_removed_or_a_forbidden_glob_dropped_is_listed() {
        let base = "[layers]\n\"a/**\" = [\"b/**\", \"c/**\"]\n\"d/**\" = [\"e/**\"]\n";
        let head = "[layers]\n\"a/**\" = [\"b/**\"]\n";
        assert_eq!(listed(base, head), ["`layers.a/**` drops `c/**`", "`layers.d/**` is removed"]);
        assert!(listed(head, base).is_empty());
    }

    #[test]
    fn a_test_command_removed_or_reporting_less_is_listed() {
        let base = "[[test]]\nname = \"py\"\ncommand = [\"pytest\"]\njunit = [\"j.xml\"]\ncoverage = [\"c.xml\"]\n\
                    pytest = true\n\
                    [[test]]\nname = \"rs\"\ncommand = [\"cargo\", \"test\"]\n";
        let head = "[[test]]\nname = \"py\"\ncommand = [\"pytest\", \"-q\"]\n";
        assert_eq!(
            listed(base, head),
            [
                "`[[test]]` named `py` drops `j.xml` from `junit`",
                "`[[test]]` named `py` drops `c.xml` from `coverage`",
                "`[[test]]` named `py` sets `pytest` from true to false",
                "`[[test]]` named `rs` is removed",
            ]
        );
        // The key takes a command's cases from Python's tests when unset, and from Rust's and Go's when set.
        assert_eq!(
            listed(head, base),
            ["`[[test]]` named `py` sets `pytest` from false to true, so its cases judge no Rust or Go test"]
        );
    }

    #[test]
    fn a_test_command_s_junit_prefix_changed_is_listed_while_it_stays_pytest_s() {
        let with = |keys: &str| format!("[[test]]\nname = \"py\"\ncommand = [\"pytest\"]\n{keys}");
        let (plain, unit) = (with("pytest = true\n"), with("pytest = true\njunit-prefix = \"unit\"\n"));
        let set = |was: &str, now: &str| {
            [format!(
                "`[[test]]` named `py` sets `junit-prefix` from {was} to {now}, so other cases count as runs of the \
                 Python tests"
            )]
        };
        assert_eq!(listed(&plain, &unit), set("none", "`unit`"));
        assert_eq!(listed(&unit, &plain), set("`unit`", "none"));
        // Its cases judged no Python test before.
        assert_eq!(listed(&with(""), &unit).len(), 1);
        assert!(listed(&unit, &with("pytest = true\njunit-prefix = \"unit.\"\n")).is_empty());
    }

    #[test]
    fn a_test_command_s_list_dropped_is_listed_and_one_added_is_not() {
        let without = "[[test]]\nname = \"t\"\ncommand = [\"t\"]\n";
        let with = format!("{without}list = [\"l\"]\n");
        assert_eq!(listed(&with, without), ["`[[test]]` named `t` drops `list`"]);
        assert!(listed(without, &with).is_empty());
    }

    #[test]
    fn a_test_command_s_platform_changed_is_listed_and_the_gate_s_own_written_out_is_not() {
        let with = |key: &str| format!("[[test]]\nname = \"go\"\ncommand = [\"gotestsum\"]\n{key}");
        let (on_386, on_arm) = (with("platform = \"linux/386\"\n"), with("platform = \"linux/arm\"\n"));
        assert_eq!(
            listed(&on_386, &on_arm),
            ["`[[test]]` named `go` has its tests judged as run on `linux/arm`, not `linux/386`"]
        );
        assert_eq!(listed(&on_386, &with("")).len(), 1);
        if let Some(own) = Platform::here() {
            assert!(listed(&with(""), &with(&format!("platform = \"{own}\"\n"))).is_empty());
        }
    }

    #[test]
    fn a_build_config_entry_removed_is_listed() {
        let base = "[build-config]\nJenkinsfile = \"CI reads it.\"\nMakefile = \"It builds.\"\n";
        let head = "[build-config]\nMakefile = \"It builds the project.\"\n";
        assert_eq!(listed(base, head), ["`build-config.Jenkinsfile` is removed"]);
        assert!(listed(head, base).is_empty());
    }

    #[test]
    fn edits_to_keys_no_loosening_names_list_nothing() {
        let base = "python = \"python3\"\n[advisories]\ndatabase = \"local\"\n\
                    [[test]]\nname = \"t\"\ncommand = [\"pytest\"]\n[generated]\n\"a.go\" = [\"gen.py\", \"x.py\"]\n";
        let head = "python = \".venv/bin/python\"\n[advisories]\ndatabase = \"download\"\n\
                    [[test]]\nname = \"t\"\ncommand = [\"tox\"]\n[generated]\n\"a.go\" = [\"gen.py\"]\n";
        assert!(listed(base, head).is_empty());
    }

    #[test]
    fn a_gate_toml_the_change_adds_is_compared_against_the_defaults() {
        let head = "[complexity]\nexempt = [\"tests/**\", \"gen/**\"]\n[budgets]\nmutation = 60\n";
        let found = of(None, Some(head));
        let want = ["`complexity.exempt` adds `gen/**`", "`budgets.mutation` is lowered from 600 to 60"];
        assert_eq!(found, Loosened::Listed(want.map(String::from).into()));
        assert_eq!(of(None, Some("[budgets]\nmutation = 900\n")), Loosened::Listed(vec![]));
    }

    #[test]
    fn a_gate_toml_the_change_deletes_is_compared_base_against_the_defaults() {
        let base = "[licenses]\nallow = [\"MIT\"]\n[budgets]\nmutation = 900\n\
                    [[test]]\nname = \"unit\"\ncommand = [\"pytest\"]\n";
        let want = [
            "`budgets.mutation` is lowered from 900 to 600",
            "`[[test]]` named `unit` is removed",
            "`[licenses]` is removed, which turns the licenses check off",
        ];
        assert_eq!(of(Some(base), None), Loosened::Listed(want.map(String::from).into()));
        // The reverse, adding the same file, tightens.
        assert_eq!(of(None, Some(base)), Loosened::Listed(vec![]));
        assert_eq!(of(Some("[budgets]\nmutation = 60\n"), None), Loosened::Listed(vec![]));
        assert_eq!(of(Some("[budgets"), None), Loosened::Uncompared("does not parse at the base".into()));
    }

    /// What an edit of pyproject.toml from `base` to `head` loosens; None for a side stands for the file missing there.
    fn of_pyproject(base: Option<&str>, head: Option<&str>) -> Loosened {
        let side = |s: Option<&str>| Ok(s.map(|s| s.as_bytes().to_vec()));
        loosened(RULES_FILE, &side(base), &side(head))
    }

    #[test]
    fn a_pyproject_toml_added_or_deleted_is_compared_against_absent_tables() {
        let rules = "[tool.ruff.lint]\nselect = [\"E\", \"F\"]\nignore = [\"E501\"]\n[tool.mypy]\nstrict = true\n";
        let listed = |found: &[&str]| Loosened::Listed(found.iter().map(|s| s.to_string()).collect());
        assert_eq!(
            of_pyproject(None, Some(rules)),
            listed(&[
                "`tool.ruff.lint.select` is set, which replaces ruff's default rules",
                "`tool.ruff.lint.ignore` adds `E501`"
            ])
        );
        assert_eq!(
            of_pyproject(Some(rules), None),
            listed(&[
                "`tool.ruff.lint.select` drops `E`",
                "`tool.ruff.lint.select` drops `F`",
                "`tool.mypy.strict` is removed"
            ])
        );
    }

    #[test]
    fn a_pyproject_toml_that_does_not_parse_is_not_compared() {
        let uncompared = |why: &str| Loosened::Uncompared(why.into());
        let rules = "[tool.ruff.lint]\nignore = [\"E501\"]\n";
        assert_eq!(of_pyproject(Some("[tool.ruff"), Some(rules)), uncompared("does not parse at the base"));
        assert_eq!(
            of_pyproject(Some(""), Some("[tool.mypy]\nstrict =")),
            uncompared("does not parse in the working tree")
        );
        assert_eq!(of_pyproject(None, Some("[tool.ruff")), uncompared("does not parse in the working tree"));
    }

    #[test]
    fn a_side_that_does_not_parse_or_is_no_regular_file_is_not_compared() {
        let uncompared = |why: &str| Loosened::Uncompared(why.into());
        assert_eq!(of(Some("[budgets"), Some("")), uncompared("does not parse at the base"));
        assert_eq!(of(Some(""), Some("[test-file]\n")), uncompared("does not parse in the working tree"));
        assert_eq!(
            loosened(SETTINGS_FILE, &Ok(Some(b"\xff".to_vec())), &Ok(Some(vec![]))),
            uncompared("does not parse at the base")
        );
        let link = Err("is not a regular file at the base".to_string());
        assert_eq!(loosened(SETTINGS_FILE, &link, &Ok(Some(vec![]))), uncompared("is not a regular file at the base"));
    }
}
