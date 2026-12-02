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
use crate::junit::Outcome;
use crate::pytest;
use crate::report::Finding;
use crate::sources::{go_module_path, project_dir, Sources, GO_MANIFEST};
use crate::test_commands::Case;

/// The never-ran check's findings on the tests `sources` adds or edits, judged by `cases`, every case of the JUnit
/// reports the gate read; by path and line. A finding's rule is the check's name and its own, as "never-ran
/// unreported", and its severity says whether it fails the gate:
///
/// - `unreported`, "error": no case of `cases` is the test, though some are cases of its language's tests in its
///   project: a Python test file of the tree, a Rust test of its Cargo package, a Go test of its module. Its file is
///   not collected or not built, or no command runs it. A Go function in a `_test.go` file named as a test, `TestX`
///   or `FuzzX`, whose signature go test does not take is one too, whatever the reports hold.
/// - `skipped`, "warning": every case of the test that `cases` holds was skipped, the skip's reason quoted; or none
///   is the test, but a skip or a platform-only cfg or build constraint in its file turns it off
///   (model::SourceFile::weakenings, in the test's lines or outside every test), or, in Go, its file's platform
///   suffix. A skip can be meant, as for a test that needs a network.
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
pub fn never_ran(sources: &Sources, cases: &[Case]) -> Vec<Finding> {
    let mut out = python_findings(sources, cases);
    out.extend(rust_findings(sources, cases));
    out.extend(go_findings(sources, cases));
    sort_by_place(&mut out);
    out
}

/// The finding on the test `name`, at `line` of `path`, whose cases are `of_it`; `off` the code in its file that turns
/// it off, if any, and `why` the clause saying how a test of its language comes to be unreported. None when a case
/// of it ran.
fn judge(path: &OsStr, line: u32, name: &str, of_it: &[&Case], off: Option<&str>, why: &str) -> Option<Finding> {
    let (rule, severity, message) = if of_it.is_empty() {
        match off {
            Some(code) => (
                "skipped",
                "warning",
                format!("No JUnit report lists `{name}`, which `{code}` turns off, so it judged nothing."),
            ),
            None => (
                "unreported",
                "error",
                format!("No JUnit report the gate read lists `{name}`, so it never ran: {why}."),
            ),
        }
    } else if of_it.iter().all(|(_, outcome, _)| *outcome == Outcome::Skipped) {
        let reason = of_it.iter().map(|(_, _, why)| why.lines().next().unwrap_or("").trim()).find(|r| !r.is_empty());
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

/// The code of `source` that turns `test` off, as a test of it: a skip or platform-only weakening in its lines, or in
/// none of the file's tests' lines, as a whole file's.
fn turned_off<'s>(source: &'s SourceFile, test: &Test) -> Option<&'s str> {
    let turns_off = |kind: WeakeningKind| matches!(kind, WeakeningKind::Skip | WeakeningKind::PlatformOnly);
    let in_test = |first: u32, t: &Test| t.lines.holds(first);
    source
        .weakenings
        .iter()
        .filter(|w| turns_off(w.kind))
        .find(|w| in_test(w.lines.first, test) || !source.tests.iter().any(|t| in_test(w.lines.first, t)))
        .map(|w| w.code.as_str())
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
    // The cases of pytest's, by their tests' dotted names without parameters: those that hold no Rust or Go path and
    // open with the last parts of a Python file's module path in the tree.
    let mut module_ends: HashSet<String> = HashSet::new();
    for path in sources.change.judged.iter().filter(|p| p.as_bytes().ends_with(b".py")) {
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
    let pytest_cases: Vec<(&str, &Case)> = cases
        .iter()
        .map(|case| (case.0.split('[').next().unwrap_or(""), case))
        .filter(|(name, _)| !name.contains("::") && !name.contains('/'))
        .filter(|(name, _)| {
            name.match_indices('.').any(|(k, _)| module_ends.contains(&name[..k])) || module_ends.contains(*name)
        })
        .collect();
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
        out.extend(judge(&path, line, &name, &of_it, off, why));
    }
    out
}

