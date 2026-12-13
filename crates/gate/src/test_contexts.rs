//! Which tests a coverage.py data file with a context per test records running which lines: `--test-contexts`, by
//! which surviving-mutants narrows mutmut's tests, and the file misses-change's Python half reads its tests' reach from.

use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{json, Value};

use crate::process;
use crate::pytest;
use crate::text;

/// The seconds reading a data file gets.
const READ_TIMEOUT: u64 = 30;

/// A data file in which no line is recorded for at least one in this many of the tests it records is taken for one a
/// coverage core wrote that records a line only for the first few tests to run it. Under Python 3.14, coverage
/// 7.14's default core, sys.monitoring, does that under `--cov-context=test` without a warning. Tests left out that
/// way would be read as reaching less than they do. A file recording fewer than this many tests is never taken for an
/// under-recorded one.
const UNDER_RECORDED_SHARE: usize = 10;

/// The program [`read`] runs in the project's Python, so that it reads a coverage.py data file through coverage's API
/// rather than its SQLite schema; the file itself says what it takes and prints.
const PROGRAM: &str = include_str!("_test_contexts.py");

/// What a data file records of the spans [`read`] was given.
#[derive(Debug, serde::Deserialize)]
pub struct Recorded {
    /// The node ids of every test the file records a context of, as pytest names them from the rootdir of the run that
    /// wrote it.
    pub tests: BTreeSet<String>,
    /// For each span given, in their order, the node ids of the tests the file records running a line of it; None when
    /// the file did not measure the span's path, which coverage.py never does for a path that is not UTF-8, nor for a
    /// file no test imported.
    pub reached: Vec<Option<BTreeSet<String>>>,
    /// The most tests the file records running any one line.
    busiest: usize,
}

/// What `data_file`, the absolute path of a coverage.py data file with a context per test, as `pytest
/// --cov-context=test` writes it, records of `spans`, each a file of `root`'s tree by its path from the tree's top and
/// its first and last line, both included. coverage.py reads the file, run by `python` at `root`.
///
/// Errs with why the file cannot tell it, a clause naming the file as `data_file` is shown: coverage.py cannot be
/// started, read it or did so in more than [`READ_TIMEOUT`] seconds; it holds no test's context; it records too few
/// tests on each line ([`UNDER_RECORDED_SHARE`]); or it names none of its tests from `root` ([`rooted_elsewhere`]).
pub fn read(python: &Path, root: &Path, data_file: &Path, spans: &[(&OsStr, u32, u32)]) -> Result<Recorded, String> {
    let named = text::one_line(&text::shown_path(data_file.as_os_str()));
    let spans_json = spans
        .iter()
        .map(|(path, first, last)| json!([crate::paths::real_path(&root.join(path)).to_string_lossy(), first, last]));
    let spans_json = Value::Array(spans_json.collect()).to_string();
    // -I: the program runs in root, whose own modules, such as a json.py, must not stand in for the ones it imports.
    let argv = [python.as_os_str(), "-I".as_ref(), "-c".as_ref(), PROGRAM.as_ref()];
    let argv = [&argv[..], &[data_file.as_os_str(), spans_json.as_ref()]].concat();
    let done = process::run(&argv, root, Duration::from_secs(READ_TIMEOUT)).map_err(|e| {
        let python = text::shown_path(python.as_os_str());
        format!("coverage.py could not be started with the Python `{python}` to read `{named}`: {e}")
    })?;
    if done.stopped {
        return Err(format!("reading `{named}` took longer than {READ_TIMEOUT} seconds"));
    }
    if done.status != 0 {
        return Err(format!("coverage.py could not read `{named}`: {}", done.said()));
    }
    let found: Recorded = serde_json::from_slice(&done.stdout)
        .map_err(|e| format!("reading `{named}` printed what the gate cannot read: {e}"))?;
    if found.reached.len() != spans.len() {
        return Err(format!(
            "reading `{named}` printed what the gate cannot read: not a list of node ids or null for each span"
        ));
    }
    if found.tests.is_empty() {
        return Err(format!("`{named}` records no test's context, as `pytest --cov-context=test` writes them"));
    }
    if found.busiest.saturating_mul(UNDER_RECORDED_SHARE) < found.tests.len() {
        return Err(format!(
            "`{named}` records {} tests but none of its lines for more than {}, as a coverage core that records each \
             line for its first tests alone writes it; pin the ctrace core, with `[tool.coverage.run] core = \
             \"ctrace\"`",
            found.tests.len(),
            found.busiest
        ));
    }
    match rooted_elsewhere(root, &found.tests) {
        Some(why) => Err(why),
        None => Ok(found),
    }
}

/// Why `recorded`, pytest node ids, cannot name tests from the top of `root`, the tree, a clause; None when there are
/// none or one of them names a file of `root`. pytest names tests from its rootdir, which, unless `--rootdir` sets it,
/// is the directory of the configuration it finds, so a run started as `pytest tests/` with a tests/pytest.ini records
/// `test_calc.py::test_x`.
fn rooted_elsewhere(root: &Path, recorded: &BTreeSet<String>) -> Option<String> {
    let file = |id: &String| -> PathBuf { root.join(pytest::node_parts(OsStr::new(id)).0) };
    if recorded.is_empty() || recorded.iter().any(|id| file(id).is_file()) {
        return None;
    }
    let first = recorded.first().map(|id| text::one_line(id)).unwrap_or_default();
    Some(format!(
        "none of the tests it records is named from the tree's top, as `{first}` is not: the pytest run that recorded \
         them had its rootdir elsewhere, which `--rootdir` at the top avoids"
    ))
}
