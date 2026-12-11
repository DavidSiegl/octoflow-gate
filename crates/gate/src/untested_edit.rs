//! The untested-edit check: a change that edits code under test and no test. Coverage is judged only on a change with
//! enough new lines (coverage.rs), so below that nothing else says that a behaviour changed untested.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::hash::Hash;
use std::ffi::OsStr;

use checks::{ChangedFile, Side};
use model::{Lines, SourceFile};

use crate::report::Finding;
use crate::sources::{in_testdata, Sources};

/// The untested-edit check's finding on `sources`, none or one: a "warning" of rule `untested-edit` when the change
/// adds or removes a line of code and adds or edits no line of a test.
///
/// A line of code is one of a side of a Python, Rust or Go file whose path is the language's code under test
/// (PythonChange::is_code, RustChange::is_code, GoChange::is_code) that its front end reads as code
/// (model::SourceFile::code_lines) outside test code (model::SourceFile::test_lines), or any line of such a side it
/// could not read. So a change to comments, blank lines or Python docstrings alone, or a rename alone, edits no code.
/// Neither does code the change moves ([`moved`]): a function or a top-level item it adds whole that matches one it
/// removes whole from a file of the same language. Nor does a `package` clause or import ([`model::Item::preamble`])
/// it adds or removes when all the other code it edits in that language's code under test is moved, and some is: a
/// clause or import that goes only with moved code, as a new Go file's or a re-exporting `use` the split needs.
///
/// A line of a test is one of test code that holds code, in the working tree, but for code moved as above; or
/// any line of a working tree side among the tests whole that its front end could not read. Any file the change leaves
/// in the working tree that no front end read, as a fixture's data, that gate.toml places with the tests
/// (`test-files.support`) or among the golden files, or that lies in a `testdata` directory, counts as one. A test the
/// change only removes is none.
///
/// The finding is on the first line of code the change adds, by the files of Python, then Rust, then Go, each in the
/// change's order; where it adds none, on the first file it removes code from, as the working tree names it if it has
/// it there, without a line.
pub fn untested_edit(sources: &Sources) -> Vec<Finding> {
    let python = judged(&sources.python.files, &|p| sources.python.is_code(p));
    let rust = judged(&sources.rust.files, &|p| sources.rust.is_code(p));
    let go = judged(&sources.go.files, &|p| sources.go.is_code(p));
    let files: Vec<Judged> = python.into_iter().chain(rust).chain(go).collect();
    if files.iter().any(|f| f.adds_tests) {
        return vec![];
    }
    // A file a front end read is judged by its lines above, though `test-files.support` matches every file under
    // `tests/` by default.
    let read: HashSet<&OsStr> = (files.iter())
        .flat_map(|f| [&f.file.before, &f.file.after])
        .flatten()
        .map(|side| side.path.as_os_str())
        .collect();
    let settings = &sources.change.settings;
    let beside_tests = |path: &OsStr| {
        !read.contains(path)
            && (settings.test_support.matches(path)
                || settings.golden.matches(path)
                || in_testdata(path.as_encoded_bytes()))
    };
    if sources.change.files.iter().filter_map(|f| f.after.as_deref()).any(beside_tests) {
        return vec![];
    }
    let path = |file: &ChangedFile| file.after.as_ref().or(file.before.as_ref()).map(|side| side.path.clone());
    let added_at = files.iter().find_map(|f| Some((path(f.file), Some(f.first_added_code?))));
    let removed_from = || files.iter().find(|f| f.removes_code).map(|f| (path(f.file), None));
    let Some((path, line)) = added_at.or_else(removed_from) else { return vec![] };
    let what = if line.is_some() { "adds or edits code here" } else { "removes code from this file" };
    let message = format!("The change {what}, and adds or edits no test: a behaviour it changes may be untested.");
    vec![Finding { path, line, severity: "warning".into(), rule: "untested-edit".into(), message }]
}

/// A file of the change as [`untested_edit`] judges it.
struct Judged<'a> {
    file: &'a ChangedFile,
    /// The first line of code the change adds to its working tree side; None where it adds none.
    first_added_code: Option<u32>,
    /// Whether the change adds a line of a test to its working tree side.
    adds_tests: bool,
    /// Whether the change removes a line of code from its base.
    removes_code: bool,
}

/// Each of `files`, one language's, as [`untested_edit`] judges it, in their order, `is_code` telling whether a path
/// is code under test.
fn judged<'a>(files: &'a [ChangedFile], is_code: &dyn Fn(&OsStr) -> bool) -> Vec<Judged<'a>> {
    let code = |side: &Option<Side>| side.as_ref().is_some_and(|s| is_code(&s.path));
    let moved = moved(files);
    let sides: Vec<(Edited, Edited)> = (files.iter().zip(&moved))
        .map(|(file, (moved_in, moved_out))| {
            let after = file.after.as_ref().map(|side| edited(side, Some(&file.added), moved_in));
            // A deleted file removes every line of its base, which `removed` leaves out (diff::removed_lines).
            let removed = file.after.as_ref().map(|_| &file.removed);
            let before = file.before.as_ref().map(|side| edited(side, removed, moved_out));
            (after.unwrap_or_default(), before.unwrap_or_default())
        })
        .collect();
    // The package clauses and imports edited go with the code moved when that is all the other code edited.
    let moves = (files.iter().zip(&sides)).any(|(file, (after, before))| {
        (code(&file.after) && after.moves_code) || (code(&file.before) && before.moves_code)
    });
    let only_moves = moves
        && (files.iter().zip(&sides)).all(|(file, (after, before))| {
            !((code(&file.after) && after.beyond_preamble) || (code(&file.before) && before.beyond_preamble))
        });
    (files.iter().zip(sides))
        .map(|(file, (after, before))| Judged {
            file,
            first_added_code: after.first_code.filter(|_| code(&file.after) && !only_moves),
            adds_tests: after.tests,
            removes_code: before.code && code(&file.before) && !only_moves,
        })
        .collect()
}

