//! How the gate reads the project it judges, as its gate.toml says (docs/quality-gate.md, "The gate's settings").

use std::ffi::OsStr;
use std::fmt;
use std::path::{Component, Path, PathBuf};

use model::Platform;
use serde::de::{Deserializer, MapAccess, Visitor};
use serde::Deserialize;

use crate::glob::Globs;
use crate::junit::JunitPrefix;
use crate::paths::real_path;
use crate::Unjudged;

/// The file at the top level of the judged tree that holds the gate's settings, unless `--config` names another.
pub const SETTINGS_FILE: &str = "gate.toml";
/// The file beside the settings' that holds the rules of the tools that take theirs from one ([`JudgedBy::rules`]).
pub const RULES_FILE: &str = "pyproject.toml";
/// Files a change may edit that alter how the gate judges it: its rules and the versions of the linters it runs.
pub const BUILD_CONFIG_FILES: [&str; 2] = [RULES_FILE, "uv.lock"];
/// The linters gate.toml may choose the files of, each a name its `[linters]` table may hold.
pub const LINTER_NAMES: [&str; 11] = [
    "ruff",
    "mypy",
    "pymarkdown",
    "shellcheck",
    "actionlint",
    "clippy",
    "golangci-lint",
    "gitleaks",
    "rustfmt",
    "ruff-format",
    "gofmt",
];

/// The settings a project is judged by: [`Settings::default`] for one without gate.toml, else what its gate.toml
/// says, a default for each key it leaves out.
#[derive(Clone, Debug)]
pub struct Settings {
    /// Python's test files (`test-files.python`).
    pub python_tests: Globs,
    /// Rust's test files (`test-files.rust`).
    pub rust_tests: Globs,
    /// Files that are not tests but go with them rather than with the code they test, such as fixtures and their
    /// data: the checks that run tests take them from the working tree, as they do the tests.
    pub test_support: Globs,
    /// Files that hold a test's expected output, which the test-integrity check reads as expected values.
    pub golden: Globs,
    /// Files whose functions the cognitive-complexity check does not score.
    pub complexity_exempt: Globs,
    /// The rise in a function's cognitive complexity from its base at which the check weighs a function the change
    /// edits that stays at most at the limit; at least 1.
    pub complexity_growth: u32,
    /// Files the dependency-cycles check leaves out of every cycle, their imports and the imports of them both.
    pub cycles_exempt: Globs,
    /// The import-layers check's rules, in gate.toml's order: (glob, globs) for each, which forbids a file the glob
    /// matches to import a file one of the globs matches. Never an empty list of globs.
    pub layers: Vec<(String, Vec<String>)>,
    /// The generated-edit check's generators, gate.toml's `[generated]`: (generated, generators) for each entry, the
    /// files a tool generates and the files it generates them from, the tool's own included. Never an empty
    /// generators.
    pub generators: Vec<(Globs, Globs)>,
    /// Files the duplicated-blocks check neither judges nor matches a block against.
    pub duplicates_exempt: Globs,
    /// The fewest tokens a block the duplicated-blocks check reports may hold; at least 1.
    pub duplicates_min_tokens: usize,
    /// Markdown files the doc-references check does not read, as a changelog that names files of the past, and files
    /// whose docs the doc-names check does not read.
    pub doc_references_exempt: Globs,
    /// (path, note) for each file beyond BUILD_CONFIG_FILES that alters how the project is built or judged, in
    /// gate.toml's order: the note, a sentence, follows "The change edits `path`." in the quality file.
    pub build_config: Vec<(String, String)>,
    /// (linter, globs) for each linter whose files gate.toml chooses, among [`LINTER_NAMES`]; the rest read their
    /// own. No globs means the linter does not run.
    pub linters: Vec<(String, Globs)>,
    /// The seconds the surviving-mutants check's runs may take (`budgets.mutation`); `--mutation-budget` replaces it.
    pub mutation_budget: u64,
    /// The seconds the passes-at-base check's runs may take (`budgets.base-run`); `--base-run-budget` replaces it.
    pub base_run_budget: u64,
    /// The seconds the misses-change check's runs may take (`budgets.test-reach`); `--test-reach-budget` replaces it.
    pub test_reach_budget: u64,
    /// The seconds a test the change adds or edits may run, in its longest case, before the slow-tests check weighs
    /// it; at least 1.
    pub changed_test_budget: u64,
    /// The seconds never-ran may take to list the tests of the Rust builds the reports are of (`budgets.test-list`).
    pub test_list_budget: u64,
    /// gate.toml's `[[test]]` entries, in its order; none when it has none.
    pub test_commands: Vec<TestCommand>,
    /// The judged project's Python, which `--python` replaces: a path, absolute or relative to the tree's top level,
    /// or a name without a slash, which PATH finds. None for `python3`. Never blank.
    pub python: Option<String>,
    /// Where the advisories check takes its database of known vulnerabilities from; None leaves the check off.
    pub advisories: Option<AdvisoryDatabase>,
    /// The SPDX ids of the licenses the licenses check takes, as gate.toml's `licenses.allow` lists them: at least
    /// one, none blank or holding a comma, as osv-scanner reads the list joined by commas. None leaves the check off.
    pub licenses: Option<Vec<String>>,
}

