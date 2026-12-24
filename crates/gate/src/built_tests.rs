//! The tests a Rust build holds, each with where it is written: what tells a test's own runs from those of a module of
//! its name, which cargo-nextest names alike.

use std::collections::{BTreeMap, HashMap};
use std::ffi::{OsStr, OsString};
use std::ops::Range;
use std::path::{Path, PathBuf};

use lang_rust::ItemPlace;
use serde::Deserialize;

use crate::budget::Budget;
use crate::junit::nextest_case;
use crate::process::{run_with, Extras, Finished};
use crate::text;

/// The variable of the directories the dynamic linker looks for shared libraries in first.
const LIBRARY_PATH: &str = if cfg!(target_os = "macos") { "DYLD_FALLBACK_LIBRARY_PATH" } else { "LD_LIBRARY_PATH" };

/// The tests of the test binaries one or more `cargo nextest list` runs built, but those whose binary does not say where
/// they are written, as one with a test harness of its own.
#[derive(Debug, Default)]
pub struct BuiltTests {
    tests: Vec<BuiltTest>,
    /// Each binary that could not be asked for its tests, by its id, with why, a clause.
    unasked: BTreeMap<String, String>,
}

/// A test of a [`BuiltTests`].
#[derive(Debug)]
pub struct BuiltTest {
    /// Its binary's id, as cargo-nextest gives it.
    binary: String,
    /// Its path in its binary, as `calc::tests::adds`.
    path: String,
    /// The file it is written in, absolute, no link in it. A macro's test is written where its attribute is, or, for
    /// rstest's and test-case's, at each parameter set's own; one a `macro_rules!` holds, in that macro.
    file: PathBuf,
    /// The byte of `file` its name starts at.
    at: usize,
}

/// A Rust test of the source that has a module of its name, with where the two are written, by which
/// [`BuiltTests::candidates`] tells its runs from the module's tests.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BesideModule {
    test: Stretch,
    /// The source's other items of its name, and the test itself.
    of_its_name: Vec<Stretch>,
}

/// The built tests that can be the runs of a test, as [`BuiltTests::candidates`] gives them.
pub struct Candidates<'b> {
    pub tests: Vec<&'b BuiltTest>,
    /// Whether they are its runs, by where they are written; else only their names can say which of them are.
    pub by_place: bool,
}

/// Bytes of a file.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Stretch {
    /// Absolute, no link in it.
    file: PathBuf,
    bytes: Range<usize>,
}

impl Stretch {
    fn holds(&self, test: &BuiltTest) -> bool {
        self.file == test.file && self.bytes.contains(&test.at)
    }
}

impl BesideModule {
    /// The test written in `bytes` of `file`, its attributes among them. `of_its_name` are the modules and the tests of
    /// the source that have its name, as one for each of two `cfg`s does, and those such a module holds; the test itself
    /// may be among them. The files' paths are taken from `top`, an absolute path.
    pub fn new(top: &Path, file: &OsStr, bytes: Range<usize>, of_its_name: &[&ItemPlace]) -> BesideModule {
        let stretch = |file: &OsStr, bytes: &Range<usize>| {
            let file = top.join(file);
            Stretch { file: file.canonicalize().unwrap_or(file), bytes: bytes.clone() }
        };
        BesideModule {
            test: stretch(file, &bytes),
            of_its_name: of_its_name.iter().map(|item| stretch(&item.file, &item.bytes)).collect(),
        }
    }
}

/// What the gate reads of `cargo nextest list --message-format json`
/// (<https://nexte.st/docs/machine-readable/list/>).
#[derive(Deserialize)]
struct NextestList {
    #[serde(rename = "rust-build-meta")]
    build: Build,
    #[serde(rename = "rust-suites")]
    suites: BTreeMap<String, Suite>,
}