/// [`never_ran`]'s findings on the Rust tests of `sources`.
fn rust_findings(sources: &Sources, cases: &[Case]) -> Vec<Finding> {
    let (tests, _) = changed_tests(sources.change, &sources.rust.files, |_| true);
    let root = &sources.change.root;
    let mut packages: HashMap<PathBuf, Option<String>> = HashMap::new();
    let mut out = vec![];
    for t in tests {
        let Some(dir) = project_dir(&t.path, "Cargo.toml", |manifest| root.join(manifest).is_file()) else { continue };
        let package = packages.entry(dir.to_path_buf()).or_insert_with(|| package_name(&root.join(dir))).clone();
        let Some(package) = package else { continue };
        // nextest names a case by its binary id, the package's name and `::<target>` for a target but the library,
        // then a dot and the test's path in its target.
        let of_package: Vec<&Case> = cases
            .iter()
            .filter(|(case, _, _)| {
                case.starts_with(&format!("{package}.")) || case.starts_with(&format!("{package}::"))
            })
            .collect();
        if of_package.is_empty() {
            continue;
        }
        let of_it: Vec<&Case> = of_package
            .into_iter()
            .filter(|(case, _, _)| case.ends_with(&format!(".{}", t.name)) || case.ends_with(&format!("::{}", t.name)))
            .collect();
        let source = source_now(&sources.rust.files, &t.path);
        let off = source.and_then(|s| s.tests.iter().find(|m| m.line == t.line).and_then(|m| turned_off(s, m)));
        let why = "its module is not declared, its target is not built, or no test command runs it";
        out.extend(judge(&t.path, t.line, &t.name, &of_it, off, why));
    }
    out
}

/// The `[package]` name of the Cargo.toml in the directory `dir`; None when it has none, as a workspace's own
/// manifest, or cannot be read or parsed, when cargo-nextest names no test by it.
fn package_name(dir: &Path) -> Option<String> {
    let manifest: toml::Table = std::fs::read_to_string(dir.join("Cargo.toml")).ok()?.parse().ok()?;
    manifest.get("package")?.get("name")?.as_str().map(String::from)
}

/// [`never_ran`]'s findings on the Go tests of `sources`.
fn go_findings(sources: &Sources, cases: &[Case]) -> Vec<Finding> {
    let root = &sources.change.root;
    let mut modules: HashMap<PathBuf, Option<String>> = HashMap::new();
    let mut module_of = |path: &OsStr| -> Option<(String, PathBuf)> {
        let dir = project_dir(path, GO_MANIFEST, |manifest| root.join(manifest).is_file())?;
        let module = modules.entry(dir.to_path_buf()).or_insert_with(|| {
            let go_mod = std::fs::read(root.join(dir).join(GO_MANIFEST)).ok()?;
            go_module_path(&go_mod).map(|m| String::from_utf8_lossy(&m).into_owned())
        });
        Some((module.clone()?, dir.to_path_buf()))
    };
    let mut out = misnamed_go_tests(&sources.go.files);
    let (tests, _) = changed_tests(sources.change, &sources.go.files, |t| {
        !t.name.contains('/') && ["Test", "Fuzz"].iter().any(|prefix| t.name.starts_with(prefix))
    });
    for t in tests.into_iter().filter(|t| lang_go::among_tests(t.path.as_bytes())) {
        let Some((module, dir)) = module_of(&t.path) else { continue };
        // gotestsum names a case by its package's import path, a dot and the test's name, `/` and a subtest's after.
        let of_module: Vec<&Case> = cases
            .iter()
            .filter(|(case, _, _)| case.starts_with(&format!("{module}.")) || case.starts_with(&format!("{module}/")))
            .collect();
        if of_module.is_empty() {
            continue;
        }
        let package = Path::new(&t.path).parent().unwrap_or(Path::new(""));
        let within = package.strip_prefix(&dir).unwrap_or(package);
        let import = match within.as_os_str().is_empty() {
            true => module,
            false => format!("{module}/{}", crate::text::shown_path(within.as_os_str())),
        };
        let test = format!("{import}.{}", t.name);
        let of_it: Vec<&Case> = of_module
            .into_iter()
            .filter(|(case, _, _)| *case == test || case.starts_with(&format!("{test}/")))
            .collect();
        let source = source_now(&sources.go.files, &t.path);
        let suffix = lang_go::narrowing_platform_suffix(None, t.path.as_bytes());
        let off = source.and_then(|s| s.tests.iter().find(|m| m.line == t.line).and_then(|m| turned_off(s, m)));
        let off = off.map(str::to_string).or(suffix.map(|s| format!("{s}_test.go")));
        let why = "its file does not build on this platform, or no test command runs its package";
        out.extend(judge(&t.path, t.line, &t.name, &of_it, off.as_deref(), why));
    }
    out
}

/// The `unreported` findings on the functions of the `_test.go` files among `files` that the change added lines to,
/// named as tests go test runs, `TestX` or `FuzzX`, but which its front end does not take as tests for their
/// signature, as `func TestX(t testing.T)`: go test never runs them.
fn misnamed_go_tests(files: &[ChangedFile]) -> Vec<Finding> {
    let named_as_test = |name: &str| {
        ["Test", "Fuzz"]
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
