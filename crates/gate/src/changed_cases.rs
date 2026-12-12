//! The tests a change adds or edits, each with the cases of the JUnit reports the gate read that ran it: what the
//! never-ran and slow-tests checks judge.

use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use checks::ChangedFile;
use model::{SourceFile, Test};

use crate::changed_tests::{changed_tests, ChangedTest};
use crate::gotest::unbuilt_package;
use crate::junit::{nextest_case, Case, Outcome, Writer};
use crate::pytest;
use crate::sources::{go_module_path, project_dir, python_test, Sources, GO_MANIFEST};

/// The changed tests of a change by language, as [`changed_cases`] gives them.
pub struct ChangedCases<'s, 'c> {
    /// The changed Python tests, in the order of their file's path and their qualified name.
    pub python: Vec<TestCases<'s, 'c>>,
    /// The changed Rust tests, in the change's order of their files, each file's by where they start.
    pub rust: Vec<TestCases<'s, 'c>>,
    /// The changed Go tests, `TestX` and `FuzzX`, ordered as `rust`.
    pub go: Vec<TestCases<'s, 'c>>,
    /// Each Cargo.toml or go.mod of a changed Rust or Go test's project that could not be read, or a Cargo.toml
    /// parsed, by its path from the tree's top, with why, a clause such as "cannot read …": the tests of its project
    /// are left out.
    pub unread_manifests: Vec<(PathBuf, String)>,
}

/// One changed test and the cases that ran it.
pub struct TestCases<'s, 'c> {
    /// The test, where it is in the working tree and its name.
    pub test: ChangedTest,
    /// The cases of it, in the reports' order; empty when none is. A parametrized Python test has one per parameter
    /// set, and a Go test one for itself and one per subtest; a Python module pytest skipped or could not collect
    /// whole has one, the module's, which counts for each of its tests.
    pub cases: Vec<&'c Case>,
    /// True when some of `cases` may not be the test's own: they are of more than one test by their names, parameter
    /// sets and subtests aside, as a module's case beside the test's, or a Rust test's of the same path in another
    /// target of its package; or a Python case names a module two test files of the tree could be, as `test_calc` of
    /// `a/test_calc.py` and `b/test_calc.py`. Unseen: a Rust namesake's cases in place of the test's own (todo/61),
    /// and those of a test of the same path and target in another Cargo project of the tree whose package has the same
    /// name, too rare to tell apart.
    /// Always false for Go, whose cases name the test's package by its import path.
    pub shared: bool,
    /// The working tree's model of the test's file and of the test in it, when its front end could read the file.
    pub model: Option<(&'s SourceFile, &'s Test)>,
}

/// The tests `sources` adds or edits, each with the cases of `cases`, every case of the JUnit reports the gate read,
/// that are its runs. A test is matched to a case by its names alone: Python's by its module path dotted and its
/// qualified name, as the last parts of pytest's classname and name, a parametrized test by each of its parameter sets
/// and a module skipped whole by its module; Rust's by its package's name as the binary id's first part and its path
/// in its file as the last parts of the case's name; Go's by its package's import path and its name, a subtest
/// counting for its test. Two tests whose files share a name in Python, or that share a path in their files in one
/// Rust package, can be taken for each other.
///
/// The changed tests are those flaky-tests and passes-at-base run: Python's as pytest::changed_tests gives them, of
/// those pytest collects by its default names (`test*` functions, `test*` methods of `Test*` classes); Rust's and
/// Go's as changed_tests::changed_tests does, Go's `TestX` and `FuzzX` (an `ExampleX` runs only with an output
/// comment). A test of a project none of whose tests of its language any case runs is left out: a Python test when no
/// case is pytest's, a Rust one when none is of its Cargo package, a Go one when none is of its module. So is one
/// whose project's manifest cannot be read, which `unread_manifests` names, and a Go one of a package that no case
/// ran because its tests did not build or load ([`unbuilt_packages`]).
pub fn changed_cases<'s, 'c>(sources: &'s Sources, cases: &'c [Case]) -> ChangedCases<'s, 'c> {
    let mut unread_manifests = vec![];
    ChangedCases {
        python: python_cases(sources, cases),
        rust: rust_cases(sources, cases, &mut unread_manifests),
        go: go_cases(sources, cases, &mut unread_manifests),
        unread_manifests,
    }
}

