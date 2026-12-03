//! The never-ran check: the tests a change adds or edits that the JUnit reports the gate read show never ran, as no
//! report lists them or every case of them was skipped. Such a test passes the gate though it judged nothing.

use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use checks::ChangedFile;
use model::{SourceFile, Test, WeakeningKind};

use crate::changed_tests::changed_tests;
use crate::copies::sort_by_place;
use crate::junit::{nextest_case, Case, Outcome};
use crate::pytest;
use crate::report::Finding;
use crate::sources::{go_module_path, project_dir, Sources, GO_MANIFEST};

/// The never-ran check's findings on the tests `sources` adds or edits, judged by `cases`, every case of the JUnit
/// reports the gate read; by path and line. A finding's rule is the check's name and its own, as "never-ran
/// unreported", and its severity says whether it fails the gate:
///
/// - `unreported`, "error": no case of `cases` is the test, though some are cases of its language's tests in its
///   project: a Python test file of the tree, a Rust test of its Cargo package, a Go test of its module. Its file is
///   not collected or not built, or no command runs it. A Go function in a `_test.go` file named as a test, `TestX`
///   or `FuzzX`, whose signature go test does not take is one too, whatever the reports hold.
/// - `skipped`, "warning": every case of the test that `cases` holds was skipped, the skip's reason quoted; or none is
///   the test, but a skip or a platform-only cfg or build constraint in its file turns it off
///   (model::SourceFile::weakenings: one in the test's lines; or one outside every test and function, which turns off
///   the tests of the innermost test group holding it, as a class's decorator or a module's `#[cfg]`, or, held by no
///   group, the whole file's), or, in Go, its file's platform suffix. A skip can be meant, as for a test that needs a
///   network.
///
/// The changed tests are those flaky-tests and passes-at-base run: Python's as pytest::changed_tests gives them, of
/// those pytest collects by its default names (`test*` functions, `test*` methods of `Test*` classes); Rust's and
/// Go's as changed_tests::changed_tests does, Go's `TestX` and `FuzzX` (an `ExampleX` runs only with an output
/// comment). A test is matched to a case by its names alone: Python's by its module path dotted and its qualified
/// name, as the last parts of pytest's classname and name, a parametrized test by each of its parameter sets and a
/// module skipped whole by its module; Rust's by its package's name as the binary id's first part and its path in
/// its file as the last parts of the case's name; Go's by its package's import path and its name, a subtest
/// counting for its test. Two tests whose files share a name in Python, or that share a path in their files in one
/// Rust package, can be taken for each other, which lets a test pass unreported but never fails one that ran.
///
/// A Cargo.toml or go.mod of a changed Rust or Go test's project that cannot be read, or a Cargo.toml parsed, leaves
/// that project's tests unjudged, and is a `not-run` finding, a "warning", at the manifest.
pub fn never_ran(sources: &Sources, cases: &[Case]) -> Vec<Finding> {
    let mut out = python_findings(sources, cases);
    out.extend(rust_findings(sources, cases));
    out.extend(go_findings(sources, cases));
    sort_by_place(&mut out);
    out
}

/// The finding on the test `name`, at `line` of `path`, whose cases are `of_it`; `off` what in its file turns it off,
/// if anything, as a noun phrase such as "the skip on line 4", and `why` the clause saying how a test of its language
/// comes to be unreported. None when a case of it ran.
fn judge(path: &OsStr, line: u32, name: &str, of_it: &[&Case], off: Option<&str>, why: &str) -> Option<Finding> {
    let (rule, severity, message) = if of_it.is_empty() {
        match off {
            Some(off) => (
                "skipped",
                "warning",
                format!("No JUnit report lists `{name}`, which {off} turns off, so it judged nothing."),
            ),
            None => (
                "unreported",
                "error",
                format!("No JUnit report the gate read lists `{name}`, so it never ran: {why}."),
            ),
        }
    } else if of_it.iter().all(|case| case.outcome == Outcome::Skipped) {
        let reason = of_it.iter().map(|case| case.detail.lines().next().unwrap_or("").trim()).find(|r| !r.is_empty());
        let reason = reason.map_or(String::new(), |r| format!(" ({r})"));
        let each = if of_it.len() > 1 { format!(" in each of its {} cases", of_it.len()) } else { String::new() };
        ("skipped", "warning", format!("`{name}` ran skipped{each}{reason}, so it judged nothing."))
    } else {
        return None;
    };
    Some(check_finding(path, line, rule, severity, message))
}

/// The never-ran finding at `line` of `path`, of the check's own `rule` and `severity`, "error" or "warning".
fn check_finding(path: &OsStr, line: u32, rule: &str, severity: &str, message: String) -> Finding {
    let rule = format!("never-ran {rule}");
    Finding { path: Some(path.to_os_string()), line: Some(line), severity: severity.into(), rule, message }
}

