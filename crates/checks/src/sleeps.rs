//! The test-sleeps check: calls that wait a fixed time ([`model::Sleep`]) that a change added to test code, where they
//! slow every run and, on a loaded host, wait too little.

use std::collections::HashMap;
use std::ffi::OsStr;

use model::{first_line, without_whitespace, Sleep, SourceFile};

use crate::{ChangedFile, Finding, Side};

const CHECK: &str = "test-sleeps";

/// The test-sleeps findings on `files`, to weigh: one for each sleep in test code in the working tree that the change
/// added a line of, at the first such line; but where the change removed a line of sleeps from test code at the base,
/// as many sleeps of the same call, its whitespace aside, in a function of the same name go unreported, the first in
/// `files`' order, so that a test moved or re-indented with its sleep is not reported for it. A function's name is
/// the last part of its qualified one ([`model::Function::name`]), as `test_old` of `TestCalc.test_old`, so a test
/// moved into a class or a module keeps it; a sleep outside every function has no name, and matches another such.
///
/// Test code is a side's `test_lines` ([`model::SourceFile::test_lines`]), or the whole of a file that
/// `test_support`, given its path on that side, says goes with the tests, as gate.toml's `test-files.support` names
/// a conftest.py. A side its front end could not read has no sleeps.
pub fn added_sleeps(files: &[ChangedFile], test_support: &dyn Fn(&OsStr) -> bool) -> Vec<Finding> {
    // How many sleeps the change removed from test code, by the name of the function holding each and its call
    // without whitespace.
    let mut removed: HashMap<(Option<&str>, String), usize> = HashMap::new();
    for file in files {
        for (source, sleep) in in_tests(file.before.as_ref(), test_support) {
            if file.removed.range(sleep.lines.first..=sleep.lines.last).next().is_some() {
                *removed.entry(key(source, sleep)).or_default() += 1;
            }
        }
    }
    let mut out = vec![];
    for file in files {
        for (source, sleep) in in_tests(file.after.as_ref(), test_support) {
            let Some(&line) = file.added.range(sleep.lines.first..=sleep.lines.last).next() else { continue };
            if let Some(n) = removed.get_mut(&key(source, sleep)).filter(|n| **n > 0) {
                *n -= 1;
                continue;
            }
            let message = format!(
                "`{}` added in test code: it waits a fixed time, which slows every run and can be too short on a \
                 loaded host; wait for the condition itself instead.",
                first_line(&sleep.call)
            );
            let path = file.after.as_ref().map(|a| &a.path);
            out.push(Finding::of(CHECK, "", false, path, Some(line), message));
        }
    }
    out
}

/// The sleeps of `side` in its test code, as [`added_sleeps`] tells it, each with the file holding it; none for no
/// side or an unreadable one.
fn in_tests<'f>(side: Option<&'f Side>, test_support: &dyn Fn(&OsStr) -> bool) -> Vec<(&'f SourceFile, &'f Sleep)> {
    let Some((side, source)) = side.and_then(|s| Some((s, s.source.as_ref().ok()?))) else { return vec![] };
    let supports_tests = test_support(&side.path);
    let tested = |sleep: &&Sleep| supports_tests || source.test_lines.iter().any(|l| l.holds(sleep.lines.first));
    source.sleeps.iter().filter(tested).map(|sleep| (source, sleep)).collect()
}

/// What a removed sleep and an added one must share for the added one to go unreported: the last part of the name of
/// the last of `source`'s functions that holds it, and its call without whitespace.
fn key<'f>(source: &'f SourceFile, sleep: &Sleep) -> (Option<&'f str>, String) {
    let holder = source.functions.iter().rev().find(|f| f.lines.holds(sleep.lines.first));
    let name = holder.and_then(|f| f.name.rsplit(['.', ':']).next());
    (name, without_whitespace(&sleep.call))
}