/// The name of the project in the directory `dir`, from the tree's top, as `read` gives it from its manifest
/// `manifest`, None when it names none; kept in `names`, so `read` runs once per directory. When `read` errs, with a
/// clause such as "cannot read …", the project is not judged: None, and the manifest and the clause pushed to
/// `unread`, once.
fn project_name(
    names: &mut HashMap<PathBuf, Option<String>>,
    dir: &Path,
    manifest: &str,
    read: impl FnOnce() -> Result<Option<String>, String>,
    unread: &mut Vec<(PathBuf, String)>,
) -> Option<String> {
    if let Some(name) = names.get(dir) {
        return name.clone();
    }
    let name = read().unwrap_or_else(|e| {
        unread.push((dir.join(manifest), e));
        None
    });
    names.insert(dir.to_path_buf(), name.clone());
    name
}

/// The model of the working tree's side of the file at `path` among `files`, when its front end could read it, and
/// of the test in it that `is_it` picks.
fn model_of<'f>(
    files: &'f [ChangedFile],
    path: &OsStr,
    is_it: impl Fn(&Test) -> bool,
) -> Option<(&'f SourceFile, &'f Test)> {
    let after = files.iter().filter_map(|f| f.after.as_ref()).find(|a| a.path == path)?;
    let source = after.source.as_ref().ok()?;
    Some((source, source.tests.iter().find(|t| is_it(t))?))
}

/// Whether `names` holds two that differ.
fn names_two<'n>(mut names: impl Iterator<Item = &'n str>) -> bool {
    let first = names.next();
    names.any(|name| Some(name) != first)
}

/// [`changed_cases`]'s Python tests.
fn python_cases<'s, 'c>(sources: &'s Sources, cases: &'c [Case]) -> Vec<TestCases<'s, 'c>> {
    let (tests, _) = pytest::changed_tests(&sources.python);
    let collected = |name: &str| {
        let (classes, own) = name.rsplit_once('.').map_or(("", name), |(classes, own)| (classes, own));
        own.starts_with("test") && (classes.is_empty() || classes.split('.').all(|c| c.starts_with("Test")))
    };
    let tests: Vec<_> = tests.into_iter().filter(|((_, name), _)| collected(name)).collect();
    if tests.is_empty() {
        return vec![];
    }
    let changed_files: HashSet<&OsStr> = tests.iter().map(|((path, _), _)| path.as_os_str()).collect();
    let pytest_cases = pytest_cases(sources, &changed_files, cases);
    if pytest_cases.is_empty() {
        return vec![];
    }
    let mut out = vec![];
    for ((path, name), line) in tests {
        let module = pytest::junit_case(&path);
        let mut id = path.clone();
        id.push(format!("::{}", name.replace('.', "::")));
        let test = pytest::junit_case(&id);
        // A case is the test, or its module's when pytest skipped or could not collect the module whole.
        let ends = |whole: &str, part: &str| whole == part || whole.ends_with(&format!(".{part}"));
        let of_it: Vec<&PytestCase> =
            pytest_cases.iter().filter(|c| ends(&test, c.name) || ends(&module, c.name)).collect();
        let shared = names_two(of_it.iter().map(|c| c.name)) || of_it.iter().any(|c| c.of_two_files);
        let model = model_of(&sources.python.files, &path, |t| t.name == name);
        let cases = of_it.into_iter().map(|c| c.case).collect();
        out.push(TestCases { test: ChangedTest { path, name, line }, cases, shared, model });
    }
    out
}

