//! The tests a change adds or edits, each with the cases of the JUnit reports the gate read that ran it: what the
//! never-ran and slow-tests checks judge.

use std::collections::{HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use checks::ChangedFile;
use lang_rust::ItemPlace;
use model::{Platform, SourceFile, Test};

use crate::budget::Budget;
use crate::built_tests::{workspace_root, BesideModule, BuiltTests};
use crate::cargo_manifest::PackageManifest;
use crate::changed_tests::{changed_tests, ChangedTest};
use crate::gotest::unbuilt_package;
use crate::junit::{nextest_case, Case, Outcome, Writer};
use crate::languages::GO_MANIFEST;
use crate::paths::{file_at, real_path, rel_path, Unstatable};
use crate::pytest;
use crate::python_tree::{ends, PythonTree};
use crate::rust_test::{is_below, RustTest};
use crate::sources::{go_module_path, project_dir, python_test, Sources};
use crate::Unjudged;

/// The changed tests of a change by language, as [`changed_cases`] gives them.
pub struct ChangedCases<'s, 'c> {
    /// The changed Python tests, in the order of their file's path and their qualified name.
    pub python: Vec<TestCases<'s, 'c>>,
    /// The files of the changed Python tests that no report can judge, each once, by path: those of all of them when
    /// the cases are of gate.toml's `[[test]]` commands and none of these is both marked as pytest's
    /// (settings::TestCommand::runs_pytest) and names a JUnit report, `python` then being empty; else none.
    pub unjudged_python: Vec<OsString>,
    /// The changed Rust tests, in the change's order of their files, each file's by where they start.
    pub rust: Vec<TestCases<'s, 'c>>,
    /// The changed Go tests, `TestX` and `FuzzX`, ordered as `rust`.
    pub go: Vec<TestCases<'s, 'c>>,
    /// Each Cargo.toml or go.mod that a changed Rust or Go test's project was looked for by and that could not be read,
    /// once: the tests of that project are left out.
    pub unread_manifests: Vec<UnreadManifest>,
}

/// A Cargo.toml or go.mod that could not be stat'ed or read, or a Cargo.toml parsed.
pub struct UnreadManifest {
    /// Its path from the tree's top.
    pub path: PathBuf,
    /// Why, a clause such as "cannot read …".
    pub why: String,
    /// Whether it is the stat that failed, so that not even whether a file is there is known.
    pub unstatable: bool,
}

/// Notes in `unread` the manifest that `unstatable` says could not be stat'ed, once.
fn note_unstatable(unread: &mut Vec<UnreadManifest>, unstatable: Unstatable) {
    if !unread.iter().any(|manifest| manifest.path == unstatable.path) {
        let why = format!("cannot stat {unstatable}");
        unread.push(UnreadManifest { path: unstatable.path, why, unstatable: true });
    }
}

/// One changed test and the cases that ran it.
pub struct TestCases<'s, 'c> {
    /// The test, where it is in the working tree and its name.
    pub test: ChangedTest,
    /// The cases of it, in the reports' order; empty when none is. A parametrized Python test has one per parameter
    /// set, a Rust test one per target that builds its file, and a Go test one for itself and one per subtest; a
    /// Python module pytest skipped or could not collect whole has one, the module's, which counts for each of its
    /// tests.
    pub cases: Vec<&'c Case>,
    /// Those of `cases` that no other test's code can have run in, whose time is the test's. A Python test's are all or
    /// none of `cases`: none when they are of more than one Python test by their names, parameter sets aside, as a
    /// module's case beside the test's, or one names a module two test files of the tree could be, as `test_calc` of
    /// `a/test_calc.py` and `b/test_calc.py`. Of one that ran only in classes that inherit it, they are the cases of
    /// the classes that surely run its def ([`lang_python::Class::runs`]), each of which the tree leaves one reading
    /// of. None for a Rust test in a file whose crate roots are all at places Cargo never looks for targets, whose
    /// cases are matched by the end of their path alone ([`changed_cases`]), unless the build told them; all for
    /// another Rust test, whose cases name its target and its whole path there, and for Go, whose cases name the test's
    /// package by its import path. Unseen: the cases of a Rust test of the same path and target in another Cargo
    /// project of the tree whose package has the same name, too rare to tell apart.
    pub own: Vec<&'c Case>,
    /// The platforms that ran the test's project, each once: those of what wrote the reports (junit::Writer::platform)
    /// that hold a case of its language's tests there, whether or not one is the test. Never empty; None among them is
    /// a platform the gate cannot tell.
    pub platforms: Vec<Option<Platform>>,
    /// The working tree's model of the test's file and of the test in it, when its front end could read the file.
    pub model: Option<(&'s SourceFile, &'s Test)>,
    /// Of a Rust test whose cases may be those of a module of its name, why no list of the build's tests told the two
    /// apart, a clause, so that `cases` goes by names alone; None for every other test.
    pub by_names: Option<String>,
}

/// The tests `sources` adds or edits, each with the cases of `cases`, every case of the JUnit reports the gate read,
/// that are its runs; `by_commands` is those reports' test_commands::TestResults::by_commands. A test is matched to a
/// case by its names alone: Python's by its module path dotted and its qualified name, as the last parts of pytest's
/// classname and name, a parametrized test by each of its parameter sets and a module skipped whole by its module;
/// Rust's by the binary id of each target that builds its file (cargo_manifest::PackageManifest::binary_id) and its
/// whole path in that target, its file's module path and its path in the file, as the case's name; Go's by its
/// package's import path and its name, a subtest counting for its test. No case known to be pytest's
/// (junit::Writer::is_pytest) is a Rust or Go test's, whatever its name. A Rust file builds in the targets of the crate
/// roots the module tree reaches it from (lang_rust::modules), and in its own when it is a target's crate root too, as
/// a `tests/<stem>.rs` another test declares; a crate root at a place Cargo looks for targets that its manifest builds
/// nothing from, as a `tests/<stem>.rs` under `autotests = false`, builds it in none. One whose crate roots are all at
/// places Cargo never looks for targets, as a file a macro declares or one below a file that does not parse, is one the
/// module tree missed a `mod` to, and may still be built: its tests are matched by their package and the end of their
/// path, as `tests::adds` ends `calc::tests::adds`, which leaves [`TestCases::own`] empty unless the build tells them.
///
/// Where names leave a doubt, the build tells a Rust test's cases instead, by where each of its tests is written
/// ([`ReportedBuilds`]): where the test may be run in parameter sets, no case is of its very name, some are named below
/// it, and the source holds a module of its name. When no build's list tells, the names do, and [`TestCases::by_names`]
/// says why. Two tests whose files share a name in Python, two Rust tests of one path and target in two Cargo projects
/// of the tree whose packages share a name, or one Rust test in such a file and another whose path ends as its own, can
/// be taken for each other.
///
/// The changed tests are those flaky-tests and passes-at-base run: Python's as pytest::changed_tests gives them, of
/// those pytest collects by its default names (`test*` functions, `test*` methods of `Test*` classes); Rust's and Go's
/// as changed_tests::changed_tests does, Go's `TestX` and `FuzzX` (an `ExampleX` runs only with an output comment). A
/// test of a project none of whose tests of its language any case runs is left out: a Python test when no case is
/// pytest's, a Rust one when none but pytest's and those named as Go's ([`go_test_case_package`]) is of its Cargo
/// package, a Go one when none named as Go's but pytest's and nextest's is of its module. So is one whose project's
/// manifest cannot be read, which `unread_manifests` names, and a Go one of a package that no case ran because its tests did not build
/// or load ([`unbuilt_packages`]).
///
/// Errs when a Rust test is changed and one of the working tree's `.rs` files, whose module tree places it in its
/// targets, cannot be read.
pub fn changed_cases<'s, 'c>(
    sources: &'s Sources,
    cases: &'c [Case],
    by_commands: bool,
) -> Result<ChangedCases<'s, 'c>, Unjudged> {
    let mut unread_manifests = vec![];
    let python_tests = collected_python_tests(sources);
    let mut unjudged_python = vec![];
    let commands = &sources.change.settings.test_commands;
    if by_commands && !commands.iter().any(|command| command.runs_pytest && !command.junit.is_empty()) {
        unjudged_python.extend(python_tests.keys().map(|(path, _)| path.clone()));
        unjudged_python.dedup();
    }
    // By its names alone, pytest's `calc.test_add` could be of a crate `calc`, and its `calc.test_x.test_y` of a Go
    // module `calc`.
    let not_pytests: Vec<&Case> = cases.iter().filter(|case| case.writer.is_pytest() != Some(true)).collect();
    let maybe_go_s: Vec<&Case> = not_pytests.iter().copied().filter(|case| case.writer != Writer::Nextest).collect();
    Ok(ChangedCases {
        python: python_cases(sources, python_tests, cases)?,
        unjudged_python,
        rust: rust_cases(sources, &not_pytests, by_commands, &mut unread_manifests)?,
        go: go_cases(sources, &maybe_go_s, &mut unread_manifests),
        unread_manifests,
    })
}

/// The project in the directory `dir`, from the tree's top, as `read` gives it from its manifest `manifest`, None
/// when it is none, as a workspace's own Cargo.toml; kept in `read_in`, so `read` runs once per directory. When `read`
/// errs, with a clause such as "cannot read …", the project is not judged: None, and the manifest and the clause
/// pushed to `unread`, once.
fn project<T: Clone>(
    read_in: &mut HashMap<PathBuf, Option<T>>,
    dir: &Path,
    manifest: &str,
    read: impl FnOnce() -> Result<Option<T>, String>,
    unread: &mut Vec<UnreadManifest>,
) -> Option<T> {
    if let Some(project) = read_in.get(dir) {
        return project.clone();
    }
    let project = read().unwrap_or_else(|e| {
        unread.push(UnreadManifest { path: dir.join(manifest), why: e, unstatable: false });
        None
    });
    read_in.insert(dir.to_path_buf(), project.clone());
    project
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

/// The platforms of `cases`, those of one project, as [`TestCases::platforms`] holds them.
fn platforms_of<'c>(cases: impl Iterator<Item = &'c Case>) -> Vec<Option<Platform>> {
    let mut out = vec![];
    for platform in cases.map(|case| case.writer.platform()) {
        if !out.contains(&platform) {
            out.push(platform);
        }
    }
    out
}

/// Whether `names` holds two that differ.
fn names_two<'n>(mut names: impl Iterator<Item = &'n str>) -> bool {
    let first = names.next();
    names.any(|name| Some(name) != first)
}