/// Of a [`NextestList`], where the shared libraries its binaries need lie.
#[derive(Deserialize)]
#[serde(rename_all = "kebab-case")]
struct Build {
    target_directory: PathBuf,
    /// Where Cargo keeps what it compiles, `target_directory` unless `build.build-dir` is set; None from a cargo-nextest
    /// older than that setting.
    build_directory: Option<PathBuf>,
    /// The directories Cargo built into, each from `target_directory` for what it hands out and from `build_directory`
    /// for the rest.
    #[serde(default)]
    base_output_directories: Vec<PathBuf>,
    /// The directories of `build_directory` that build scripts had searched for libraries.
    #[serde(default)]
    linked_paths: Vec<PathBuf>,
    #[serde(default)]
    platforms: Platforms,
}

/// The platforms a [`Build`] is for: that of its procedural macros and the others.
#[derive(Default, Deserialize)]
struct Platforms {
    host: Option<BuildPlatform>,
    #[serde(default)]
    targets: Vec<BuildPlatform>,
}

#[derive(Deserialize)]
struct BuildPlatform {
    libdir: Libdir,
}

/// Where rustc has the standard library of a [`BuildPlatform`], None where cargo-nextest could not tell.
#[derive(Deserialize)]
struct Libdir {
    path: Option<PathBuf>,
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
    /// From 1, as `start_col`, which counts characters.
    start_line: Option<usize>,
    start_col: Option<usize>,
}

/// The files of the built tests, read once each, as [`Sources::offset`] needs them.
#[derive(Default)]
struct Sources(HashMap<PathBuf, Option<Source>>);

struct Source {
    text: String,
    /// The offset of each line's first byte.
    lines: Vec<usize>,
}

impl Sources {
    /// The offset in `file` of the character at column `column` of line `line`, both from 1; None where the file cannot
    /// be read or has no such line.
    fn offset(&mut self, file: &Path, line: usize, column: usize) -> Option<usize> {
        let read = || {
            let text = std::fs::read_to_string(file).ok()?;
            let lines = std::iter::once(0).chain(text.match_indices('\n').map(|(i, _)| i + 1)).collect();
            Some(Source { text, lines })
        };
        let source = self.0.entry(file.to_path_buf()).or_insert_with(read).as_ref()?;
        let start = *source.lines.get(line.checked_sub(1)?)?;
        let before = source.text[start..].chars().take(column.checked_sub(1)?);
        Some(start + before.map(char::len_utf8).sum::<usize>())
    }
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
        let libraries = library_path(&list.build).map_err(|why| format!("`{shown}` {why}"))?;
        let (mut roots, mut sources) = (HashMap::new(), Sources::default());
        let mut out = BuiltTests::default();
        for (id, suite) in list.suites {
            let root = roots.entry(suite.cwd.clone()).or_insert_with(|| workspace_root(&suite.cwd, budget));
            let tests = root.clone().and_then(|root| tests_of(&id, &suite, &root, &libraries, &mut sources, budget));
            match tests {
                Ok(tests) => out.tests.extend(tests),
                Err(why) => {
                    out.unasked.insert(id, why);
                }
            }
        }
        if budget.left().is_zero() {
            return Err(format!("`{shown}` and the test binaries it lists took over {} seconds", budget.seconds()));
        }
        if out.tests.is_empty() {
            let why = out.unasked.values().next().map(|why| format!(": {why}")).unwrap_or_default();
            return Err(format!("no test binary `{shown}` lists says where a test of it is written{why}"));
        }
        Ok(out)
    }

    /// Adds the tests of `other`.
    pub fn extend(&mut self, other: BuiltTests) {
        self.tests.extend(other.tests);
        self.unasked.extend(other.unasked);
    }

    /// The tests that can be runs of `test`: those written where it is, one for each parameter set in each binary that
    /// builds it. Where there are none, as when it was left out of the build, those written in no item of its name
    /// either, whatever they are named: the source does not tell whose they are, as a test a `macro_rules!` spells is
    /// written in that macro.
    pub fn candidates(&self, test: &BesideModule) -> Candidates<'_> {
        let own: Vec<&BuiltTest> = self.tests.iter().filter(|t| test.test.holds(t)).collect();
        if !own.is_empty() {
            return Candidates { tests: own, by_place: true };
        }
        let unplaced = self.tests.iter().filter(|t| !test.of_its_name.iter().any(|item| item.holds(t)));
        Candidates { tests: unplaced.collect(), by_place: false }
    }

    /// Why no binary holds a test whose case in a JUnit report of cargo-nextest is named `case`, a clause; None when
    /// one does.
    pub fn lacks(&self, case: &str) -> Option<String> {
        if self.tests.iter().any(|t| t.case() == case) {
            return None;
        }
        let unasked = nextest_case(case).and_then(|(binary, _)| self.unasked.get(binary));
        let why = unasked.map(|why| format!(", as its binary could not be asked: {why}")).unwrap_or_default();
        Some(format!("the list of the built tests lacks the reported `{case}`{why}"))
    }
}

