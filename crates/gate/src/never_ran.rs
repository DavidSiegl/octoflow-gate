//! The never-ran check: the tests a change adds or edits that the JUnit reports the gate read show never ran, as no
//! report lists them or every case of them was skipped. Such a test passes the gate though it judged nothing.

use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;

use checks::ChangedFile;
use model::{Platform, SourceFile, Test, WeakeningKind};

use crate::changed_cases::{ChangedCases, TestCases};
use crate::copies::sort_by_place;
use crate::junit::{Case, Outcome};
use crate::report::Finding;
use crate::sources::Sources;
use crate::text::{series, shown_path};

/// The never-ran check's findings on the tests `sources` adds or edits, as `changed` matches them to the cases of the
/// JUnit reports the gate read (changed_cases::changed_cases); by path and line. A finding's rule is the check's name
/// and its own, as "never-ran unreported", and its severity says whether it fails the gate:
///
/// - `unreported`, "error": no case is the test, though some are cases of its language's tests in its
///   project: a Python test file of the tree, a Rust test of its Cargo package, a Go test of its module. Its file is
///   not collected or not built, or no command runs it. A Go function in a `_test.go` file named as a test, `TestX`
///   or `FuzzX`, whose signature go test does not take is one too, whatever the reports hold.
/// - `skipped`, "warning": every case of the test was skipped, the skip's reason quoted; or none is
///   the test, but a skip or a platform-only cfg or build constraint in its file turns it off
///   (model::SourceFile::weakenings: one in the test's lines; or one outside every test and function, which turns off
///   the tests of the innermost test group holding it, as a class's decorator or a module's `#[cfg]`, or, held by no
///   group, the whole file's), or, in Go, its file's platform suffix. A skip can be meant, as for a test that needs a
///   network. Constraints and a suffix turn nothing off when one of the platforms that ran the test's project
///   (changed_cases::TestCases::platforms) meets them all, so the test is `unreported`; where that platform is
///   unknown, as for the reports `--tests` names, any of them turns it off.
/// - `not-run`: at each manifest of `changed`'s `unread_manifests`, whose project's tests are not judged, an "error"
///   for one that cannot be stat'ed and else a "warning"; and a "warning" of no path that names the files of
///   `changed`'s `unjudged_python`, whose tests are not judged either, and what gate.toml lacks to have them judged:
///   the `pytest` key, or the `junit` report of a command that has the key. Also a "warning" at each Rust test whose
///   runs could be a module's of its name and were told from them by names alone (changed_cases::TestCases::by_names),
///   beside what those names have the check find.
///
/// Matching by names alone can take one test for another, which lets a test pass unreported, and can fail one that
/// ran: docs/quality-gate.md, "Never ran", says when.
pub fn never_ran(sources: &Sources, changed: &ChangedCases) -> Vec<Finding> {
    let mut out = misnamed_go_tests(&sources.go.files);
    let languages = [
        (&changed.python, "pytest does not collect its file or its class, or no test command runs it"),
        (&changed.rust, "its module is not declared, its target is not built, or no test command runs it"),
        (&changed.go, "its file does not build where the tests ran, or no test command runs its package"),
    ];
    for (tests, why) in languages {
        for TestCases { test: t, cases: of_it, platforms, model, by_names, .. } in tests {
            let off_on = |&platform: &Option<Platform>| {
                let off = model.and_then(|(source, test)| turned_off(source, test, platform));
                off.or_else(|| turned_off_by_name(&t.path, platform))
            };
            // Off on every platform that ran its project, told by what turns it off on the first; else one should
            // have run it.
            let off = platforms.iter().map(off_on).collect::<Option<Vec<String>>>();
            let off = off.and_then(|each| each.into_iter().next());
            out.extend(judge(&t.path, t.line, &t.name, of_it, off.as_deref(), why));
            if let Some(why) = by_names {
                let message = format!(
                    "`{}` and a module of its name can have cases of one name, and which of them ran was told by their \
                     names alone, which can be wrong: {why}.",
                    t.name
                );
                out.push(check_finding(&t.path, t.line, "not-run", "warning", message));
            }
        }
    }
    for manifest in &changed.unread_manifests {
        let message = format!("{}, so the changed tests of its project were not judged.", manifest.why);
        let path = Some(manifest.path.clone().into_os_string());
        let severity = if manifest.unstatable { "error" } else { "warning" };
        out.push(Finding { path, line: None, severity: severity.into(), rule: "never-ran not-run".into(), message });
    }
    if !changed.unjudged_python.is_empty() {
        let files: Vec<String> = changed.unjudged_python.iter().map(|p| format!("`{}`", shown_path(p))).collect();
        // A marked command, where there is one, names no JUnit report, or the tests would have been judged.
        let (lack, remedy) = match sources.change.settings.test_commands.iter().find(|command| command.runs_pytest) {
            None => (
                "No `[[test]]` command of gate.toml is marked `pytest = true`".to_string(),
                "Add the key to the command that runs pytest.",
            ),
            Some(command) => (
                format!(
                    "The `[[test]]` command `{}` of gate.toml is pytest's but names no `junit` report",
                    command.name
                ),
                "Have it write one, with pytest's `--junitxml`, and name it there.",
            ),
        };
        let message = format!(
            "{lack}, so whether the Python tests the change adds or edits in {} ran, and for how long, was not judged. \
             {remedy}",
            series(&files, Some(5))
        );
        let rule = "never-ran not-run".into();
        out.push(Finding { path: None, line: None, severity: "warning".into(), rule, message });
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
/// which the model does not tell, so it turns off none. A platform-only one turns `test` off unless it keeps the
/// test on `platform`, the one its project ran on, None when unknown.
fn turned_off(source: &SourceFile, test: &Test, platform: Option<Platform>) -> Option<String> {
    let turns_off = |kind: WeakeningKind| match kind {
        WeakeningKind::Skip => true,
        WeakeningKind::PlatformOnly { kept_on } => !platform.is_some_and(|p| kept_on.contains(p)),
        WeakeningKind::ExpectedFailure | WeakeningKind::SwallowedError | WeakeningKind::Tautology => false,
    };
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

/// The platform suffix that turns the tests of the file at `path` off on `platform`, None when unknown, as a noun
/// phrase, "its name's `_windows_test.go`"; None for a file that is no Go test file, or whose name builds there.
fn turned_off_by_name(path: &OsStr, platform: Option<Platform>) -> Option<String> {
    let path = path.as_bytes();
    if !lang_go::among_tests(path) || platform.is_some_and(|p| lang_go::name_builds_on(path, p)) {
        return None;
    }
    lang_go::narrowing_platform_suffix(None, path).map(|suffix| format!("its name's `{suffix}_test.go`"))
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