/// The changed Python tests, as pytest::changed_tests gives them, that pytest collects by its default names: `test*`
/// functions, and `test*` methods of `Test*` classes.
fn collected_python_tests(sources: &Sources) -> pytest::Tests {
    let (mut tests, _) = pytest::changed_tests(&sources.python);
    tests.retain(|(_, name), _| {
        let (classes, own) = name.rsplit_once('.').map_or(("", name.as_str()), |(classes, own)| (classes, own));
        own.starts_with("test") && (classes.is_empty() || classes.split('.').all(|c| c.starts_with("Test")))
    });
    tests
}

/// [`changed_cases`]'s Python tests: `tests`, those [`collected_python_tests`] gives, with their cases; none when no
/// case is pytest's.
///
/// A method no case is named by takes the cases of the classes that inherit it, in any file ([`inheriting`]): pytest
/// names an inherited test by the class it runs in. A case is told to be such a class's by the class's own name and the
/// method's, so one of a namesake in another file counts too. Errs when a file of the working tree cannot be read.
fn python_cases<'s, 'c>(
    sources: &'s Sources,
    tests: pytest::Tests,
    cases: &'c [Case],
) -> Result<Vec<TestCases<'s, 'c>>, Unjudged> {
    if tests.is_empty() {
        return Ok(vec![]);
    }
    let changed_files: HashSet<&OsStr> = tests.keys().map(|(path, _)| path.as_os_str()).collect();
    let PytestCases { platforms, in_tree: pytest_cases } = pytest_cases(sources, &changed_files, cases);
    if platforms.is_empty() {
        return Ok(vec![]);
    }
    // Read once a test needs it.
    let mut python_tree: Option<PythonTree> = None;
    let mut out = vec![];
    for ((path, name), line) in tests {
        let module = pytest::junit_case(&path);
        let mut id = path.clone();
        id.push(format!("::{}", name.replace('.', "::")));
        let test = pytest::junit_case(&id);
        // A case is the test, or its module's when pytest skipped or could not collect the module whole.
        let mut of_it: Vec<&PytestCase> =
            pytest_cases.iter().filter(|c| ends(&test, c.name) || ends(&module, c.name)).collect();
        let of_two = names_two(of_it.iter().map(|c| c.name)) || of_it.iter().any(|c| c.of_two_files);
        let mut own = if of_two { vec![] } else { of_it.clone() };
        if let (true, Some((classes, method))) = (of_it.is_empty(), name.rsplit_once('.')) {
            let tree = match &mut python_tree {
                Some(read) => read,
                none => none.insert(PythonTree::read(sources)?),
            };
            let class = classes.rsplit('.').next().unwrap_or(classes);
            let inherited: Vec<String> =
                inheriting(&tree.classes, &path, class, method).iter().map(|sub| format!("{sub}.{method}")).collect();
            of_it = pytest_cases.iter().filter(|c| inherited.iter().any(|test| ends(c.name, test))).collect();
            own = of_it.iter().copied().filter(|case| tree.surely_ran(case.name, &path, classes)).collect();
        }
        let model = model_of(&sources.python.files, &path, |t| t.name == name);
        let [cases, own] = [of_it, own].map(|of| of.into_iter().map(|c| c.case).collect());
        let test = ChangedTest { path, name, line, sets_at: None };
        out.push(TestCases { test, cases, own, platforms: platforms.clone(), model, by_names: None });
    }
    Ok(out)
}

