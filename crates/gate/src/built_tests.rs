//! The tests a Rust build holds, each with where it is written: what tells a test's own runs from those of a module of
//! its name, which cargo-nextest names alike.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use model::Lines;
use serde::Deserialize;

use crate::budget::Budget;
use crate::process::{run_with, Extras, Finished};
use crate::text;

/// The tests of the test binaries one or more `cargo nextest list` runs built, but those whose binary does not say where
/// they are written, as one with a test harness of its own.
#[derive(Debug, Default)]
pub struct BuiltTests(Vec<BuiltTest>);

/// A test of a [`BuiltTests`].
#[derive(Debug)]
struct BuiltTest {
    /// Its binary's id, as cargo-nextest gives it.
    binary: String,
    /// Its path in its binary, as `calc::tests::adds`.
    path: String,
    /// The file it is written in, absolute, no link in it. A macro's test is written where its attribute is, or, for
    /// rstest's and test-case's, at each parameter set's own; one a `macro_rules!` holds, in that macro.
    file: PathBuf,
    /// The line of `file` it starts on, from 1.
    line: u32,
}

/// What the gate reads of `cargo nextest list --message-format json`
/// (<https://nexte.st/docs/machine-readable/list/>).
#[derive(Deserialize)]
struct NextestList {
    #[serde(rename = "rust-suites")]
    suites: BTreeMap<String, Suite>,
}

/// A test binary of a [`NextestList`], keyed by its id.
#[derive(Deserialize)]
struct Suite {
    #[serde(rename = "binary-path")]
    binary: PathBuf,
    /// The directory of its package, where its tests run.
    cwd: PathBuf,
}

/// A line of what libtest prints for `--list --format json`, each key but `event` None where the event has none.
#[derive(Deserialize)]
struct Listed {
    event: String,
    name: Option<String>,
    /// Its file, as rustc was given it: from its workspace's root, or absolute.
    source_path: Option<PathBuf>,
    start_line: Option<u32>,
}

impl BuiltTests {
    /// The tests of the binaries that `argv`, a command that writes the JSON of `cargo nextest list --message-format
    /// json` to its standard output, builds when it runs in `dir` with `env` set too. Starts each binary, for its list
    /// alone, which runs no test. Errs, a clause, when `argv` cannot start, fails or prints anything else, when
    /// `budget` runs out first, and when no binary says where a test of it is written.
    pub fn listed(argv: &[&OsStr], dir: &Path, env: &[(&str, &OsStr)], budget: &Budget) -> Result<BuiltTests, String> {
        let shown = argv.iter().map(|arg| arg.to_string_lossy()).collect::<Vec<_>>().join(" ");
        let done = finished(argv, dir, env, budget).map_err(|why| format!("`{shown}` {why}"))?;
        let list: NextestList = serde_json::from_slice(&done.stdout)
            .map_err(|e| format!("`{shown}` printed no list of cargo-nextest's the gate can read: {e}"))?;
        let mut roots = HashMap::new();
        let mut out = vec![];
        for (id, suite) in list.suites {
            let root = roots.entry(suite.cwd.clone()).or_insert_with(|| workspace_root(&suite.cwd, budget));
            // A binary that cannot be asked leaves its tests out, so that a caller who misses one goes by names.
            let Ok(root) = root else { continue };
            out.extend(tests_of(&id, &suite, root, budget).unwrap_or_default());
        }
        if budget.left().is_zero() {
            return Err(format!("`{shown}` and the test binaries it lists took over {} seconds", budget.seconds()));
        }
        if out.is_empty() {
            return Err(format!("no test binary `{shown}` lists says where a test of it is written"));
        }
        Ok(BuiltTests(out))
    }

    /// Adds the tests of `other`.
    pub fn extend(&mut self, other: BuiltTests) {
        self.0.extend(other.0);
    }

    /// The paths in their binaries of the tests written in `lines` of `file`, an absolute path: the runs of the test
    /// whose lines those are, one for each parameter set in each binary that builds it. None where it was left out of
    /// the build.
    pub fn paths_written_in(&self, file: &Path, lines: Lines) -> BTreeSet<String> {
        self.written_in(file, lines).map(|t| t.path.clone()).collect()
    }