/// A case of pytest's, as [`pytest_cases`] gives it.
struct PytestCase<'c> {
    /// Its test's dotted name, without parameters.
    name: &'c str,
    /// The report's case: never-ran counts it as a run of its test, slow-tests weighs its time.
    case: &'c Case,
    /// True when the longest module path of a test file the case opens with ([`ModuleEnd`]) is the last parts of two
    /// test files' module paths, as `test_calc` is of `a/test_calc.py` and `b/test_calc.py`: the case can be either
    /// file's.
    of_two_files: bool,
}

/// The cases of `cases` that are pytest's, by what wrote their report ([`Writer`]), none of them holding a Rust or Go
/// path (`::`, `/`), which no pytest case does: every other case of a `[[test]]` command gate.toml marks as pytest's,
/// none of another command's, and of a report whose writer is unknown, as one `--tests` names, those that open with
/// the last parts of the module path of a test file of `sources`' tree that pytest collects by its default names
/// ([`module_ends`]). That guess takes no Python file, nor any file `test-files.python` names, as a helper under
/// `tests/`: cargo-nextest's `calc.adds` would pass for a case of a `calc.py`. `changed_files` are the paths of the
/// changed tests' files.
fn pytest_cases<'c>(sources: &Sources, changed_files: &HashSet<&OsStr>, cases: &'c [Case]) -> Vec<PytestCase<'c>> {
    let module_ends = module_ends(sources, changed_files);
    let mut out = vec![];
    for case in cases {
        let name = case.name.split('[').next().unwrap_or("");
        // A marked command's script can write another runner's report beside pytest's.
        if name.contains("::") || name.contains('/') {
            continue;
        }
        let guessed = match case.writer {
            Writer::Command { runs_pytest } if !runs_pytest => continue,
            Writer::Command { .. } => false,
            Writer::Unknown => true,
        };
        // The longest module path of a test file the name opens with, the whole name for a module's own case; for a
        // guess, of a file pytest collects, without which the case is not pytest's.
        let starts = name.match_indices('.').map(|(k, _)| &name[..k]).chain([name]);
        let mut ends = starts.filter_map(|start| module_ends.get(start).filter(|end| !guessed || end.of_collected));
        let of_two_files = match ends.next_back() {
            Some(end) => end.files > 1,
            None if guessed => continue,
            None => false,
        };
        out.push(PytestCase { name, case, of_two_files });
    }
    out
}

/// What the test files of a tree hold of one run of the last parts of their module paths, dotted, as `test_calc` or
/// `tests.test_calc` of `tests/test_calc.py`.
#[derive(Default)]
struct ModuleEnd {
    /// True when the module path of a file pytest collects ends with it: one of its default names, `test_*.py` or
    /// `*_test.py`, or a changed test's. A case of an unknown writer's report that opens with it is pytest's.
    of_collected: bool,
    /// How many test files' module paths end with it, those `test-files.python` names that pytest may not collect
    /// among them.
    files: u32,
}

/// Each run of the last parts of the module path of a judged test file of `sources`' tree, as [`ModuleEnd`] says,
/// `changed_files` being the paths of the changed tests' files.
fn module_ends(sources: &Sources, changed_files: &HashSet<&OsStr>) -> HashMap<String, ModuleEnd> {
    let pytest_collects = |p: &OsStr| {
        let name = Path::new(p).file_name().map_or(&b""[..], |n| n.as_bytes());
        let default_named = (name.starts_with(b"test_") && name.ends_with(b".py")) || name.ends_with(b"_test.py");
        default_named || changed_files.contains(p)
    };
    let mut ends: HashMap<String, ModuleEnd> = HashMap::new();
    for path in sources.change.judged.iter().map(|p| p.as_os_str()) {
        let of_collected = pytest_collects(path);
        if !of_collected && !python_test(&sources.change.settings, path) {
            continue;
        }
        let module = pytest::junit_case(path);
        let mut end = module.as_str();
        loop {
            let counted = ends.entry(end.to_string()).or_default();
            counted.of_collected |= of_collected;
            counted.files += 1;
            match end.split_once('.') {
                Some((_, rest)) => end = rest,
                None => break,
            }
        }
    }
    ends
}