/// The names of those of `classes`, a tree's Python classes, that may run the `method` of the class named `class` in
/// the file at `path`, inheriting it at any depth: neither a class that replaces the method
/// ([`lang_python::Class::replaces`]) nor one below only such classes.
fn inheriting<'k>(classes: &'k [lang_python::Class], path: &OsStr, class: &str, method: &str) -> HashSet<&'k str> {
    let mut out = HashSet::new();
    let own = classes.iter().enumerate().filter(|(_, c)| c.file == path && c.name == class);
    let mut next: Vec<usize> = own.map(|(k, _)| k).collect();
    let mut seen: HashSet<usize> = next.iter().copied().collect();
    while let Some(base) = next.pop() {
        for (k, sub) in classes.iter().enumerate().filter(|(_, c)| c.bases.contains(&base)) {
            if !sub.replaces.iter().any(|m| m == method) && seen.insert(k) {
                out.insert(sub.name.as_str());
                next.push(k);
            }
        }
    }
    out
}

/// The cases of pytest's among those of the reports, as [`pytest_cases`] tells them.
struct PytestCases<'c> {
    /// The platforms of all of them, as [`TestCases::platforms`] holds them; empty when there are none.
    platforms: Vec<Option<Platform>>,
    /// Those that can be a test's of the tree, in the reports' order: all but the ones that lack the prefix stated of
    /// their report ([`Case::name_in_tree`]).
    in_tree: Vec<PytestCase<'c>>,
}