/// The database of known vulnerabilities the advisories check matches the change's packages against, as gate.toml's
/// `advisories.database` names it: OSV's, as osv-scanner reads it (advisories.rs).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AdvisoryDatabase {
    /// `"download"`: osv-scanner brings its local copy up to date over the network before it matches.
    Download,
    /// `"local"`: osv-scanner matches against the copy it holds, without the network, and fails without one.
    Local,
}

/// A command that runs the project's tests, one `[[test]]` entry of gate.toml, which the gate runs and whose reports
/// it judges (tests.rs); `--tests` or `--coverage` replace all of them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TestCommand {
    /// What findings about the command call it.
    pub name: String,
    /// The argv, run in the tree's top level; never through a shell. Never empty.
    pub command: Vec<String>,
    /// The JUnit reports and the coverage reports (Cobertura or LCOV, coverage::new_coverage) it writes, paths inside
    /// the tree from its top level.
    pub junit: Vec<String>,
    pub coverage: Vec<String>,
    /// True when its JUnit reports are pytest's, every one of them, as gate.toml's `pytest = true` says: of the
    /// commands' cases, only theirs judge the tree's Python tests, and none of theirs judges a Rust or Go test
    /// (changed_cases::changed_cases).
    pub runs_pytest: bool,
    /// What its cases' names open with before a test's path in the tree, gate.toml's `junit-prefix`: of its cases, only
    /// those that open with it are a test's of the tree. None without the key, and always unless `runs_pytest`.
    pub junit_prefix: Option<JunitPrefix>,
    /// The platform its tests are built for, by which never-ran judges a platform constraint: the one gate.toml's
    /// `platform` names, or without the key the gate's own; None where that is one the gate has no name for.
    pub platform: Option<Platform>,
    /// The argv, run as `command` is, that writes the JSON of `cargo nextest list --message-format json` for the build
    /// whose tests `command` ran, by which a Rust test's runs are told from those of a module of its name
    /// (changed_cases::changed_cases): gate.toml's `list`; None without the key, else never empty.
    pub list: Option<Vec<String>>,
}

impl Default for Settings {
    fn default() -> Settings {
        Settings {
            python_tests: Globs::new(&["**/tests/**/*.py", "**/test_*.py", "**/*_test.py"]),
            rust_tests: Globs::new(&["**/tests/**/*.rs", "**/tests.rs"]),
            test_support: Globs::new(&["**/conftest.py", "**/tests/**"]),
            golden: Globs::new(&["**/tests/**/golden/**", "**/testdata/**/*.golden"]),
            complexity_exempt: Globs::new(&["tests/**", "**/tests/**/*.rs", "**/tests.rs"]),
            complexity_growth: 8,
            cycles_exempt: Globs::new(&[
                "**/tests/**",
                "**/tests.rs",
                "**/test_*.py",
                "**/*_test.py",
                "**/conftest.py",
            ]),
            layers: vec![],
            generators: vec![],
            duplicates_exempt: Globs::new(&[
                "**/tests/**",
                "**/tests.rs",
                "**/test_*.py",
                "**/*_test.py",
                "**/conftest.py",
                "**/*_test.go",
                "**/testdata/**",
                "**/fixtures/**",
            ]),
            duplicates_min_tokens: 50,
            doc_references_exempt: Globs::new(&["**/CHANGELOG.md", "**/CHANGES.md", "**/HISTORY.md"]),
            build_config: vec![],
            linters: vec![],
            mutation_budget: 600,
            base_run_budget: 120,
            test_reach_budget: 120,
            changed_test_budget: 5,
            test_list_budget: 120,
            test_commands: vec![],
            python: None,
            advisories: None,
            licenses: None,
        }
    }
}

impl Settings {
    /// The settings in the gate.toml at `path`. Errs, naming `path` and, where there is one, the key, when the file
    /// cannot be read or is not TOML, or when it holds a key the gate does not know or a value of the wrong kind: a
    /// misspelt key must never leave the gate judging by the default.
    pub fn read(path: &Path) -> Result<Settings, Unjudged> {
        let shown = path.display();
        let source = std::fs::read_to_string(path)
            .map_err(|e| Unjudged(format!("cannot read the gate's settings {shown}: {e}")))?;
        Settings::parse(&source, &shown.to_string())
    }