    /// As [`BuiltTests::paths_written_in`], each as a JUnit report of cargo-nextest names its case: the binary's id,
    /// `.`, and its path there.
    pub fn cases_written_in(&self, file: &Path, lines: Lines) -> BTreeSet<String> {
        self.written_in(file, lines).map(BuiltTest::case).collect()
    }

    /// Whether some binary holds a test whose case in a JUnit report of cargo-nextest is named `case`.
    pub fn holds_case(&self, case: &str) -> bool {
        self.0.iter().any(|t| t.case() == case)
    }

    fn written_in(&self, file: &Path, lines: Lines) -> impl Iterator<Item = &BuiltTest> {
        let file = file.canonicalize().unwrap_or_else(|_| file.to_path_buf());
        self.0.iter().filter(move |t| t.file == file && lines.holds(t.line))
    }
}

impl BuiltTest {
    /// The name of its case in a JUnit report of cargo-nextest.
    fn case(&self) -> String {
        format!("{}.{}", self.binary, self.path)
    }
}

/// `argv`, run in `dir` with `env` set too, once it exited with status 0; errs with why it did not, a clause after its
/// name, `budget` running out included.
fn finished(argv: &[&OsStr], dir: &Path, env: &[(&str, &OsStr)], budget: &Budget) -> Result<Finished, String> {
    let left = budget.left();
    let over = || format!("was stopped at {} seconds", budget.seconds());
    if left.is_zero() {
        return Err(over());
    }
    let extras = Extras { env, ..Extras::default() };
    let done = run_with(argv, dir, left, &extras).map_err(|e| format!("could not start: {e}"))?;
    if done.stopped {
        return Err(over());
    }
    if done.status != 0 {
        // Cargo writes its progress before what went wrong.
        let printed = text::lossless(&done.stderr);
        let error = printed.lines().find(|line| line.starts_with("error")).map(text::shortened);
        return Err(format!("exited with status {}: {}", done.status, error.unwrap_or_else(|| done.said())));
    }
    Ok(done)
}

/// The root directory of the Cargo workspace of the package in `dir`, which rustc is given its files' paths from.
pub fn workspace_root(dir: &Path, budget: &Budget) -> Result<PathBuf, String> {
    let argv = ["cargo", "locate-project", "--workspace", "--message-format", "plain"].map(OsStr::new);
    let done = finished(&argv, dir, &[], budget).map_err(|why| format!("`cargo locate-project` {why}"))?;
    let manifest =
        String::from_utf8(done.stdout).map_err(|e| format!("`cargo locate-project` printed no path: {e}"))?;
    let root = Path::new(manifest.trim_end()).parent();
    root.map(Path::to_path_buf).ok_or_else(|| "`cargo locate-project` printed no path".to_string())
}

/// The tests of `suite`, whose id is `id`, of the workspace at `root`; those whose file is not there, as one a build
/// remaps, left out. Errs as [`finished`] does.
fn tests_of(id: &str, suite: &Suite, root: &Path, budget: &Budget) -> Result<Vec<BuiltTest>, String> {
    let argv = [suite.binary.as_os_str()].into_iter();
    let argv: Vec<&OsStr> =
        argv.chain(["--list", "--format", "json", "-Z", "unstable-options"].map(OsStr::new)).collect();
    // libtest gives the places only by an option it keeps for nightly compilers, unless the first is set; without the
    // second, a binary built for coverage writes a profile into the package's directory.
    let env = [("RUSTC_BOOTSTRAP", OsStr::new("1")), ("LLVM_PROFILE_FILE", OsStr::new("/dev/null"))];
    let done = finished(&argv, &suite.cwd, &env, budget)?;
    let mut out = vec![];
    for line in done.stdout.split(|&b| b == b'\n') {
        // The binary may print lines of its own before libtest's.
        let Ok(listed) = serde_json::from_slice::<Listed>(line) else { continue };
        let Listed { event, name: Some(path), source_path: Some(source), start_line: Some(line) } = listed else {
            continue;
        };
        let Some(file) = root.join(source).canonicalize().ok().filter(|_| event == "discovered") else { continue };
        out.push(BuiltTest { binary: id.to_string(), path, file, line });
    }
    Ok(out)
}