/// For each of `files`, one language's, in their order, (working tree, base): the lines of that side that code the
/// change moves spans, as [`paired`] pairs it: first the top-level items, keyed by digest ([`model::Item::digest`]),
/// so that a class, a type or a constant pairs, but for a `package` clause or import, which only goes with code
/// ([`untested_edit`]); then the functions, keyed by name and declaration ([`model::Function::declaration`]), so that
/// a method moved to another class or impl pairs. A function inside an item already paired pairs no further, which
/// leaves its match for another.
fn moved(files: &[ChangedFile]) -> Vec<(BTreeSet<u32>, BTreeSet<u32>)> {
    let mut out = vec![(BTreeSet::new(), BTreeSet::new()); files.len()];
    paired(files, &mut out, |source| {
        let items = source.items.iter().filter(|item| !item.preamble);
        items.map(|item| (item.digest.as_str(), item.lines)).collect()
    });
    paired(files, &mut out, |source| {
        let functions = source.functions.iter();
        functions.map(|f| ((f.name.as_str(), f.declaration.as_str()), f.lines)).collect()
    });
    out
}

/// Adds to `moved`, for each of `files` (working tree, base), the lines of each piece of code `pieces` gives of a side
/// that the change moves: one it adds whole ([`whole`]) that matches by its key one it removes whole, in any of
/// `files`. Each removed piece is paired with at most one added one.
fn paired<'a, K: Hash + Eq>(
    files: &'a [ChangedFile],
    moved: &mut [(BTreeSet<u32>, BTreeSet<u32>)],
    pieces: impl Fn(&'a SourceFile) -> Vec<(K, Lines)>,
) {
    let mut gone: HashMap<K, Vec<(usize, Lines)>> = HashMap::new();
    for (i, file) in files.iter().enumerate() {
        let removed = file.after.as_ref().map(|_| &file.removed);
        for (key, lines) in whole(&file.before, removed, &moved[i].1, &pieces) {
            gone.entry(key).or_default().push((i, lines));
        }
    }
    for (i, file) in files.iter().enumerate() {
        for (key, lines) in whole(&file.after, Some(&file.added), &moved[i].0, &pieces) {
            let Some((j, old)) = gone.get_mut(&key).and_then(Vec::pop) else { continue };
            moved[i].0.extend(lines.first..=lines.last);
            moved[j].1.extend(old.first..=old.last);
        }
    }
}

/// The pieces of code `pieces` gives of `side`, none where its front end could not read it, whose every line of code,
/// at least one, is among `changed`, None meaning all of them, and that lie in none of the code `moved` holds.
fn whole<'a, K>(
    side: &'a Option<Side>,
    changed: Option<&BTreeSet<u32>>,
    moved: &BTreeSet<u32>,
    pieces: &impl Fn(&'a SourceFile) -> Vec<(K, Lines)>,
) -> Vec<(K, Lines)> {
    let Some(source) = side.as_ref().and_then(|s| s.source.as_ref().ok()) else { return vec![] };
    let all_changed = |lines: Lines| {
        let mut code = source.code_lines.range(lines.first..=lines.last).peekable();
        code.peek().is_some() && code.all(|n| changed.is_none_or(|changed| changed.contains(n)))
    };
    pieces(source).into_iter().filter(|&(_, lines)| all_changed(lines) && !moved.contains(&lines.first)).collect()
}

/// What the lines a change adds to or removes from one side of a file are.
#[derive(Default)]
struct Edited {
    /// Whether one of them is code.
    code: bool,
    /// The first of them that is code; None where none is, or where they are every line of a side its front end could
    /// not read.
    first_code: Option<u32>,
    /// Whether one of them is a test's code.
    tests: bool,
    /// Whether one of them is code outside test code and outside every package clause and import
    /// ([`model::Item::preamble`]); true where they are lines of a side its front end could not read, outside the
    /// tests.
    beyond_preamble: bool,
    /// Whether a line of code outside test code that the change adds to or removes from the side is among those moved.
    moves_code: bool,
}

/// What the lines `changed` of `side` are, None meaning all of them, but for those in `moved`, as [`untested_edit`]
/// says, whatever the side's path.
fn edited(side: &Side, changed: Option<&BTreeSet<u32>>, moved: &BTreeSet<u32>) -> Edited {
    let among = |n: u32| !moved.contains(&n) && changed.is_none_or(|lines| lines.contains(&n));
    let Ok(source) = &side.source else {
        let some = changed.is_none_or(|lines| !lines.is_empty());
        if side.among_tests {
            return Edited { tests: some, ..Edited::default() };
        }
        let first_code = changed.and_then(|lines| lines.first().copied());
        return Edited { code: some, first_code, tests: false, beyond_preamble: some, moves_code: false };
    };
    let test_line = |n: u32| source.test_lines.iter().any(|l| l.holds(n));
    let preamble = |n: u32| source.items.iter().any(|item| item.preamble && item.lines.holds(n));
    let mut code = source.code_lines.iter().copied().filter(|&n| among(n));
    let first_code = code.clone().find(|&n| !test_line(n));
    let beyond_preamble = code.clone().any(|n| !test_line(n) && !preamble(n));
    let changed_moved = |n: u32| moved.contains(&n) && changed.is_none_or(|lines| lines.contains(&n));
    let moves_code = source.code_lines.iter().any(|&n| changed_moved(n) && !test_line(n));
    Edited { code: first_code.is_some(), first_code, tests: code.any(test_line), beyond_preamble, moves_code }
}