    /// The settings `source`, the text of a gate.toml, holds. Errs as [`Settings::read`] does for a file that is not
    /// TOML or holds what the gate refuses, naming `shown` as the file.
    pub fn parse(source: &str, shown: &str) -> Result<Settings, Unjudged> {
        let file: File = toml::from_str(source)
            .map_err(|e| Unjudged(format!("cannot read the gate's settings {shown}: {}", e.to_string().trim_end())))?;
        let invalid = |why: String| Unjudged(format!("{shown}: {why}"));
        let mut settings = Settings::default();
        if file.python.as_deref().is_some_and(|python| crate::text::py_strip(python).is_empty()) {
            return Err(invalid("`python` must be the path or the name of a Python".into()));
        }
        settings.python = file.python;
        if let Some(files) = file.test_files {
            let globs = |g: Option<Vec<String>>, default: Globs| g.map_or(default, |g| Globs::new(&g));
            settings.python_tests = globs(files.python, settings.python_tests);
            settings.rust_tests = globs(files.rust, settings.rust_tests);
            settings.test_support = globs(files.support, settings.test_support);
            settings.golden = globs(files.golden, settings.golden);
        }
        let complexity = file.complexity.unwrap_or_default();
        if let Some(exempt) = complexity.exempt {
            settings.complexity_exempt = Globs::new(&exempt);
        }
        settings.complexity_growth =
            at_least_one("complexity.growth", complexity.growth, settings.complexity_growth, "").map_err(invalid)?;
        if let Some(exempt) = file.dependency_cycles.and_then(|c| c.exempt) {
            settings.cycles_exempt = Globs::new(&exempt);
        }
        let rules = file.layers.map(|l| l.0).unwrap_or_default();
        settings.layers = rules.into_iter().map(layers_entry).collect::<Result<_, _>>().map_err(invalid)?;
        for (glob, generators) in file.generated.map(|g| g.0).unwrap_or_default() {
            settings.generators.push(generated_entry(glob, &generators).map_err(invalid)?);
        }
        let duplicates = file.duplicated_blocks.unwrap_or_default();
        if let Some(exempt) = duplicates.exempt {
            settings.duplicates_exempt = Globs::new(&exempt);
        }
        let min_tokens = duplicates.min_tokens;
        settings.duplicates_min_tokens =
            at_least_one("duplicated-blocks.min-tokens", min_tokens, settings.duplicates_min_tokens, "")
                .map_err(invalid)?;
        if let Some(exempt) = file.doc_references.and_then(|d| d.exempt) {
            settings.doc_references_exempt = Globs::new(&exempt);
        }
        for (name, note) in file.build_config.map(|n| n.0).unwrap_or_default() {
            settings.build_config.push(build_config_entry(name, note).map_err(invalid)?);
        }
        for (name, globs) in file.linters.map(|l| l.0).unwrap_or_default() {
            settings.linters.push(linter_entry(name, &globs).map_err(invalid)?);
        }
        let budgets = file.budgets.unwrap_or_default();
        let budget = |key: &str, seconds, default| at_least_one(key, seconds, default, " of seconds").map_err(invalid);
        settings.mutation_budget = budget("budgets.mutation", budgets.mutation, settings.mutation_budget)?;
        settings.base_run_budget = budget("budgets.base-run", budgets.base_run, settings.base_run_budget)?;
        settings.test_reach_budget = budget("budgets.test-reach", budgets.test_reach, settings.test_reach_budget)?;
        settings.changed_test_budget =
            budget("budgets.changed-test", budgets.changed_test, settings.changed_test_budget)?;
        settings.test_list_budget = budget("budgets.test-list", budgets.test_list, settings.test_list_budget)?;
        settings.advisories = file.advisories.map(|a| a.database);
        settings.licenses = file.licenses.map(|l| allow_list(l.allow)).transpose().map_err(invalid)?;
        for (k, test) in file.test.unwrap_or_default().into_iter().enumerate() {
            settings.test_commands.push(test.command(k).map_err(invalid)?);
        }
        Ok(settings)
    }

    /// The globs gate.toml gives the linter `name`, None when it gives none and the linter reads its own.
    pub fn linter_globs(&self, name: &str) -> Option<&Globs> {
        self.linters.iter().find(|(linter, _)| linter == name).map(|(_, globs)| globs)
    }
}

/// What the work tree at a root is judged by, as [`JudgedBy::for_tree`] finds it: the gate's settings, and the rules
/// of the tools that take theirs from a pyproject.toml, which are ruff, mypy, pymarkdown and mutmut.
#[derive(Clone, Debug)]
pub struct JudgedBy {
    pub settings: Settings,
    /// Where the settings came from when that is not the root's own gate.toml, for the quality file to say: the
    /// file as a code span, or "the defaults (there is no `path`)". None for the root's own, or the defaults for
    /// want of it.
    pub settings_from: Option<String>,
    /// The pyproject.toml that holds the rules, an absolute path to a file; None when there is none, and each tool
    /// runs on its defaults, whatever configuration the tree holds.
    pub rules: Option<PathBuf>,
    /// Where the rules came from when that is not the root's own pyproject.toml, as `settings_from` says it. None
    /// for the root's own, or the defaults for want of it.
    pub rules_from: Option<String>,
}