impl BuiltTest {
    /// Its path in its binary, as `calc::tests::adds`.
    pub fn path(&self) -> &str {
        &self.path
    }

    /// The name of its case in a JUnit report of cargo-nextest: its binary's id, `.`, and its path there.
    pub fn case(&self) -> String {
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

/// The library path the binaries of `build` are to be started with, as cargo-nextest starts them: without it one that
/// links the standard library as a shared one, as a procedural macro's tests do, does not start. Errs, a clause, when a
/// directory's path cannot stand in one.
fn library_path(build: &Build) -> Result<OsString, String> {
    let build_dir = build.build_directory.as_ref().unwrap_or(&build.target_directory);
    let mut dirs: Vec<PathBuf> = build.linked_paths.iter().map(|dir| build_dir.join(dir)).collect();
    for dir in &build.base_output_directories {
        dirs.extend([build.target_directory.join(dir), build_dir.join(dir).join("deps")]);
    }
    let platforms = build.platforms.host.iter().chain(&build.platforms.targets);
    dirs.extend(platforms.filter_map(|platform| platform.libdir.path.clone()));
    let callers = std::env::var_os(LIBRARY_PATH).unwrap_or_default();
    dirs.extend(std::env::split_paths(&callers).filter(|dir| !dir.as_os_str().is_empty()));
    std::env::join_paths(dirs).map_err(|e| format!("built where no library path can lead: {e}"))
}

/// The tests of `suite`, whose id is `id`, of the workspace at `root`, started with the library path `libraries`; those
/// whose file is not there, as one a build remaps, left out. Errs as [`finished`] does.
fn tests_of(
    id: &str,
    suite: &Suite,
    root: &Path,
    libraries: &OsStr,
    sources: &mut Sources,
    budget: &Budget,
) -> Result<Vec<BuiltTest>, String> {
    let argv = [suite.binary.as_os_str()].into_iter();
    let argv: Vec<&OsStr> =
        argv.chain(["--list", "--format", "json", "-Z", "unstable-options"].map(OsStr::new)).collect();
    // libtest gives the places only by an option it keeps for nightly compilers, unless the first is set; without the
    // second, a binary built for coverage writes a profile into the package's directory.
    let env = [
        ("RUSTC_BOOTSTRAP", OsStr::new("1")),
        ("LLVM_PROFILE_FILE", OsStr::new("/dev/null")),
        (LIBRARY_PATH, libraries),
    ];
    let done = finished(&argv, &suite.cwd, &env, budget)?;
    let mut out = vec![];
    for line in done.stdout.split(|&b| b == b'\n') {
        // The binary may print lines of its own before libtest's.
        let Ok(listed) = serde_json::from_slice::<Listed>(line) else { continue };
        let Listed { event, name: Some(path), source_path: Some(source), start_line, start_col } = listed else {
            continue;
        };
        let (Some(line), Some(column)) = (start_line, start_col) else { continue };
        if event != "discovered" {
            continue;
        }
        // Reading a pipe, which a binary with a harness of its own can name, would never end.
        let Some(file) = root.join(source).canonicalize().ok().filter(|file| file.is_file()) else { continue };
        let Some(at) = sources.offset(&file, line, column) else { continue };
        out.push(BuiltTest { binary: id.to_string(), path, file, at });
    }
    Ok(out)
}