/// What in `source` turns `test` off, as a noun phrase naming its kind and first line, "the skip on line 4": a skip or
/// platform-only weakening in its lines, or in none of the file's tests' or functions' lines, so of the class or module
/// that holds it most closely, as a decorator of a class or a module's `#[cfg]`, when that holds `test`, else of the
/// whole file, as a `pytestmark` or a `//go:build`. One in a helper or a fixture turns off only the tests that call it,
/// which the model does not tell, so it turns off none.
fn turned_off(source: &SourceFile, test: &Test) -> Option<String> {
    let turns_off = |kind: WeakeningKind| matches!(kind, WeakeningKind::Skip | WeakeningKind::PlatformOnly);
    let in_code = |first: u32| {
        source.tests.iter().any(|t| t.lines.holds(first)) || source.functions.iter().any(|f| f.lines.holds(first))
    };
    let covers_test = |first: u32| {
        let groups = source.test_groups.iter().filter(|g| g.lines.holds(first));
        groups.min_by_key(|g| g.lines.last - g.lines.first).is_none_or(|g| g.lines.holds(test.line))
    };
    source
        .weakenings
        .iter()
        .filter(|w| turns_off(w.kind))
        .find(|w| test.lines.holds(w.lines.first) || (!in_code(w.lines.first) && covers_test(w.lines.first)))
        .map(|w| {
            let what = if w.kind == WeakeningKind::Skip { "skip" } else { "platform-only cfg or build constraint" };
            format!("the {what} on line {}", w.lines.first)
        })
}

/// The name of the project in the directory `dir`, from the tree's top, as `read` gives it from its manifest
/// `manifest`, None when it names none; kept in `names`, so `read` runs once per directory. When `read` errs, with a
/// clause such as "cannot read …", the project is not judged: None, and a `not-run` finding at the manifest pushed
/// to `out`, once.
fn project_name(
    names: &mut HashMap<PathBuf, Option<String>>,
    dir: &Path,
    manifest: &str,
    read: impl FnOnce() -> Result<Option<String>, String>,
    out: &mut Vec<Finding>,
) -> Option<String> {
    if let Some(name) = names.get(dir) {
        return name.clone();
    }
    let name = read().unwrap_or_else(|e| {
        let message = format!("{e}, so the changed tests of its project were not judged.");
        let path = dir.join(manifest).into_os_string();
        let rule = "never-ran not-run".to_string();
        out.push(Finding { path: Some(path), line: None, severity: "warning".into(), rule, message });
        None
    });
    names.insert(dir.to_path_buf(), name.clone());
    name
}

/// The model of the working tree's side of the file at `path` among `files`, when its front end could read it.
fn source_now<'f>(files: &'f [ChangedFile], path: &OsStr) -> Option<&'f SourceFile> {
    let after = files.iter().filter_map(|f| f.after.as_ref()).find(|a| a.path == path)?;
    after.source.as_ref().ok()
}

/// [`never_ran`]'s findings on the Python tests of `sources`.
fn python_findings(sources: &Sources, cases: &[Case]) -> Vec<Finding> {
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
        let of_it: Vec<&Case> = pytest_cases
            .iter()
            .filter(|(case, _)| ends(&test, case) || ends(&module, case))
            .map(|(_, case)| *case)
            .collect();
        let source = source_now(&sources.python.files, &path);
        let off = source.and_then(|s| s.tests.iter().find(|t| t.name == name).and_then(|t| turned_off(s, t)));
        let why = "pytest does not collect its file or its class, or no test command runs it";
        out.extend(judge(&path, line, &name, &of_it, off.as_deref(), why));
    }
    out
}

/// The cases of `cases` that are pytest's, each with its test's dotted name without parameters: those that hold no
/// Rust or Go path and open with the last parts of the module path of a Python test file of `sources`' tree, one
/// pytest collects by its default names or one of `changed_files`. Not of any Python file: cargo-nextest's
/// `calc.adds` would pass for a case of a `calc.py`.
fn pytest_cases<'c>(sources: &Sources, changed_files: &HashSet<&OsStr>, cases: &'c [Case]) -> Vec<(&'c str, &'c Case)> {
    let test_file = |p: &OsStr| {
        let name = Path::new(p).file_name().map_or(&b""[..], |n| n.as_bytes());
        (name.starts_with(b"test_") && name.ends_with(b".py")) || name.ends_with(b"_test.py")
    };
    let mut module_ends: HashSet<String> = HashSet::new();
    for path in
        sources.change.judged.iter().filter(|p| test_file(p.as_os_str()) || changed_files.contains(p.as_os_str()))
    {
        let module = pytest::junit_case(path);
        let mut end = module.as_str();
        loop {
            module_ends.insert(end.to_string());
            match end.split_once('.') {
                Some((_, rest)) => end = rest,
                None => break,
            }
        }
    }
    cases
        .iter()
        .map(|case| (case.name.split('[').next().unwrap_or(""), case))
        .filter(|(name, _)| !name.contains("::") && !name.contains('/'))
        .filter(|(name, _)| {
            name.match_indices('.').any(|(k, _)| module_ends.contains(&name[..k])) || module_ends.contains(*name)
        })
        .collect()
}