/// One case of [`PytestCases::in_tree`].
struct PytestCase<'c> {
    /// Its test's dotted name, without parameters and the prefix stated of its report.
    name: &'c str,
    /// The report's case: never-ran counts it as a run of its test, slow-tests weighs its time.
    case: &'c Case,
    /// True when the longest module path of a test file the case opens with ([`ModuleEnd`]) is the last parts of two
    /// test files' module paths, as `test_calc` is of `a/test_calc.py` and `b/test_calc.py`: the case can be either
    /// file's.
    of_two_files: bool,
}

/// The cases of `cases` that are pytest's, by what wrote their report (junit::Writer), none of them holding a Rust or
/// Go path (`::`, `/`), which no pytest case does: every other case of a `[[test]]` command gate.toml marks as pytest's
/// or of a suite of pytest's name, or of a report `--prefixed-tests` names, none of another command's or of nextest's,
/// and of a report whose writer is unknown, those that open with the last parts of the module path of a test file of
/// `sources`' tree that pytest collects by its default names ([`module_ends`]). That guess takes no Python file, nor
/// any file `test-files.python` names, as a helper under `tests/`: cargo-nextest's `calc.adds` would pass for a case of
/// a `calc.py`. `changed_files` are the paths of the changed tests' files.
fn pytest_cases<'c>(sources: &Sources, changed_files: &HashSet<&OsStr>, cases: &'c [Case]) -> PytestCases<'c> {
    let module_ends = module_ends(sources, changed_files);
    let (mut of_pytest, mut in_tree) = (vec![], vec![]);
    for case in cases {
        let name_in_tree = case.name_in_tree();
        let name = name_in_tree.unwrap_or(&case.name).split('[').next().unwrap_or("");
        // A marked command's script can write another runner's report beside pytest's.
        if name.contains("::") || name.contains('/') {
            continue;
        }
        let guessed = match case.writer.is_pytest() {
            Some(false) => continue,
            Some(true) => false,
            None => true,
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
        of_pytest.push(case);
        if name_in_tree.is_some() {
            in_tree.push(PytestCase { name, case, of_two_files });
        }
    }
    PytestCases { platforms: platforms_of(of_pytest.into_iter()), in_tree }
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

/// [`changed_cases`]'s Rust tests by `cases`, those not known to be pytest's, of gate.toml's `[[test]]` commands when
/// `by_commands`, pushing to `unread` each Cargo.toml that cannot be stat'ed, read or parsed. Errs when one of the
/// working tree's `.rs` files cannot be read.
fn rust_cases<'s, 'c>(
    sources: &'s Sources,
    cases: &[&'c Case],
    by_commands: bool,
    unread: &mut Vec<UnreadManifest>,
) -> Result<Vec<TestCases<'s, 'c>>, Unjudged> {
    let (tests, _) = changed_tests(sources.change, &sources.rust.files, |_| true);
    if tests.is_empty() {
        return Ok(vec![]);
    }
    let now = sources.tree_now(b".rs")?;
    let modules = lang_rust::modules(&now);
    let root = &sources.change.root;
    let mut packages = Packages { root, read_in: HashMap::new() };
    // The tree's tests and modules, which only a test run in parameter sets is told from.
    let parametrized = tests.iter().any(|t| t.sets_at.is_some());
    let items = if parametrized { TreeItems::of(&now, root) } else { TreeItems::default() };
    let mut builds = ReportedBuilds::of(sources, by_commands);
    let mut out = vec![];
    for t in tests {
        let Some((dir, package)) = packages.of(&t.path, unread) else { continue };
        let dir = dir.to_path_buf();
        // A binary id is the package's name, then `::` and more for a target but the library.
        let of_package = |case: &Case| {
            nextest_case(&case.name).is_some_and(|(binary, _)| binary.split("::").next() == Some(&package.name[..]))
        };
        // A Go module of the package's name has cases that read as the library's, as `calc.TestAdd`.
        let is_go_s = |case: &Case| case.writer != Writer::Nextest && go_test_case_package(&case.name).is_some();
        let platforms = platforms_of(cases.iter().copied().filter(|case| of_package(case) && !is_go_s(case)));
        if platforms.is_empty() {
            continue;
        }
        let places = modules.get(&t.path).map_or(&[][..], |p| &p[..]);
        let (names, whole_path) = match rust_case_names(&t, places, &mut packages, unread) {
            Some(names) => (names, true),
            None => (names_ending_as(&t, cases.iter().copied().filter(|case| of_package(case))), false),
        };
        let told = match items.beside_module(root, &t, places, &names) {
            Some(beside) => builds.runs(&dir, &beside, &names, cases),
            None => Told::ByNames { among: cases.to_vec(), why: None },
        };
        let (of_it, own, by_names) = told.runs(&t, names, whole_path, &items);
        let model = model_of(&sources.rust.files, &t.path, |m| m.line == t.line);
        out.push(TestCases { test: t, cases: of_it, own, platforms, model, by_names });
    }
    Ok(out)
}

/// The names the Rust test `t` may have in the targets of its package, by the reports: what a case of `cases`, the
/// package's, is named up to where its path in its target ends as `t`'s path in its file, or goes on from it after `::`.
fn names_ending_as<'c>(t: &ChangedTest, cases: impl Iterator<Item = &'c Case>) -> HashSet<String> {
    let ending = format!("::{}", t.name);
    let mut out = HashSet::new();
    for (binary, path) in cases.filter_map(|case| nextest_case(&case.name)) {
        let path = format!("::{path}");
        // Each end of a part is tried, as the ending can overlap itself in a path: `parse::parse` is in
        // `parse::parse::parse` twice.
        let part_ends = path.match_indices("::").map(|(at, _)| at).chain([path.len()]);
        let ends = part_ends.filter(|&end| path[..end].ends_with(&ending));
        out.extend(ends.map(|end| format!("{binary}.{}", &path[2..end])));
    }
    out
}

/// The modules and tests of a tree's Rust files, which a test run in parameter sets is told from.
#[derive(Default)]
struct TreeItems {
    modules: Vec<TreeItem>,
    tests: Vec<TreeItem>,
}

/// A module or a test of [`TreeItems`].
struct TreeItem {
    place: ItemPlace,
    /// Its names as [`names_in_targets`] gives them.
    in_targets: Vec<String>,
}

impl TreeItems {
    /// Those of `files`, the `.rs` files of the tree whose top is `root`.
    fn of(files: &[(OsString, Vec<u8>)], root: &Path) -> TreeItems {
        let mut packages = Packages { root, read_in: HashMap::new() };
        let mut named = |places: Vec<ItemPlace>| -> Vec<TreeItem> {
            let item = |place: ItemPlace| {
                let in_targets = names_in_targets(&place.root, &place.path, &mut packages);
                TreeItem { place, in_targets }
            };
            places.into_iter().map(item).collect()
        };
        TreeItems { modules: named(lang_rust::module_places(files)), tests: named(lang_rust::test_places(files)) }
    }

    /// The names the tests have in their targets.
    fn test_names(&self) -> impl Iterator<Item = &String> {
        self.tests.iter().flat_map(|test| &test.in_targets)
    }

    /// The Rust test `t`, of the tree whose top is `root`, with the items of its name, where a macro may run it in
    /// parameter sets and a module has its name; else None. An item has its name in one of the crates its file is of,
    /// `places` being its crate roots and its module path from each, or by one of `names`, those the reports may name
    /// `t` by, as one of another Cargo project whose package shares its name can.
    fn beside_module(
        &self,
        root: &Path,
        t: &ChangedTest,
        places: &[(OsString, Vec<String>)],
        names: &HashSet<String>,
    ) -> Option<BesideModule> {
        let bytes = t.sets_at.clone()?;
        let path = |module: &[String]| [module, std::slice::from_ref(&t.name)].concat().join("::");
        let paths: Vec<(&OsString, String)> = places.iter().map(|(root, module)| (root, path(module))).collect();
        let is_of = |item: &str, test: &str| item == test || is_below(item, test);
        let of_its_name = |item: &&TreeItem| {
            paths.iter().any(|(root, path)| item.place.root == **root && is_of(&item.place.path, path))
                || item.in_targets.iter().any(|item| names.iter().any(|name| is_of(item, name)))
        };
        let modules: Vec<&TreeItem> = self.modules.iter().filter(of_its_name).collect();
        if modules.is_empty() {
            return None;
        }
        let namesakes = modules.into_iter().chain(self.tests.iter().filter(of_its_name));
        let namesakes: Vec<&ItemPlace> = namesakes.map(|item| &item.place).collect();
        Some(BesideModule::new(root, &t.path, bytes, &namesakes))
    }
}

/// The cases of the reports that are a Rust test's runs, or that its name is to tell them among.
enum Told<'c> {
    /// Its runs, by the build.
    ByBuild(Vec<&'c Case>),
    ByNames {
        /// Every case, but those the build says are another item's.
        among: Vec<&'c Case>,
        /// Why the build cannot tell its runs though the names leave a doubt, a clause; None where they leave none.
        why: Option<String>,
    },
}

impl<'c> Told<'c> {
    /// The cases that can be runs of the test `t`, those of them that surely are, and why the build could not tell them
    /// though the names leave a doubt, a clause. By names they are the cases of `names`, those the reports may name `t`
    /// by, told from the runs of the other tests of `items`, the tree's; surely `t`'s when `names_sure`, as names from
    /// its crate roots are and names that only end as its path are not.
    fn runs(
        self,
        t: &ChangedTest,
        names: HashSet<String>,
        names_sure: bool,
        items: &TreeItems,
    ) -> (Vec<&'c Case>, Vec<&'c Case>, Option<String>) {
        let (among, why) = match self {
            Told::ByBuild(runs) => return (runs.clone(), runs, None),
            Told::ByNames { among, why } => (among, why),
        };
        let runs_named = |name| {
            let test = RustTest::new(name, t.sets_at.is_some(), items.test_names());
            test.cases(among.iter().copied(), |case: &Case| &case.name)
        };
        let of_it: Vec<&Case> = names.into_iter().flat_map(runs_named).collect();
        let own = if names_sure { of_it.clone() } else { vec![] };
        (of_it, own, why)
    }
}

/// The builds whose tests the reports hold, by the lists of the tests each has (built_tests), made when a test first
/// needs one and within one budget, gate.toml's `budgets.test-list`: for the reports of its `[[test]]` commands, those
/// the commands' `list` keys give; for those `--tests` names, that of each workspace built with its default features.
struct ReportedBuilds<'s> {
    sources: &'s Sources<'s>,
    by_commands: bool,
    /// Started when the first list is made.
    budget: Option<Budget>,
    /// The commands' lists as one, or why there is none, a clause, once made.
    commands: Option<Result<BuiltTests, String>>,
    /// The list of each workspace asked for, by its root, or why there is none, a clause.
    workspaces: HashMap<PathBuf, Result<BuiltTests, String>>,
}