impl JudgedBy {
    /// What the gate judges the work tree at `root` by.
    ///
    /// The settings are those of the gate.toml at `given`, a path absolute or relative to the current directory,
    /// which `--config` names; without one, those of root's own gate.toml, or the defaults when it has none. The
    /// rules are the pyproject.toml in the directory of that gate.toml, as the path names it and not where a link
    /// leads, so root's own unless `--config` names a gate.toml elsewhere: a CI that judges a change by main's
    /// settings thereby judges it by main's rules too, never by the change's own.
    ///
    /// Errs as [`Settings::read`] does, also for a `given` that is not there and for a gate.toml of root's that is
    /// there but no file, such as a dangling link; and when the pyproject.toml is there but no file.
    pub fn for_tree(root: &Path, given: Option<&Path>) -> Result<JudgedBy, Unjudged> {
        let path = given.map_or_else(|| root.join(SETTINGS_FILE), crate::paths::abs_path);
        let there = given.is_some() || path.symlink_metadata().is_ok();
        let settings = if there { Settings::read(&path)? } else { Settings::default() };
        let rules = path.parent().unwrap_or(Path::new("/")).join(RULES_FILE);
        let ruled = rules.symlink_metadata().is_ok();
        if ruled && !rules.is_file() {
            return Err(Unjudged(format!("no rules: {} is not a file", crate::text::shown_path(rules.as_os_str()))));
        }
        Ok(JudgedBy {
            settings,
            settings_from: from_elsewhere(root, &path, SETTINGS_FILE, there),
            rules_from: from_elsewhere(root, &rules, RULES_FILE, ruled),
            rules: ruled.then_some(rules),
        })
    }
}

/// Where what the gate reads at `path`, an absolute path, came from, as [`JudgedBy`]'s `settings_from` says it: None
/// when `path` is the file `name` at the top level of the work tree at `root`; else `path` as a code span when it is
/// `there`, or the defaults taken for want of it.
fn from_elsewhere(root: &Path, path: &Path, name: &str, there: bool) -> Option<String> {
    if tree_s_own(root, path, name) {
        return None;
    }
    let shown = crate::text::shown_path(path.as_os_str());
    Some(if there { format!("`{shown}`") } else { format!("the defaults (there is no `{shown}`)") })
}

/// The `[build-config]` entry `name = note`, as [`Settings::build_config`] holds it; errs, with why, when `name` is
/// build configuration already or `note` is blank.
fn build_config_entry(name: String, note: String) -> Result<(String, String), String> {
    if BUILD_CONFIG_FILES.contains(&name.as_str()) || name == SETTINGS_FILE {
        return Err(format!("`build-config.{name}` is build configuration already, with a note of the gate's own"));
    }
    if crate::text::py_strip(&note).is_empty() {
        return Err(format!("`build-config.{name}` must be a sentence, the note the quality file gives the file"));
    }
    Ok((name, note))
}

/// The `[linters]` entry `name = globs`, as [`Settings::linters`] holds it; errs, with why, when `name` is not among
/// [`LINTER_NAMES`], or names clippy with globs that take in no Cargo.toml, or golangci-lint with globs that take in
/// no go.mod.
fn linter_entry(name: String, globs: &[String]) -> Result<(String, Globs), String> {
    if !LINTER_NAMES.contains(&name.as_str()) {
        return Err(format!("unknown key `linters.{name}`"));
    }
    // Clippy lints only the workspaces of the manifests among its files, and golangci-lint the modules: globs that
    // take in none would turn it off as silently as a typo would.
    let (manifest, project) = match name.as_str() {
        "clippy" => ("Cargo.toml", "workspace"),
        "golangci-lint" => ("go.mod", "module"),
        _ => return Ok((name, Globs::new(globs))),
    };
    let last = |g: &String| g.rsplit('/').next().unwrap_or_default().to_string();
    if !globs.is_empty() && !globs.iter().any(|g| Globs::new(&[last(g)]).matches(OsStr::new(manifest))) {
        return Err(format!(
            "`linters.{name}` must take in the {manifest} of each {project} {name} lints, or be [] to turn it off"
        ));
    }
    Ok((name, Globs::new(globs)))
}

/// The `[layers]` entry `glob = forbidden`, as [`Settings::layers`] holds it; errs, with why, when `forbidden` is
/// empty, a rule that forbids nothing.
fn layers_entry((glob, forbidden): (String, Vec<String>)) -> Result<(String, Vec<String>), String> {
    if forbidden.is_empty() {
        return Err(format!("`layers.{glob}` must name the globs of the files it may not import"));
    }
    Ok((glob, forbidden))
}