/// [`never_ran`]'s findings on the Rust tests of `sources`.
fn rust_findings(sources: &Sources, cases: &[Case]) -> Vec<Finding> {
    let (tests, _) = changed_tests(sources.change, &sources.rust.files, |_| true);
    let root = &sources.change.root;
    let mut packages: HashMap<PathBuf, Option<String>> = HashMap::new();
    let mut out = vec![];
    for t in tests {
        let Some(dir) = project_dir(&t.path, "Cargo.toml", |manifest| root.join(manifest).is_file()) else { continue };
        let read = || package_name(root, dir);
        let Some(package) = project_name(&mut packages, dir, "Cargo.toml", read, &mut out) else { continue };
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
        let source = source_now(&sources.rust.files, &t.path);
        let off = source.and_then(|s| s.tests.iter().find(|m| m.line == t.line).and_then(|m| turned_off(s, m)));
        let why = "its module is not declared, its target is not built, or no test command runs it";
        out.extend(judge(&t.path, t.line, &t.name, &of_it, off.as_deref(), why));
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

/// [`never_ran`]'s findings on the Go tests of `sources`.
fn go_findings(sources: &Sources, cases: &[Case]) -> Vec<Finding> {
    let root = &sources.change.root;
    let holds_go_mod = |manifest: &Path| root.join(manifest).is_file();
    let mut modules: HashMap<PathBuf, Option<String>> = HashMap::new();
    let mut out = misnamed_go_tests(&sources.go.files);
    let (tests, _) = changed_tests(sources.change, &sources.go.files, |t| {
        !t.name.contains('/') && ["Test", "Fuzz"].iter().any(|prefix| t.name.starts_with(prefix))
    });
    for t in tests.into_iter().filter(|t| lang_go::among_tests(t.path.as_bytes())) {
        let Some(dir) = project_dir(&t.path, GO_MANIFEST, holds_go_mod) else { continue };
        let read = || {
            let go_mod = dir.join(GO_MANIFEST);
            let read = std::fs::read(root.join(&go_mod))
                .map_err(|e| format!("cannot read {}: {e}", crate::text::shown_path(go_mod.as_os_str())))?;
            Ok(go_module_path(&read).map(|m| String::from_utf8_lossy(&m).into_owned()))
        };
        let Some(module) = project_name(&mut modules, dir, GO_MANIFEST, read, &mut out) else { continue };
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
        let test = format!("{import}.{}", t.name);
        let of_it: Vec<&Case> = of_module
            .into_iter()
            .filter(|case| case.name == test || case.name.starts_with(&format!("{test}/")))
            .collect();
        let source = source_now(&sources.go.files, &t.path);
        let suffix = lang_go::narrowing_platform_suffix(None, t.path.as_bytes());
        let off = source.and_then(|s| s.tests.iter().find(|m| m.line == t.line).and_then(|m| turned_off(s, m)));
        let off = off.or(suffix.map(|s| format!("its name's `{s}_test.go`")));
        let why = "its file does not build on this platform, or no test command runs its package";
        out.extend(judge(&t.path, t.line, &t.name, &of_it, off.as_deref(), why));
    }
    out
}

/// The package directory, from its module's, of `rest`, what follows a module's path and `/` in a gotestsum case
/// (`sub/x.y.TestAdd/one` → `sub/x.y`): up to the first `.` that a `Test`, `Fuzz` or `Example` follows, as a test's
/// name opens, else to the first `.`. A directory a dot and one of those open, as `x.Testdata`, is cut there.
fn go_case_package(rest: &str) -> &str {
    let opens_test = |k: usize| ["Test", "Fuzz", "Example"].iter().any(|p| rest[k + 1..].starts_with(p));
    let k = rest.match_indices('.').map(|(k, _)| k).find(|&k| opens_test(k));
    let k = k.or_else(|| rest.find('.'));
    k.map_or(rest, |k| &rest[..k])
}

/// The `unreported` findings on the functions of the `_test.go` files among `files` that the change added lines to,
/// named as tests go test runs, `TestX` or `FuzzX`, but which its front end does not take as tests for their
/// signature, as `func TestX(t testing.T)`: go test never runs them. `TestMain` is no test but the package's entry
/// point, which go test runs.
fn misnamed_go_tests(files: &[ChangedFile]) -> Vec<Finding> {
    let named_as_test = |name: &str| {
        name != "TestMain"
            && ["Test", "Fuzz"]
                .iter()
                .any(|prefix| name.strip_prefix(prefix).is_some_and(|rest| !rest.starts_with(char::is_lowercase)))
    };
    let mut out = vec![];
    for file in files {
        let Some(after) = file.after.as_ref().filter(|a| lang_go::among_tests(a.path.as_bytes())) else { continue };
        let Ok(source) = &after.source else { continue };
        for f in &source.functions {
            let touched = file.added.iter().any(|&n| f.lines.holds(n));
            if touched
                && !f.name.contains('.')
                && named_as_test(&f.name)
                && !source.tests.iter().any(|t| t.line == f.line)
            {
                let message = format!(
                    "`{}` is named as a test, but go test does not run it: a test's one parameter is a `*testing.T`, a \
                     fuzz test's a `*testing.F`, and it returns nothing.",
                    f.name
                );
                out.push(check_finding(&after.path, f.line, "unreported", "error", message));
            }
        }
    }
    out
}
