//! The test-sleeps check: calls that wait a fixed time ([`model::Sleep`]) that a change added to test code, where they
//! slow every run and, on a loaded host, wait too little.

use std::collections::HashMap;
use std::ffi::OsStr;

use model::{first_line, without_whitespace, Sleep};

use crate::{ChangedFile, Finding, Side};

const CHECK: &str = "test-sleeps";

/// The test-sleeps findings on `files`, to weigh: one for each sleep in test code in the working tree that the change
/// added a line of, at the first such line; but as many sleeps of each call, its whitespace aside, as the change
/// removed a line of from test code at the base go unreported, the first in `files`' order, so that a test moved or
/// re-indented with its sleep is not reported for it.
///
/// Test code is a side's `test_lines` ([`model::SourceFile::test_lines`]), or the whole of a file that
/// `beside_tests`, given its path on that side, says goes with the tests, as a conftest.py does. A side its front end
/// could not read has no sleeps.
pub fn added_sleeps(files: &[ChangedFile], beside_tests: &dyn Fn(&OsStr) -> bool) -> Vec<Finding> {
    // How many sleeps of each call, by its code without whitespace, the change removed from test code.
    let mut removed: HashMap<String, usize> = HashMap::new();
    for file in files {
        for sleep in in_tests(file.before.as_ref(), beside_tests) {
            if file.removed.range(sleep.lines.first..=sleep.lines.last).next().is_some() {
                *removed.entry(without_whitespace(&sleep.call)).or_default() += 1;
            }
        }
    }
    let mut out = vec![];
    for file in files {
        for sleep in in_tests(file.after.as_ref(), beside_tests) {
            let Some(&line) = file.added.range(sleep.lines.first..=sleep.lines.last).next() else { continue };
            if let Some(n) = removed.get_mut(&without_whitespace(&sleep.call)).filter(|n| **n > 0) {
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

/// The sleeps of `side` in its test code, as [`added_sleeps`] tells it; none for no side or an unreadable one.
fn in_tests<'f>(side: Option<&'f Side>, beside_tests: &dyn Fn(&OsStr) -> bool) -> Vec<&'f Sleep> {
    let Some((side, source)) = side.and_then(|s| Some((s, s.source.as_ref().ok()?))) else { return vec![] };
    let whole = beside_tests(&side.path);
    let tested = |sleep: &&Sleep| whole || source.test_lines.iter().any(|l| l.holds(sleep.lines.first));
    source.sleeps.iter().filter(tested).collect()
}