impl<'s> ReportedBuilds<'s> {
    fn of(sources: &'s Sources<'s>, by_commands: bool) -> ReportedBuilds<'s> {
        ReportedBuilds { sources, by_commands, budget: None, commands: None, workspaces: HashMap::new() }
    }

    /// Those of `cases` that are runs of `test`, whose package is in the directory `package`, from the tree's top, and
    /// which the reports may name by one of `names`. No list is made when names tell them: a case has one of `names`,
    /// or none is named below one. Names must tell them though they leave a doubt when no list can be had; when it
    /// lacks a case named below one of `names`, as it is then of another build than the reports are; and when the
    /// source does not say whose such a case is.
    fn runs<'c>(
        &mut self,
        package: &Path,
        test: &BesideModule,
        names: &HashSet<String>,
        cases: &[&'c Case],
    ) -> Told<'c> {
        let by_names = |why| Told::ByNames { among: cases.to_vec(), why };
        let is_below_it = |case: &&&Case| names.iter().any(|name| is_below(&case.name, name));
        let below: Vec<&Case> = cases.iter().filter(is_below_it).copied().collect();
        if below.is_empty() || cases.iter().any(|case| names.contains(&case.name)) {
            return by_names(None);
        }
        let built = match self.listed(package) {
            Ok(built) => built,
            Err(why) => return by_names(Some(why.clone())),
        };
        if let Some(why) = below.iter().find_map(|case| built.lacks(&case.name)) {
            return by_names(Some(why));
        }
        let candidates = built.candidates(test);
        let named: HashSet<String> = candidates.tests.iter().map(|test| test.case()).collect();
        let reported = |cases: &[&'c Case]| -> Vec<&'c Case> {
            cases.iter().copied().filter(|case| named.contains(&case.name)).collect()
        };
        if candidates.by_place {
            // A macro may name the runs it writes in the test anything, not only below the test's name.
            return Told::ByBuild(reported(cases));
        }
        let unplaced = reported(&below);
        match unplaced.first() {
            Some(case) => {
                let why = format!("the built `{}` is written neither in a test nor in a module of its name", case.name);
                Told::ByNames { among: unplaced, why: Some(why) }
            }
            None => Told::ByBuild(vec![]),
        }
    }

    /// The tests of the build that ran those of the package in the directory `package`, from the tree's top.
    fn listed(&mut self, package: &Path) -> &Result<BuiltTests, String> {
        let settings = &self.sources.change.settings;
        let budget = self.budget.get_or_insert_with(|| Budget::starting_now(settings.test_list_budget)).clone();
        if self.by_commands {
            let sources = self.sources;
            return self.commands.get_or_insert_with(|| listed_by_commands(sources, &budget));
        }
        let dir = self.sources.change.root.join(package);
        // A package whose workspace cannot be told is keyed by its own directory.
        let (workspace, unknown) = match workspace_root(&dir, &budget) {
            Ok(root) => (root, None),
            Err(why) => (dir, Some(why)),
        };
        let sources = self.sources;
        self.workspaces.entry(workspace).or_insert_with_key(|workspace| match unknown {
            Some(why) => Err(why),
            None => listed_in_workspace(sources, workspace, &budget),
        })
    }
}

