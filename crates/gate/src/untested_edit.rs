//! The untested-edit check: a change that edits code under test and no test. Coverage is judged only on a change with
//! enough new lines (coverage.rs), so below that nothing else says that a behaviour changed untested.

use std::collections::BTreeSet;
use std::ffi::OsStr;

use checks::{ChangedFile, Side};

use crate::report::Finding;
use crate::sources::{in_testdata, Sources};

/// The untested-edit check's finding on `sources`, none or one: a "warning" of rule `untested-edit` when the change
/// adds or removes a line of code and none of a test.
///
/// A line of code is one of a side of a Python, Rust or Go file whose path is the language's code under test
/// (PythonChange::is_code, RustChange::is_code, GoChange::is_code) that its front end reads as code
/// (model::SourceFile::code_lines) outside test code (model::SourceFile::test_lines), or any line of such a side it
/// could not read. So a change to comments, blank lines or Python docstrings alone, or a rename alone, edits no code.
///
/// A line of a test is one of a side's test code, or any line of a side among the tests whole that its front end could
/// not read; and any file of the change on either side that gate.toml places with the tests (`test-files.support`) or
/// among the golden files, or that lies in a `testdata` directory, counts as one.
///
/// The finding is on the first line of code the change adds, by the files of Python, then Rust, then Go, each in the
/// change's order; where it adds none, on the first file it removes one from, as the working tree names it if it has
/// it there, without a line.
pub fn untested_edit(sources: &Sources) -> Vec<Finding> {
    let settings = &sources.change.settings;
    let beside_tests = |path: &OsStr| {
        settings.test_support.matches(path) || settings.golden.matches(path) || in_testdata(path.as_encoded_bytes())
    };
    if sources.change.files.iter().flat_map(|f| [&f.before, &f.after]).flatten().any(|p| beside_tests(p)) {
        return vec![];
    }
    let python = sources.python.files.iter().map(|f| sides(f, &|p| sources.python.is_code(p)));
    let rust = sources.rust.files.iter().map(|f| sides(f, &|p| sources.rust.is_code(p)));
    let go = sources.go.files.iter().map(|f| sides(f, &|p| sources.go.is_code(p)));
    let files: Vec<(&ChangedFile, Edited, Edited)> = python.chain(rust).chain(go).collect();
    if files.iter().any(|(_, after, before)| after.tests || before.tests) {
        return vec![];
    }
    let path = |file: &ChangedFile| file.after.as_ref().or(file.before.as_ref()).map(|side| side.path.clone());
    let added_at = files.iter().find(|(_, after, _)| after.code).map(|(f, after, _)| (path(f), after.first_code));
    let removed_from = || files.iter().find(|(_, _, before)| before.code).map(|(f, ..)| (path(f), None));
    let Some((path, line)) = added_at.or_else(removed_from) else { return vec![] };
    let message = "The change edits code, first here, and adds or edits no test: a behaviour it changes may be untested."
        .to_string();
    vec![Finding { path, line, severity: "warning".into(), rule: "untested-edit".into(), message }]
}

/// `file` with what the change's lines on each side of it are, (working tree, base), as [`untested_edit`] says,
/// `is_code` telling whether a path is code under test.
fn sides<'a>(file: &'a ChangedFile, is_code: &dyn Fn(&OsStr) -> bool) -> (&'a ChangedFile, Edited, Edited) {
    // A deleted file removes every line of its base, which `removed` leaves out (diff::removed_lines).
    let removed = file.after.as_ref().map(|_| &file.removed);
    let after = file.after.as_ref().map(|side| edited(side, Some(&file.added), is_code));
    let before = file.before.as_ref().map(|side| edited(side, removed, is_code));
    (file, after.unwrap_or_default(), before.unwrap_or_default())
}

/// What the lines a change adds to or removes from one side of a file are.
#[derive(Default)]
struct Edited {
    /// Whether one of them is code.
    code: bool,
    /// The first of them that is code; None where none is, or where they are every line of a side its front end could
    /// not read.
    first_code: Option<u32>,
    /// Whether one of them is a test's.
    tests: bool,
}

/// What the lines `changed` of `side` are, None meaning all of them, as [`untested_edit`] says, `is_code` telling
/// whether a path is code under test.
fn edited(side: &Side, changed: Option<&BTreeSet<u32>>, is_code: &dyn Fn(&OsStr) -> bool) -> Edited {
    let among = |n: u32| changed.is_none_or(|lines| lines.contains(&n));
    let some = changed.is_none_or(|lines| !lines.is_empty());
    let mut out = match &side.source {
        Ok(source) => {
            let test_line = |n: u32| source.test_lines.iter().any(|l| l.holds(n));
            let first_code = source.code_lines.iter().copied().find(|&n| among(n) && !test_line(n));
            let tests = match changed {
                Some(lines) => lines.iter().any(|&n| test_line(n)),
                None => !source.test_lines.is_empty(),
            };
            Edited { code: first_code.is_some(), first_code, tests }
        }
        Err(_) if side.among_tests => Edited { tests: some, ..Edited::default() },
        Err(_) => Edited { code: some, first_code: changed.and_then(|lines| lines.first().copied()), tests: false },
    };
    if !is_code(&side.path) {
        (out.code, out.first_code) = (false, None);
    }
    out
}
