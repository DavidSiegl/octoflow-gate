//! The tests a change adds or edits, each with the cases of the JUnit reports the gate read that ran it: what the
//! never-ran and slow-tests checks judge.

use std::collections::{HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use checks::ChangedFile;
use model::{Platform, SourceFile, Test};

use crate::cargo_manifest::PackageManifest;
use crate::changed_tests::{changed_tests, ChangedTest};
use crate::gotest::unbuilt_package;
use crate::junit::{nextest_case, Case, Outcome, Writer};
use crate::pytest;
use crate::rust_test::RustTest;
use crate::sources::{go_module_path, project_dir, python_test, Sources, GO_MANIFEST};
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
    /// cases are matched by the end of their path alone ([`changed_cases`]); all for another Rust test, whose cases
    /// name its target and its whole path there, and for Go, whose cases name the test's package by its import path.
    /// Unseen: the cases of a Rust test of the same path and target in another Cargo project of the tree whose package
    /// has the same name, too rare to tell apart.
    pub own: Vec<&'c Case>,
    /// The platforms that ran the test's project, each once: those of what wrote the reports (junit::Writer::platform)
    /// that hold a case of its language's tests there, whether or not one is the test. Never empty; None among them is
    /// a platform the gate cannot tell.
    pub platforms: Vec<Option<Platform>>,
    /// The working tree's model of the test's file and of the test in it, when its front end could read the file.
    pub model: Option<(&'s SourceFile, &'s Test)>,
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
/// module tree missed a `mod` to, and may still be built: its tests are matched by their package and the end of
/// their path, as `tests::adds` ends `calc::tests::adds`, which leaves [`TestCases::own`] empty. Two tests whose
/// files share a name in Python, two Rust tests of one path and target in two Cargo projects of the tree whose
/// packages share a name, or one Rust test in such a file and another whose path ends as its own, can be taken for
/// each other.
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
        rust: rust_cases(sources, &not_pytests, &mut unread_manifests)?,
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
    unread: &mut Vec<(PathBuf, String)>,
) -> Option<T> {
    if let Some(project) = read_in.get(dir) {
        return project.clone();
    }
    let project = read().unwrap_or_else(|e| {
        unread.push((dir.join(manifest), e));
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
    let pytest_cases = pytest_cases(sources, &changed_files, cases);
    if pytest_cases.is_empty() {
        return Ok(vec![]);
    }
    let platforms = platforms_of(pytest_cases.iter().map(|c| c.case));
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
                none => none.insert(PythonTree::of(&sources.tree_now(b".py")?)),
            };
            let class = classes.rsplit('.').next().unwrap_or(classes);
            let inherited: Vec<String> =
                inheriting(&tree.classes, &path, class, method).iter().map(|sub| format!("{sub}.{method}")).collect();
            of_it = pytest_cases.iter().filter(|c| inherited.iter().any(|test| ends(c.name, test))).collect();
            own = of_it.iter().copied().filter(|case| tree.surely_ran(case.name, &path, classes)).collect();
        }
        let model = model_of(&sources.python.files, &path, |t| t.name == name);
        let [cases, own] = [of_it, own].map(|of| of.into_iter().map(|c| c.case).collect());
        let test = ChangedTest { path, name, line, parametrized: false };
        out.push(TestCases { test, cases, own, platforms: platforms.clone(), model });
    }
    Ok(out)
}

/// Whether the dotted name `whole` is `part` or ends with it, whole parts of it.
fn ends(whole: &str, part: &str) -> bool {
    whole == part || whole.ends_with(&format!(".{part}"))
}

/// The Python files of a tree, by what a pytest case can be told to have run.
struct PythonTree {
    /// Each file's path from the tree's top, and its dotted module path from there.
    files: Vec<(OsString, String)>,
    classes: Vec<lang_python::Class>,
}

impl PythonTree {
    /// The tree of `files`, every Python file of one as (path from its top, bytes).
    fn of(files: &[(OsString, Vec<u8>)]) -> PythonTree {
        let classes = lang_python::classes(files);
        PythonTree { files: files.iter().map(|(path, _)| (path.clone(), pytest::junit_case(path))).collect(), classes }
    }

    /// Whether what ran in the pytest case of the dotted name `case` is surely a def in the class `class`, by its
    /// qualified name, of the file at `path`: whether the one reading of the case the tree leaves
    /// ([`PythonTree::sole_reading`]) is a class of the module itself that runs that def ([`lang_python::Class::runs`]).
    fn surely_ran(&self, case: &str, path: &OsStr, class: &str) -> bool {
        let Some((file, named)) = self.sole_reading(case) else { return false };
        let Some((sub, method)) = named.split_once('.') else { return false };
        let is_it = |def: &usize| self.classes[*def].file == path && self.classes[*def].name == class;
        let mut named_so = self.classes.iter().filter(|c| c.file == file && c.name == sub);
        named_so.any(|c| c.runs.get(method).is_some_and(is_it))
    }

    /// The file `case`, the dotted name of a pytest case, is of, and what it names there, dotted; None when that can be
    /// no file of the tree, or can be told in more than one way. The case may open with the last parts of a file's
    /// module path, as where pytest ran below the tree's top, or with the whole of it after directories above that
    /// top, so that `b.test_x.TestA.test_f` may be of `a/b/test_x.py`, `b/test_x.py` or `test_x.py`.
    fn sole_reading<'a>(&'a self, case: &'a str) -> Option<(&'a OsStr, &'a str)> {
        let mut readings = self.files.iter().flat_map(|(file, module)| {
            let splits = case.match_indices('.').map(|(k, _)| (&case[..k], &case[k + 1..]));
            let fits = splits.filter(|(start, _)| ends(module, start) || ends(start, module));
            fits.map(|(_, named)| (file.as_os_str(), named))
        });
        let first = readings.next()?;
        readings.next().is_none().then_some(first)
    }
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

