//! The never-ran check: the tests a change adds or edits that the JUnit reports the gate read show never ran, as no
//! report lists them or every case of them was skipped. Such a test passes the gate though it judged nothing.

use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;

use checks::ChangedFile;
use model::{SourceFile, Test, WeakeningKind};

use crate::changed_cases::{changed_cases, TestCases};
use crate::copies::sort_by_place;
use crate::junit::{Case, Outcome};
use crate::report::Finding;
use crate::sources::Sources;

/// The never-ran check's findings on the tests `sources` adds or edits, judged by `cases`, every case of the JUnit
/// reports the gate read; by path and line. The changed tests, and which cases are theirs, are those
/// changed_cases::changed_cases gives. A finding's rule is the check's name and its own, as "never-ran unreported",
/// and its severity says whether it fails the gate:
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
/// - `not-run`, "warning": a Cargo.toml or go.mod of a changed Rust or Go test's project that cannot be read, or a
///   Cargo.toml parsed, at the manifest; that project's tests are not judged.
///
/// Matching by names alone can take one test for another, which lets a test pass unreported but never fails one that
/// ran.
pub fn never_ran(sources: &Sources, cases: &[Case]) -> Vec<Finding> {
    let changed = changed_cases(sources, cases);
    let mut out = misnamed_go_tests(&sources.go.files);
    let languages = [
        (&changed.python, "pytest does not collect its file or its class, or no test command runs it"),
        (&changed.rust, "its module is not declared, its target is not built, or no test command runs it"),
        (&changed.go, "its file does not build on this platform, or no test command runs its package"),
    ];
    for (tests, why) in languages {
        for TestCases { test: t, cases: of_it, model } in tests {
            let off = model.and_then(|(source, test)| turned_off(source, test));
            let path = t.path.as_bytes();
            let suffix = || lang_go::among_tests(path).then(|| lang_go::narrowing_platform_suffix(None, path)).flatten();
            let off = off.or_else(|| suffix().map(|s| format!("its name's `{s}_test.go`")));
            out.extend(judge(&t.path, t.line, &t.name, of_it, off.as_deref(), why));
        }
    }
    for (manifest, e) in changed.unread_manifests {
        let message = format!("{e}, so the changed tests of its project were not judged.");
        let path = Some(manifest.into_os_string());
        out.push(Finding { path, line: None, severity: "warning".into(), rule: "never-ran not-run".into(), message });
    }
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