/// [`changed_cases`]'s Rust tests, pushing to `unread` each Cargo.toml that cannot be read or parsed.
fn rust_cases<'s, 'c>(
    sources: &'s Sources,
    cases: &'c [Case],
    unread: &mut Vec<(PathBuf, String)>,
) -> Vec<TestCases<'s, 'c>> {
    let (tests, _) = changed_tests(sources.change, &sources.rust.files, |_| true);
    let root = &sources.change.root;
    let mut packages: HashMap<PathBuf, Option<String>> = HashMap::new();
    let mut out = vec![];
    for t in tests {
        let Some(dir) = project_dir(&t.path, "Cargo.toml", |manifest| root.join(manifest).is_file()) else { continue };
        let read = || package_name(root, dir);
        let Some(package) = project_name(&mut packages, dir, "Cargo.toml", read, unread) else { continue };
        // A binary id is the package's name, then `::<target>` for a target but the library.
        let of_package: Vec<(&str, &Case)> = cases
            .iter()
            .filter_map(|case| nextest_case(&case.name).map(|(binary, test)| (binary, test, case)))
            .filter(|(binary, _, _)| binary.split("::").next() == Some(package.as_str()))
            .map(|(_, test, case)| (test, case))
            .collect();
        if of_package.is_empty() {
            continue;
        }
        // The test's path in its file ends its path in its target, which names the modules above the file.
        let of_it: Vec<&Case> = of_package
            .into_iter()
            .filter(|(test, _)| *test == t.name || test.ends_with(&format!("::{}", t.name)))
            .map(|(_, case)| case)
            .collect();
        let shared = names_two(of_it.iter().map(|case| case.name.as_str()));
        let model = model_of(&sources.rust.files, &t.path, |m| m.line == t.line);
        out.push(TestCases { test: t, cases: of_it, shared, model });
    }
    out
}

/// The `[package]` name of the Cargo.toml in the directory `dir`, from the top of the tree at `root`; None when it has
/// none, as a workspace's own manifest. Errs, "cannot read …" or "cannot parse …" and its path from the top, when it
/// cannot be read or parsed.
fn package_name(root: &Path, dir: &Path) -> Result<Option<String>, String> {
    let path = dir.join("Cargo.toml");
    let shown = || crate::text::shown_path(path.as_os_str());
    let read = std::fs::read_to_string(root.join(&path)).map_err(|e| format!("cannot read {}: {e}", shown()))?;
    let manifest: toml::Table = read.parse().map_err(|e| format!("cannot parse {}: {e}", shown()))?;
    Ok(manifest.get("package").and_then(|p| p.get("name")).and_then(|n| n.as_str()).map(String::from))
}