/// The `[generated]` entry `glob = generators`, as [`Settings::generators`] holds it; errs, with why, when
/// `generators` is empty, which would name no generator.
fn generated_entry(glob: String, generators: &[String]) -> Result<(Globs, Globs), String> {
    if generators.is_empty() {
        return Err(format!("`generated.{glob}` must name the globs of the files that generate it"));
    }
    Ok((Globs::new(&[glob]), Globs::new(generators)))
}

/// The whole number gate.toml's `key` gives as `given`, `default` when `given` is None as the key is left out. Errs,
/// with why, when it gives fewer than 1, or more than `T` holds; `unit` follows "a whole number" in the first why, as
/// " of seconds", or is "".
fn at_least_one<T: TryFrom<i64> + PartialOrd + From<u8>>(
    key: &str,
    given: Option<i64>,
    default: T,
    unit: &str,
) -> Result<T, String> {
    let Some(n) = given else { return Ok(default) };
    match T::try_from(n) {
        Ok(held) if held >= T::from(1) => Ok(held),
        Err(_) if n >= 1 => Err(format!("`{key}` is {n}, more than the gate can hold")),
        _ => Err(format!("`{key}` must be a whole number{unit}, at least 1, not {n}")),
    }
}

/// `licenses.allow`'s `ids` as [`Settings::licenses`] holds them; errs, with why, for none, or for one that is blank or
/// holds a comma, which would take every license or a list of them where one was meant.
fn allow_list(ids: Vec<String>) -> Result<Vec<String>, String> {
    if ids.is_empty() {
        return Err("`licenses.allow` must name at least one license".into());
    }
    match ids.iter().find(|id| crate::text::py_strip(id).is_empty() || id.contains(',')) {
        Some(id) => Err(format!("`licenses.allow` must name SPDX license ids, one to a string, not {id:?}")),
        None => Ok(ids),
    }
}

/// Whether `path`, an absolute path, names the file `name` at the top level of the work tree at `root`, also through
/// a symbolic link on either side.
fn tree_s_own(root: &Path, path: &Path, name: &str) -> bool {
    real_path(path) == real_path(&root.join(name))
}