/// The tests of the builds that gate.toml's `[[test]]` commands ran, as their `list` keys list them, within `budget`.
/// Errs, a clause, when no command has the key or one's list cannot be had.
fn listed_by_commands(sources: &Sources, budget: &Budget) -> Result<BuiltTests, String> {
    let change = sources.change;
    let lists: Vec<&Vec<String>> = change.settings.test_commands.iter().filter_map(|c| c.list.as_ref()).collect();
    if lists.is_empty() {
        return Err("no `[[test]]` command of gate.toml has a `list` key, which lists the tests of its build".into());
    }
    let mut out = BuiltTests::default();
    for list in lists {
        let argv: Vec<&OsStr> = list.iter().map(OsStr::new).collect();
        out.extend(BuiltTests::listed(&argv, &change.root, &[], budget)?);
    }
    Ok(out)
}

/// The tests of the Cargo workspace whose root directory is `workspace`, an absolute path, built where it is with its
/// default features, within `budget`, `--locked` when the gate judges its Cargo.lock (the rule of crate::clippy).
/// Errs as [`BuiltTests::listed`] does.
fn listed_in_workspace(sources: &Sources, workspace: &Path, budget: &Budget) -> Result<BuiltTests, String> {
    let mut argv = ["cargo", "nextest", "list", "--workspace", "--message-format", "json"].map(OsStr::new).to_vec();
    let lock = rel_path(&workspace.join("Cargo.lock"), &real_path(&sources.change.root));
    if sources.change.judged.iter().any(|path| path == lock.as_os_str()) {
        argv.push(OsStr::new("--locked"));
    }
    BuiltTests::listed(&argv, workspace, &[("CARGO_TERM_COLOR", OsStr::new("never"))], budget)
}