/// [`changed_cases`]'s Go tests, pushing to `unread` each go.mod that cannot be read.
fn go_cases<'s, 'c>(
    sources: &'s Sources,
    cases: &'c [Case],
    unread: &mut Vec<(PathBuf, String)>,
) -> Vec<TestCases<'s, 'c>> {
    let root = &sources.change.root;
    let holds_go_mod = |manifest: &Path| root.join(manifest).is_file();
    let mut modules: HashMap<PathBuf, Option<String>> = HashMap::new();
    let (tests, _) = changed_tests(sources.change, &sources.go.files, |t| {
        !t.name.contains('/') && ["Test", "Fuzz"].iter().any(|prefix| t.name.starts_with(prefix))
    });
    let unbuilt = unbuilt_packages(cases);
    let mut out = vec![];
    for t in tests.into_iter().filter(|t| lang_go::among_tests(t.path.as_bytes())) {
        let Some(dir) = project_dir(&t.path, GO_MANIFEST, holds_go_mod) else { continue };
        let read = || {
            let go_mod = dir.join(GO_MANIFEST);
            let read = std::fs::read(root.join(&go_mod))
                .map_err(|e| format!("cannot read {}: {e}", crate::text::shown_path(go_mod.as_os_str())))?;
            Ok(go_module_path(&read).map(|m| String::from_utf8_lossy(&m).into_owned()))
        };
        let Some(module) = project_name(&mut modules, dir, GO_MANIFEST, read, unread) else { continue };
        // gotestsum names a case by its package's import path, a dot and the test's name, `/` and a subtest's after.
        // A package below the module's directory is the module's unless a go.mod nearer it makes it another's.
        let of_module_dir = |within: &str| {
            let file = dir.join(within).join("x_test.go");
            project_dir(file.as_os_str(), GO_MANIFEST, holds_go_mod) == Some(dir)
        };
        let of_module: Vec<&Case> = cases
            .iter()
            .filter(|case| {
                case.name.starts_with(&format!("{module}."))
                    || case
                        .name
                        .strip_prefix(&format!("{module}/"))
                        .is_some_and(|rest| of_module_dir(go_case_package(rest)))
            })
            .collect();
        if of_module.is_empty() {
            continue;
        }
        let package = Path::new(&t.path).parent().unwrap_or(Path::new(""));
        let within = package.strip_prefix(dir).unwrap_or(package);
        let import = match within.as_os_str().is_empty() {
            true => module,
            false => format!("{module}/{}", crate::text::shown_path(within.as_os_str())),
        };
        if unbuilt.contains(import.as_str()) {
            continue;
        }
        let test = format!("{import}.{}", t.name);
        let of_it = of_module
            .into_iter()
            .filter(|case| case.name == test || case.name.starts_with(&format!("{test}/")))
            .collect();
        let model = model_of(&sources.go.files, &t.path, |m| m.line == t.line);
        // An import path and a name are one test's alone; the other cases are its subtests'.
        out.push(TestCases { test: t, cases: of_it, shared: false, model });
    }
    out
}

/// The import paths of the Go packages whose tests did not build or load by a case of `cases`, leaving out each of
/// which some case of a test ran, as one of another `[[test]]` command that built the package with other build tags:
/// no test of a package in the set can have a case. Such a package's case is gotestsum's failing `TestMain`, without a
/// classname, whose detail is go test's line that gotest::unbuilt_package reads.
fn unbuilt_packages(cases: &[Case]) -> HashSet<&str> {
    let ran: HashSet<&str> = cases.iter().filter_map(|case| go_test_case_package(&case.name)).collect();
    let unbuilt = cases.iter().filter(|case| case.name == "TestMain" && case.outcome == Outcome::Failed);
    let packages = unbuilt.flat_map(|case| case.detail.lines().filter_map(unbuilt_package));
    packages.filter(|package| !ran.contains(package)).collect()
}

/// The package directory, from its module's, of `rest`, what follows a module's path and `/` in a gotestsum case
/// (`sub/x.y.TestAdd/one` → `sub/x.y`): as [`go_test_case_package`] gives it, else up to the first `.`.
fn go_case_package(rest: &str) -> &str {
    go_test_case_package(rest).unwrap_or_else(|| rest.find('.').map_or(rest, |k| &rest[..k]))
}

/// What precedes the test's name in `name`, a gotestsum case's name or what follows a module's path and `/` in one:
/// up to the first `.` that a `Test`, `Fuzz` or `Example` follows, as a test's name opens, so the package's import
/// path or its directory from the module's. None when no such `.` is there, as in another runner's case such as
/// cargo-nextest's `calc.tests::add`. A directory a dot and one of those open, as `x.Testdata`, is cut there.
fn go_test_case_package(name: &str) -> Option<&str> {
    let opens_test = |k: usize| ["Test", "Fuzz", "Example"].iter().any(|p| name[k + 1..].starts_with(p));
    name.match_indices('.').map(|(k, _)| k).find(|&k| opens_test(k)).map(|k| &name[..k])
}