/// The cases of `cases` that are pytest's, by what wrote their report (junit::Writer), none of them holding a Rust or
/// Go path (`::`, `/`), which no pytest case does: every other case of a `[[test]]` command gate.toml marks as pytest's
/// or of a suite of pytest's name, none of another command's or of nextest's, and of a report whose writer is unknown,
/// those that open with the last parts of the module path of a test file of `sources`' tree that pytest collects by its
/// default names ([`module_ends`]). That guess takes no Python file, nor any file `test-files.python` names, as a
/// helper under `tests/`: cargo-nextest's `calc.adds` would pass for a case of a `calc.py`. `changed_files` are the
/// paths of the changed tests' files.
fn pytest_cases<'c>(sources: &Sources, changed_files: &HashSet<&OsStr>, cases: &'c [Case]) -> Vec<PytestCase<'c>> {
    let module_ends = module_ends(sources, changed_files);
    let mut out = vec![];
    for case in cases {
        let name = case.name.split('[').next().unwrap_or("");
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

/// [`changed_cases`]'s Rust tests by `cases`, those not known to be pytest's, pushing to `unread` each Cargo.toml that
/// cannot be read or parsed. Errs when one of the working tree's `.rs` files cannot be read.
fn rust_cases<'s, 'c>(
    sources: &'s Sources,
    cases: &[&'c Case],
    unread: &mut Vec<(PathBuf, String)>,
) -> Result<Vec<TestCases<'s, 'c>>, Unjudged> {
    let (tests, _) = changed_tests(sources.change, &sources.rust.files, |_| true);
    if tests.is_empty() {
        return Ok(vec![]);
    }
    let now = sources.tree_now(b".rs")?;
    let modules = lang_rust::modules(&now);
    let mut packages = Packages { root: &sources.change.root, read_in: HashMap::new() };
    // The tree's tests, as [`test_case_names`] gives them, which only a parametrized test is told from.
    let parametrized = tests.iter().any(|t| t.parametrized);
    let test_names = if parametrized { test_case_names(&now, &sources.change.root) } else { vec![] };
    let mut out = vec![];
    for t in tests {
        let Some((_, package)) = packages.of(&t.path, unread) else { continue };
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
        let runs = |name| RustTest::new(name, t.parametrized, &test_names).cases(cases.iter().copied(), |c| &c.name);
        let of_it: Vec<&Case> = names.into_iter().flat_map(runs).collect();
        let own = if whole_path { of_it.clone() } else { vec![] };
        let model = model_of(&sources.rust.files, &t.path, |m| m.line == t.line);
        out.push(TestCases { test: t, cases: of_it, own, platforms, model });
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

/// The name of each test `files`, the `.rs` files of the tree whose top is `root`, hold (lang_rust::test_fns), in each
/// target built from its crate root, as cargo-nextest names it there: the target's binary id, `.`, and its path. A
/// project whose Cargo.toml cannot be read gives none.
fn test_case_names(files: &[(OsString, Vec<u8>)], root: &Path) -> Vec<String> {
    // Not [`rust_cases`]' own: a manifest that fails here may be of a project with no changed test, and one noted there
    // as read would not be named when a changed test of its project comes.
    let mut packages = Packages { root, read_in: HashMap::new() };
    let mut out = vec![];
    for (crate_root, test) in lang_rust::test_fns(files) {
        let Some((dir, owner)) = packages.of(&crate_root, &mut vec![]) else { continue };
        let within = Path::new(&crate_root).strip_prefix(dir).unwrap_or(Path::new(""));
        out.extend(owner.binary_id(within).map(|binary| format!("{binary}.{test}")));
    }
    out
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
    unread: &mut Vec<(PathBuf, String)>,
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
    /// file's. None when no Cargo.toml lies above it, or the nearest names no package or cannot be read or parsed,
    /// which is pushed to `unread`, once, as [`project`] says.
    fn of<'f>(
        &mut self,
        file: &'f OsStr,
        unread: &mut Vec<(PathBuf, String)>,
    ) -> Option<(&'f Path, Rc<PackageManifest>)> {
        let root = self.root;
        let dir = project_dir(file, "Cargo.toml", |manifest| root.join(manifest).is_file())?;
        let read = || Ok(PackageManifest::read(root, dir)?.map(Rc::new));
        Some((dir, project(&mut self.read_in, dir, "Cargo.toml", read, unread)?))
    }
}

/// [`changed_cases`]'s Go tests by `cases`, those not known to be pytest's or nextest's, pushing to `unread` each go.mod that cannot
/// be read.
fn go_cases<'s, 'c>(
    sources: &'s Sources,
    cases: &[&'c Case],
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
        let Some(module) = project(&mut modules, dir, GO_MANIFEST, read, unread) else { continue };
        // gotestsum names a case by its package's import path, a dot and the test's name, `/` and a subtest's after.
        // A package below the module's directory is the module's unless a go.mod nearer it makes it another's.
        let of_module_dir = |within: &str| {
            let file = dir.join(within).join("x_test.go");
            project_dir(file.as_os_str(), GO_MANIFEST, holds_go_mod) == Some(dir)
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
        out.push(TestCases { test: t, own: of_it.clone(), cases: of_it, platforms, model });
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