/// The name that a test or module of the path `path` from the crate root `crate_root` has in each target built from it,
/// as cargo-nextest names a test there: the target's binary id, `.`, and the path. None where the project's Cargo.toml
/// cannot be read, which nothing says, so `packages` must not be the one [`rust_cases`] notes unread manifests with: it
/// would then take the manifest for one named already when a changed test of the project comes.
fn names_in_targets(crate_root: &OsStr, path: &str, packages: &mut Packages) -> Vec<String> {
    let Some((dir, owner)) = packages.of(crate_root, &mut vec![]) else { return vec![] };
    let within = Path::new(crate_root).strip_prefix(dir).unwrap_or(Path::new(""));
    owner.binary_id(within).map(|binary| format!("{binary}.{path}")).into_iter().collect()
}

/// The names cargo-nextest gives the cases of the Rust test `t` in the targets that build its file, `places` being the
/// file's crate roots and its module path from each (lang_rust::modules), the file itself added as a crate root of
/// its own: the target's binary id, `.`, and the test's whole path in the target. A crate root no target of its
/// package is built from gives no name; one whose package's Cargo.toml cannot be read gives none and is pushed to
/// `unread`, once. Empty when a crate root is at a place Cargo looks for targets
/// (cargo_manifest::PackageManifest::looks_for_target_at) and none gives a name: Cargo builds the file in no target.
/// None when no crate root is at such a place, so the module tree may have missed the `mod` that builds the file.
fn rust_case_names(
    t: &ChangedTest,
    places: &[(OsString, Vec<String>)],
    packages: &mut Packages,
    unread: &mut Vec<UnreadManifest>,
) -> Option<HashSet<String>> {
    let mut out = HashSet::new();
    let mut looked_for = false;
    // Cargo builds a target's crate root as its own whatever `mod` declares it elsewhere, as a `tests/<stem>.rs`.
    let own = (t.path.clone(), vec![]);
    for (crate_root, module) in places.iter().chain([&own]) {
        let Some((dir, owner)) = packages.of(crate_root, unread) else { continue };
        let within = Path::new(crate_root).strip_prefix(dir).unwrap_or(Path::new(""));
        looked_for |= owner.looks_for_target_at(within);
        let Some(binary) = owner.binary_id(within) else { continue };
        let path: Vec<&str> = module.iter().map(String::as_str).chain([&t.name[..]]).collect();
        out.insert(format!("{binary}.{}", path.join("::")));
    }
    (looked_for || !out.is_empty()).then_some(out)
}

/// The Cargo packages of a tree's files, each manifest read once.
struct Packages<'r> {
    /// The tree's top.
    root: &'r Path,
    /// The package of each directory holding a Cargo.toml read so far, by its path from the top; None for one that
    /// names no package or cannot be read.
    read_in: HashMap<PathBuf, Option<Rc<PackageManifest>>>,
}

impl Packages<'_> {
    /// The package of the file at `file`, from the tree's top, with its directory: the nearest Cargo.toml above the
    /// file's. None when no Cargo.toml lies above it, or the nearest names no package or cannot be stat'ed, read or
    /// parsed, which is pushed to `unread`, once, as [`project`] and [`note_unstatable`] say.
    fn of<'f>(&mut self, file: &'f OsStr, unread: &mut Vec<UnreadManifest>) -> Option<(&'f Path, Rc<PackageManifest>)> {
        let root = self.root;
        let found = project_dir(root, file, "Cargo.toml");
        let dir = found.unwrap_or_else(|unstatable| {
            note_unstatable(unread, unstatable);
            None
        })?;
        let read = || Ok(PackageManifest::read(root, dir)?.map(Rc::new));
        Some((dir, project(&mut self.read_in, dir, "Cargo.toml", read, unread)?))
    }
}