/// gate.toml as TOML gives it, each key the gate knows and no other.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    python: Option<String>,
    #[serde(rename = "test-files")]
    test_files: Option<TestFiles>,
    complexity: Option<Complexity>,
    #[serde(rename = "dependency-cycles")]
    dependency_cycles: Option<Exempt>,
    layers: Option<InOrder<Vec<String>>>,
    generated: Option<InOrder<Vec<String>>>,
    #[serde(rename = "duplicated-blocks")]
    duplicated_blocks: Option<DuplicatedBlocks>,
    #[serde(rename = "doc-references")]
    doc_references: Option<Exempt>,
    #[serde(rename = "build-config")]
    build_config: Option<InOrder<String>>,
    linters: Option<InOrder<Vec<String>>>,
    budgets: Option<Budgets>,
    test: Option<Vec<TestEntry>>,
    advisories: Option<Advisories>,
    licenses: Option<Licenses>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Advisories {
    database: AdvisoryDatabase,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Licenses {
    allow: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TestFiles {
    python: Option<Vec<String>>,
    rust: Option<Vec<String>>,
    support: Option<Vec<String>>,
    golden: Option<Vec<String>>,
}

/// A check's table that holds only the globs of the files the check leaves alone, as `[dependency-cycles]`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Exempt {
    exempt: Option<Vec<String>>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Complexity {
    exempt: Option<Vec<String>>,
    growth: Option<i64>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct DuplicatedBlocks {
    exempt: Option<Vec<String>>,
    #[serde(rename = "min-tokens")]
    min_tokens: Option<i64>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Budgets {
    mutation: Option<i64>,
    #[serde(rename = "base-run")]
    base_run: Option<i64>,
    #[serde(rename = "test-reach")]
    test_reach: Option<i64>,
    #[serde(rename = "changed-test")]
    changed_test: Option<i64>,
    #[serde(rename = "test-list")]
    test_list: Option<i64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TestEntry {
    name: String,
    command: Vec<String>,
    #[serde(default)]
    junit: Vec<String>,
    #[serde(default)]
    coverage: Vec<String>,
    #[serde(default, rename = "pytest")]
    runs_pytest: bool,
    #[serde(rename = "junit-prefix")]
    junit_prefix: Option<String>,
    platform: Option<String>,
    list: Option<Vec<String>>,
}

impl TestEntry {
    /// The entry, the `k`th `[[test]]` from 0, as a command; errs with why it cannot be one, naming its key.
    fn command(self, k: usize) -> Result<TestCommand, String> {
        let key = format!("test[{k}]");
        if crate::text::py_strip(&self.name).is_empty() {
            return Err(format!("`{key}.name` must be a non-empty string"));
        }
        if self.command.is_empty() {
            return Err(format!("`{key}.command` must be a non-empty list of strings"));
        }
        if self.list.as_ref().is_some_and(Vec::is_empty) {
            return Err(format!("`{key}.list` must be a non-empty list of strings"));
        }
        for (r, paths) in [("junit", &self.junit), ("coverage", &self.coverage)] {
            // The gate removes each before the command runs, so one outside the tree would be a file of anyone's.
            if let Some(outside) = paths.iter().find(|p| !inside_tree(p)) {
                return Err(format!(
                    "`{key}.{r}` must name paths inside the tree, from its top level, not {}",
                    py_repr(outside)
                ));
            }
        }
        let platform = match &self.platform {
            None => Platform::here(),
            Some(named) => Some(Platform::named(named).ok_or_else(|| {
                format!(
                    "`{key}.platform` must be a GOOS and a GOARCH the gate knows, as 'linux/386', not {}",
                    py_repr(named)
                )
            })?),
        };
        if self.junit_prefix.is_some() && !self.runs_pytest {
            return Err(format!("`{key}.junit-prefix` is of pytest's reports, so it needs `pytest = true`"));
        }
        let junit_prefix = match &self.junit_prefix {
            None => None,
            Some(stated) => Some(
                JunitPrefix::stated(stated)
                    .ok_or_else(|| format!("`{key}.junit-prefix` must hold more than dots and spaces"))?,
            ),
        };
        let TestEntry { name, command, junit, coverage, runs_pytest, junit_prefix: _, platform: _, list } = self;
        Ok(TestCommand { name, command, junit, coverage, runs_pytest, junit_prefix, platform, list })
    }
}

/// Whether `path` is relative and, normalized as Python's `os.path.normpath` would, does not climb out.
fn inside_tree(path: &str) -> bool {
    let path = Path::new(path);
    !path.is_absolute() && crate::paths::normpath(path).components().next() != Some(Component::ParentDir)
}

/// `text` as Python's `repr` writes a str without quotes or backslashes in it, which is what a gate.toml path is
/// in practice; otherwise near enough for a message.
fn py_repr(text: &str) -> String {
    if text.contains('\'') && !text.contains('"') {
        format!("\"{text}\"")
    } else {
        format!("'{}'", text.replace('\\', "\\\\").replace('\'', "\\'"))
    }
}

/// A TOML table read as its (key, value) pairs in the file's order, which a map type would lose.
struct InOrder<V>(Vec<(String, V)>);

impl<'de, V: Deserialize<'de>> Deserialize<'de> for InOrder<V> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Pairs<V>(std::marker::PhantomData<V>);
        impl<'de, V: Deserialize<'de>> Visitor<'de> for Pairs<V> {
            type Value = InOrder<V>;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("a table")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<InOrder<V>, A::Error> {
                let mut pairs = Vec::new();
                while let Some((key, value)) = map.next_entry::<String, V>()? {
                    pairs.push((key, value));
                }
                Ok(InOrder(pairs))
            }
        }
        deserializer.deserialize_map(Pairs(std::marker::PhantomData))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scratch::ScratchDir;

    /// The settings of a gate.toml holding `source`, or why the gate refuses it.
    fn read(source: &str) -> Result<Settings, String> {
        let dir = ScratchDir::new();
        let path = dir.join("gate.toml");
        std::fs::write(&path, source).unwrap();
        Settings::read(&path).map_err(|Unjudged(why)| why.replace(&path.display().to_string(), "<path>"))
    }

    #[test]
    fn the_repository_s_own_gate_toml_reads() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../gate.toml");
        let settings = Settings::read(&path).unwrap();
        let names: Vec<&str> = settings.test_commands.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["cargo-nextest"]);
    }

    #[test]
    fn a_test_command_s_platform_is_the_gate_s_own_unless_gate_toml_names_it() {
        let platform = |key: &str| {
            let settings = read(&format!("[[test]]\nname = \"t\"\ncommand = [\"t\"]\n{key}")).unwrap();
            settings.test_commands[0].platform
        };
        assert_eq!(platform(""), Platform::here());
        assert_eq!(platform("platform = \"plan9/386\"\n"), Platform::named("plan9/386"));
    }

    #[test]
    fn the_test_list_budget_is_120_seconds_unless_gate_toml_sets_it() {
        assert_eq!(read("").unwrap().test_list_budget, 120);
        assert_eq!(read("[budgets]\ntest-list = 45\n").unwrap().test_list_budget, 45);
    }

    #[test]
    fn the_test_reach_budget_is_120_seconds_unless_gate_toml_sets_it() {
        assert_eq!(read("").unwrap().test_reach_budget, 120);
        assert_eq!(read("[budgets]\ntest-reach = 45\n").unwrap().test_reach_budget, 45);
    }

    #[test]
    fn build_config_keeps_the_file_s_order() {
        let settings = read("[build-config]\nz = \"Z.\"\na = \"A.\"\n").unwrap();
        assert_eq!(settings.build_config, [("z".into(), "Z.".into()), ("a".into(), "A.".into())]);
    }

    #[test]
    fn unknown_keys_and_wrong_values_are_refused() {
        for (source, why) in [
            ("[test-file]\n", "unknown field `test-file`"),
            ("python = \" \"\n", "<path>: `python` must be the path or the name of a Python"),
            ("python = 3\n", ""),
            ("[test-files]\npyton = []\n", "unknown field `pyton`"),
            ("[linters]\nflake8 = []\n", "<path>: unknown key `linters.flake8`"),
            ("[budgets]\nmutation = 0\n", "<path>: `budgets.mutation` must be a whole number of seconds, at least 1"),
            ("[budgets]\nmutation = true\n", ""),
            ("[budgets]\nchanged-test = 0\n", "<path>: `budgets.changed-test` must be a whole number of seconds"),
            ("[budgets]\ntest-reach = 0\n", "<path>: `budgets.test-reach` must be a whole number of seconds"),
            ("[budgets]\ntest_reach = 60\n", "unknown field `test_reach`"),
            ("[duplicated-blocks]\nmin-tokens = 0\n", "<path>: `duplicated-blocks.min-tokens` must be a whole number"),
            ("[duplicated-blocks]\nmin_tokens = 30\n", "unknown field `min_tokens`"),
            ("[complexity]\ngrowth = 0\n", "<path>: `complexity.growth` must be a whole number, at least 1, not 0"),
            ("[complexity]\ngrowth = 5000000000\n", "<path>: `complexity.growth` is 5000000000, more than"),
            ("[complexity]\ngrowth = 2.5\n", ""),
            ("[build-config]\n\"uv.lock\" = \"x\"\n", "<path>: `build-config.uv.lock` is build configuration already"),
            ("[build-config]\nx = \" \"\n", "<path>: `build-config.x` must be a sentence"),
            ("[linters]\nclippy = [\"**/*.rs\"]\n", "<path>: `linters.clippy` must take in the Cargo.toml"),
            ("[linters]\ngolangci-lint = [\"**/*.go\"]\n", "<path>: `linters.golangci-lint` must take in the go.mod"),
            ("[[test]]\nname = \"t\"\n", "missing field `command`"),
            (
                "[[test]]\nname = \"t\"\ncommand = [\"t\"]\nlist = []\n",
                "`test[0].list` must be a non-empty list of strings",
            ),
            (
                "[[test]]\nname = \"t\"\ncommand = [\"t\"]\nplatform = \"linux/x86\"\n",
                "`test[0].platform` must be a GOOS and a GOARCH the gate knows, as 'linux/386', not 'linux/x86'",
            ),
            ("[advisories]\n", "missing field `database`"),
            ("[layers]\n\"a/**\" = []\n", "<path>: `layers.a/**` must name the globs of the files it may not import"),
            ("[layers]\n\"a/**\" = \"b/**\"\n", ""),
            ("[generated]\n\"a.go\" = []\n", "<path>: `generated.a.go` must name the globs"),
            ("[generated]\n\"a.go\" = \"gen.py\"\n", ""),
            ("[advisories]\ndatabase = \"online\"\n", "unknown variant `online`, expected `download` or `local`"),
            ("[licenses]\n", "missing field `allow`"),
            ("[licenses]\nallow = []\n", "<path>: `licenses.allow` must name at least one license"),
            (
                "[licenses]\nallow = [\"MIT,GPL-3.0\"]\n",
                "<path>: `licenses.allow` must name SPDX license ids, one to a",
            ),
            ("[licenses]\nallow = [\"MIT\", \" \"]\n", "string, not \" \""),
            ("[licenses]\nallowed = [\"MIT\"]\n", "unknown field `allowed`"),
            ("[[test]]\nname = \"\"\ncommand = [\"x\"]\n", "<path>: `test[0].name` must be a non-empty string"),
            (
                "[[test]]\nname = \"t\"\ncommand = [\"x\"]\njunit-prefix = \"unit\"\n",
                "<path>: `test[0].junit-prefix` is of pytest's reports, so it needs `pytest = true`",
            ),
            (
                "[[test]]\nname = \"t\"\ncommand = [\"x\"]\npytest = true\njunit-prefix = \".\"\n",
                "<path>: `test[0].junit-prefix` must hold more than dots and spaces",
            ),
            ("[[test]]\nname = \"t\"\ncommand = []\n", "<path>: `test[0].command` must be a non-empty list"),
            (
                "[[test]]\nname = \"t\"\ncommand = [\"x\"]\njunit = [\"a/../../j.xml\"]\n",
                "<path>: `test[0].junit` must name paths inside the tree, from its top level, not 'a/../../j.xml'",
            ),
        ] {
            let got = read(source).err().unwrap_or_else(|| panic!("{source:?} was read"));
            assert!(got.contains(why), "{source:?}: {got}");
        }
    }

    #[test]
    fn advisories_are_off_unless_a_database_is_named() {
        assert_eq!(read("").unwrap().advisories, None);
        let database = |name: &str| read(&format!("[advisories]\ndatabase = \"{name}\"\n")).unwrap().advisories;
        assert_eq!(database("download"), Some(AdvisoryDatabase::Download));
        assert_eq!(database("local"), Some(AdvisoryDatabase::Local));
    }

    #[test]
    fn licenses_are_off_unless_an_allow_list_is_given() {
        assert_eq!(read("").unwrap().licenses, None);
        let allowed = read("[licenses]\nallow = [\"MIT\", \"Apache-2.0\"]\n").unwrap().licenses;
        assert_eq!(allowed, Some(vec!["MIT".to_string(), "Apache-2.0".to_string()]));
    }

    #[test]
    fn the_python_is_the_one_named_or_none() {
        assert_eq!(read("python = \".venv/bin/python\"\n").unwrap().python.as_deref(), Some(".venv/bin/python"));
        assert_eq!(read("").unwrap().python, None);
    }

    #[test]
    fn a_linter_takes_its_globs() {
        let settings = read("[linters]\nclippy = []\nshellcheck = [\"bin/*\"]\n").unwrap();
        assert!(settings.linter_globs("shellcheck").unwrap().matches(OsStr::new("bin/x")));
        assert!(settings.linter_globs("clippy").unwrap().globs().is_empty());
        assert!(settings.linter_globs("ruff").is_none());
    }

    #[test]
    fn doc_references_takes_its_globs_in_place_of_the_changelogs() {
        assert!(read("").unwrap().doc_references_exempt.matches(OsStr::new("CHANGELOG.md")));
        let settings = read("[doc-references]\nexempt = [\"docs/releases/**\"]\n").unwrap();
        assert!(settings.doc_references_exempt.matches(OsStr::new("docs/releases/v1.0.0.md")));
        assert!(!settings.doc_references_exempt.matches(OsStr::new("CHANGELOG.md")));
    }

    #[test]
    fn complexity_takes_its_globs_and_its_growth() {
        let settings = read("[complexity]\nexempt = [\"gen/**\"]\ngrowth = 5\n").unwrap();
        assert!(settings.complexity_exempt.matches(OsStr::new("gen/a.py")));
        assert_eq!(settings.complexity_growth, 5);
        assert_eq!(read("[complexity]\nexempt = []\n").unwrap().complexity_growth, 8);
        assert_eq!(read("").unwrap().complexity_growth, 8);
    }

    #[test]
    fn layers_keeps_the_file_s_order_and_none_by_default() {
        assert_eq!(read("").unwrap().layers, []);
        let settings = read("[layers]\n\"z/**\" = [\"a/**\"]\n\"a/**\" = [\"b/**\", \"c/**\"]\n").unwrap();
        let rule =
            |glob: &str, forbidden: &[&str]| (glob.to_string(), forbidden.iter().map(|g| g.to_string()).collect());
        assert_eq!(settings.layers, [rule("z/**", &["a/**"]), rule("a/**", &["b/**", "c/**"])]);
    }

    #[test]
    fn generated_names_each_glob_s_generators_and_none_by_default() {
        assert!(read("").unwrap().generators.is_empty());
        let settings = read("[generated]\n\"api/*.pb.go\" = [\"proto/**\", \"buf.gen.yaml\"]\n").unwrap();
        let [(generated, generators)] = &settings.generators[..] else { panic!("{:?}", settings.generators) };
        assert!(generated.matches(OsStr::new("api/a.pb.go")));
        assert!(!generated.matches(OsStr::new("api/a.go")));
        assert!(generators.matches(OsStr::new("proto/a/b.proto")));
        assert!(generators.matches(OsStr::new("buf.gen.yaml")));
    }

    #[test]
    fn duplicated_blocks_takes_its_globs_and_its_fewest_tokens() {
        let settings = read("[duplicated-blocks]\nexempt = [\"gen/**\"]\nmin-tokens = 30\n").unwrap();
        assert!(settings.duplicates_exempt.matches(OsStr::new("gen/a.py")));
        assert!(!settings.duplicates_exempt.matches(OsStr::new("tests/test_a.py")));
        assert_eq!(settings.duplicates_min_tokens, 30);
        assert_eq!(read("").unwrap().duplicates_min_tokens, 50);
    }
}