/// [`changed_cases`]'s Go tests by `cases`, those not known to be pytest's or nextest's, pushing to `unread` each go.mod that cannot
/// be stat'ed or read.
fn go_cases<'s, 'c>(
    sources: &'s Sources,
    cases: &[&'c Case],
    unread: &mut Vec<UnreadManifest>,
) -> Vec<TestCases<'s, 'c>> {
    let root = &sources.change.root;
    let mut modules: HashMap<PathBuf, Option<String>> = HashMap::new();
    let (tests, _) = changed_tests(sources.change, &sources.go.files, |t| {
        !t.name.contains('/') && ["Test", "Fuzz"].iter().any(|prefix| t.name.starts_with(prefix))
    });
    let unbuilt = unbuilt_packages(cases);
    let mut out = vec![];
    for t in tests.into_iter().filter(|t| lang_go::among_tests(t.path.as_bytes())) {
        let dir = match project_dir(root, &t.path, GO_MANIFEST) {
            Ok(Some(dir)) => dir,
            Ok(None) => continue,
            Err(unstatable) => {
                note_unstatable(unread, unstatable);
                continue;
            }
        };
        let read = || {
            let go_mod = dir.join(GO_MANIFEST);
            let read = std::fs::read(root.join(&go_mod))
                .map_err(|e| format!("cannot read {}: {e}", crate::text::shown_path(go_mod.as_os_str())))?;
            Ok(go_module_path(&read).map(|m| String::from_utf8_lossy(&m).into_owned()))
        };
        let Some(module) = project(&mut modules, dir, GO_MANIFEST, read, unread) else { continue };
        // gotestsum names a case by its package's import path, a dot and the test's name, `/` and a subtest's after.
        // A package below the module's directory is the module's unless a go.mod nearer it makes it another's. One that
        // cannot be stat'ed does not, as the go tool goes on past it to the directory above; nor is it `unread` here,
        // as one above a changed test is met on that test's own turn.
        let of_module_dir = |within: &str| {
            let package = dir.join(within);
            package.ancestors().find(|above| file_at(root, &above.join(GO_MANIFEST)) == Ok(true)) == Some(dir)
        };
        // Another runner's case can open with the module's path too, as nextest's of a crate of the module's name.
        let is_of_module = |case: &Case| {
            let package = case.name.strip_prefix(&module).and_then(go_test_case_package);
            package.is_some_and(|p| p.is_empty() || p.strip_prefix('/').is_some_and(of_module_dir))
        };
        let of_module: Vec<&Case> = cases.iter().copied().filter(|case| is_of_module(case)).collect();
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
        let platforms = platforms_of(of_module.iter().copied());
        let test = format!("{import}.{}", t.name);
        let of_it: Vec<&Case> = of_module
            .into_iter()
            .filter(|case| case.name == test || case.name.starts_with(&format!("{test}/")))
            .collect();
        let model = model_of(&sources.go.files, &t.path, |m| m.line == t.line);
        // An import path and a name are one test's alone; the other cases are its subtests'.
        out.push(TestCases { test: t, own: of_it.clone(), cases: of_it, platforms, model, by_names: None });
    }
    out
}

/// The import paths of the Go packages whose tests did not build or load by a case of `cases`, leaving out each of
/// which some case of a test ran, as one of another `[[test]]` command that built the package with other build tags:
/// no test of a package in the set can have a case. Such a package's case is gotestsum's failing `TestMain`, without a
/// classname, whose detail is go test's line that gotest::unbuilt_package reads.
fn unbuilt_packages<'c>(cases: &[&'c Case]) -> HashSet<&'c str> {
    let ran: HashSet<&str> = cases.iter().filter_map(|case| go_test_case_package(&case.name)).collect();
    let unbuilt = cases.iter().filter(|case| case.name == "TestMain" && case.outcome == Outcome::Failed);
    let packages = unbuilt.flat_map(|case| case.detail.lines().filter_map(unbuilt_package));
    packages.filter(|package| !ran.contains(package)).collect()
}

/// What precedes the test's name in `name`, a gotestsum case's name or what follows a module's path in one: up to the
/// first `.` that a Go test's name follows, a `Test`, `Fuzz`, `Example` or `Benchmark` and more letters, digits or `_`
/// up to the end or a subtest's `/`; so the package's import path, or what of it follows the module's. None when no
/// such `.` is there, as in cargo-nextest's `calc.tests::add`, or a `::` precedes it, which no import path holds, as in
/// its `calc::cli.TestAdd`. By its name alone, nextest's case of a function named as a Go test at the root of a
/// library, `calc.TestAdd`, is one of a Go package `calc`. A directory a dot and such a name open, as `x.Testdata`, is
/// cut there.
fn go_test_case_package(name: &str) -> Option<&str> {
    let opens_test = |k: usize| {
        let test = name[k + 1..].split('/').next().unwrap_or("");
        ["Test", "Fuzz", "Example", "Benchmark"].iter().any(|p| test.starts_with(p))
            && test.chars().all(|c| c.is_alphanumeric() || c == '_')
    };
    let package = name.match_indices('.').map(|(k, _)| k).find(|&k| opens_test(k)).map(|k| &name[..k]);
    package.filter(|p| !p.contains("::"))
}
