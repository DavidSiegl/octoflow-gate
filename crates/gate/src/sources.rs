//! The change's source files, each language's part of it read once by its front end (crates/lang-python,
//! crates/lang-rust, crates/lang-go) for every check that judges or runs it: the parser checks (parser_checks.rs),
//! passes-at-base, surviving-mutants and flaky-tests. Each language change, [`PythonChange`], [`RustChange`] and
//! [`GoChange`], answers the same questions of its part: its files read, which paths are its code under test
//! (`is_code`), which go with its tests in a copy of the base (`beside_tests`), and, for Python and Go, whose runner
//! checks read a file's source again, the bytes it read of a side (`source_at_base`, `source_now`).

use std::collections::{BTreeSet, HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::io::Read;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use checks::{integrity, ChangedFile, Side};
use lang_python::{Unit, FIRST_LINE_BYTES};
use model::{SourceFile, Unreadable};

use crate::change::{under_mutmut_state, Change};
use crate::diff::{removed_lines, ChangedLines};
use crate::paths::{file_at, Unstatable};
use crate::settings::Settings;
use crate::{git, text, Unjudged};

/// A change's source files, read once for the checks that judge them, each language's by its front end.
///
/// A file is read on each side where it is a regular file that holds the language's source: at the base as git stores
/// it, and in the working tree. A side that is a symlink, a submodule, a directory or a special file is None: a
/// symlink's change is the name it points to, a submodule's object is a commit, and reading a FIFO or a device could
/// block or never end.
pub struct Sources<'a> {
    /// The change whose files these are.
    pub change: &'a Change,
    /// The change's Python files, as lang-python reads them.
    pub python: PythonChange<'a>,
    /// The change's Rust files, as lang-rust reads them.
    pub rust: RustChange<'a>,
    /// The change's Go files, as lang-go reads them.
    pub go: GoChange<'a>,
    /// The contents at the base of each of the change's files that is a regular file there, by its base path.
    at_base: Blobs,
    /// The lines of its base the change removed from each file, by the file's path in the working tree.
    removed: ChangedLines,
    /// The base paths the change deletes or renames, where a project's file ([`Language::project`]) may have stood.
    gone: HashSet<PathBuf>,
    /// The lines the change added (Change::changed), but for those of the files a tool generated in the working tree
    /// ([`Sources::generated`]): the lines the checks that judge what a change adds hold against its author.
    pub changed_by_hand: ChangedLines,
}

/// The base's side of a file the change edits, and which lines tell it from the working tree's.
pub struct Before<'a> {
    /// What the base holds of it.
    pub bytes: &'a [u8],
    /// The lines of `bytes`, from 1, that the change removed.
    pub removed: BTreeSet<u32>,
    /// The lines of the working tree's file, from 1, that the change added.
    pub added: BTreeSet<u32>,
}

/// Files' contents by their paths, shared between [`Sources`] and the language changes that read them.
type Blobs = HashMap<OsString, Rc<[u8]>>;

impl<'a> Sources<'a> {
    /// The source files of `change`. Errs when git cannot list the base's tree or show a file of it, or a file of
    /// the working tree cannot be read.
    pub fn read(change: &'a Change) -> Result<Sources<'a>, Unjudged> {
        let stored = Stored::of(change)?;
        let settings = &change.settings;
        // A file is a Python test file by either of its paths, so that a rename into or out of the tests loses none
        // of them unseen.
        let python_tests = |path: &OsStr, other: Option<&OsStr>, _| {
            python_test(settings, path) || other.is_some_and(|o| python_test(settings, o))
        };
        let python = PythonChange::of(change, stored.files(&PYTHON, &python_tests)?);
        let rust = RustChange::of(change, &stored)?;
        let go = GoChange::of(change, stored.files(&GO, &|path, _, _| lang_go::among_tests(path.as_bytes()))?, &stored);
        let Stored { at_base, removed, gone, .. } = stored;
        let changed_by_hand = ChangedLines::new();
        let mut sources = Sources { change, python, rust, go, at_base, removed, gone, changed_by_hand };
        let mut by_hand = change.changed.clone();
        by_hand.retain(|path, _| !sources.generated(path, false));
        sources.changed_by_hand = by_hand;
        Ok(sources)
    }

    /// (path, bytes) of each of the tree's judged regular files (Change::judged) outside mutmut's state whose path
    /// ends in `suffix`, as the change's base holds them and as its working tree does. A base path is the file's
    /// there, which the change may rename. Errs when one of the working tree's files cannot be read.
    pub(crate) fn trees(&self, suffix: &[u8]) -> Result<(TreeFiles, TreeFiles), Unjudged> {
        trees(self.change, &self.at_base, suffix)
    }

    /// The working tree's side of [`Sources::trees`]: (path, bytes) of each of its judged regular files outside
    /// mutmut's state whose path ends in `suffix`. Errs when one cannot be read.
    pub(crate) fn tree_now(&self, suffix: &[u8]) -> Result<TreeFiles, Unjudged> {
        working_tree_files(self.change, |path| path.as_bytes().ends_with(suffix))
    }

    /// The bytes at the base of the change's file at `base_path`, its path there; None where the change has no file
    /// there that was a regular file at the base.
    pub(crate) fn at_base(&self, base_path: &OsStr) -> Option<&[u8]> {
        self.at_base.get(base_path).map(|bytes| &bytes[..])
    }

    /// Whether the working tree's file at `path`, from the tree's top, holds `language`'s source as the language
    /// changes tell it: by its name or first line, in one of the language's projects where it has them.
    pub(crate) fn holds_source(&self, path: &OsStr, language: &Language) -> bool {
        holds_source(self.change, &self.gone, path, language)
    }

    /// The bytes of the change's file at `base_path`, its path at the base, as the base holds it; None where it is no
    /// regular file there, or no file of the change is.
    pub(crate) fn bytes_at_base(&self, base_path: &OsStr) -> Option<&[u8]> {
        self.at_base.get(base_path).map(|blob| &blob[..])
    }

    /// The base's side of the file the change has at `path` in the working tree, under the name it had there; None
    /// where the change adds it, or it was no regular file.
    pub(crate) fn before(&self, path: &OsStr) -> Option<Before<'_>> {
        let file = self.change.files.iter().find(|file| file.after.as_deref() == Some(path))?;
        let bytes = self.bytes_at_base(file.before.as_deref()?)?;
        let of_file = |lines: &ChangedLines| lines.get(path).cloned().unwrap_or_default();
        Some(Before { bytes, removed: of_file(&self.removed), added: of_file(&self.change.changed) })
    }

    /// Whether the file at `path`, from the tree's top, holds Python, Rust or Go source that a tool generated
    /// ([`Language::generated`]), as the gate otherwise reads the language's files ([`Sources::holds_source`]). At the
    /// base when `at_base`, where only the change's files are known, by their base paths, and false for any other;
    /// else in the working tree, false for a file that is not a regular one or cannot be read, which no check then
    /// reads as generated.
    pub(crate) fn generated(&self, path: &OsStr, at_base: bool) -> bool {
        if at_base {
            let Some(blob) = self.bytes_at_base(path) else { return false };
            let head = || blob[..blob.len().min(FIRST_LINE_BYTES)].to_vec();
            return LANGUAGES.iter().any(|language| {
                (language.holds)(path.as_bytes(), &head)
                    && in_its_project(self.change, &self.gone, path, language)
                    && language.generated(blob)
            });
        }
        let held: Vec<&Language> = LANGUAGES.into_iter().filter(|language| self.holds_source(path, language)).collect();
        let full = self.change.root.join(path);
        if held.is_empty() || !regular_file(&full) {
            return false;
        }
        let Ok(source) = std::fs::read(&full) else { return false };
        held.iter().any(|language| language.generated(&source))
    }

    /// The lines the change added (Change::changed) and, of each of its files that a tool generated in the working tree
    /// and not at the base ([`Sources::generated`]), each line that marks it ([`generated_markers`]), added or not: a
    /// marker the base holds takes effect too when the change takes it out of a string, or moves it up among the lines
    /// where it counts. Errs when such a file cannot be read.
    pub(crate) fn added_or_brought_into_effect(&self) -> Result<ChangedLines, Unjudged> {
        let mut out = self.change.changed.clone();
        for file in &self.change.files {
            let Some(after) = file.after.as_deref().filter(|path| self.generated(path, false)) else { continue };
            if file.before.as_deref().is_some_and(|path| self.generated(path, true)) {
                continue;
            }
            let unread = |e| Unjudged(format!("{} could not be read: {e}", text::shown_path(after)));
            let source = std::fs::read(self.change.root.join(after)).map_err(unread)?;
            out.entry(after.to_os_string()).or_default().extend(generated_markers(after.as_bytes(), &source));
        }
        Ok(out)
    }

    /// Each Cargo.toml above a file of the change that is Rust code under test ([`RustChange::is_code`]), and each
    /// go.mod above one that is Go code under test ([`GoChange::is_code`]) or source the gate reads ([`GO`]), on either
    /// side, that cannot be stat'ed in the working tree, in path order: whose project the file lies in cannot be told.
    pub(crate) fn unstatable_manifests(&self) -> BTreeSet<Unstatable> {
        let manifest_of = |path: &OsStr| {
            if self.rust.is_code(path) {
                return Some(CARGO_MANIFEST);
            }
            (self.go.is_code(path) || lang_go::is_go(path.as_bytes())).then_some(GO_MANIFEST)
        };
        let paths = self.change.files.iter().flat_map(|f| [&f.before, &f.after]).flatten();
        paths.filter_map(|path| project_dir(&self.change.root, path, manifest_of(path)?).err()).collect()
    }

    /// (path, bytes) of each of the working tree's judged regular files (Change::judged) outside mutmut's state that
    /// holds `language`'s source ([`Sources::holds_source`]) and `wanted` accepts, in byte order of their paths,
    /// generated ones included: the caller tells those by [`Language::generated`]. Errs when one cannot be read.
    pub(crate) fn tree_sources(
        &self,
        language: &Language,
        wanted: impl Fn(&OsStr) -> bool,
    ) -> Result<TreeFiles, Unjudged> {
        working_tree_files(self.change, |path| wanted(path) && self.holds_source(path, language))
    }
}

/// Each file a check could not read or parse, by its path from the tree's top level, with what kept it unread.
pub type UnreadFiles = Vec<(OsString, Unreadable)>;

/// The bytes a language change read of its files' sides, as [`Stored::files`] read them: a key for each side of the
/// change's files that the language read, and for no other path.
#[derive(Default)]
struct SideBytes {
    /// Each base side's, by its path at the base.
    at_base: Blobs,
    /// Each working-tree side's, by its path in the working tree.
    now: HashMap<OsString, Vec<u8>>,
}

/// A change's Python: the files, and which of the change's paths are the code under test rather than its tests.
pub struct PythonChange<'a> {
    pub change: &'a Change,
    /// Each file of the change that holds Python on a side, a `.py` file or a script whose `#!` line names python
    /// (lang_python::is_python), in the change's order, read with crates/lang-python as [`Sources`] says. A file
    /// with a `.py` path on a side that gate.toml's `test-files.python` matches is read as test code whole on both.
    pub files: Vec<ChangedFile>,
    /// The paths on a side of the change that are Python code under test, as [`PythonChange::is_code`] says.
    code: HashSet<OsString>,
    /// The bytes of each side of `files`, which [`PythonChange::source_at_base`] and [`PythonChange::source_now`] give.
    bytes: SideBytes,
}

impl<'a> PythonChange<'a> {
    /// `change`'s Python, from the files `read` of it.
    fn of(change: &'a Change, read: LanguageRead) -> PythonChange<'a> {
        let settings = &change.settings;
        // The paths where a side of a file held Python: a base read only as the base of a Python file holds none.
        let bases = read.files.iter().filter_map(|f| f.before.as_ref()).map(|side| side.path.as_os_str());
        let held: HashSet<&OsStr> = (read.files.iter().filter_map(|f| f.after.as_ref()))
            .map(|side| side.path.as_os_str())
            .chain(bases.filter(|path| !read.bases_holding_none.contains(*path)))
            .collect();
        let code = paths_where(change, |path| {
            !python_test(settings, path)
                && !settings.test_support.matches(path)
                && (path.as_bytes().ends_with(b".py") || held.contains(path))
        });
        PythonChange { change, files: read.files, code, bytes: read.bytes }
    }

    /// Whether `path`, on either side of the change, is Python code under test: a path named `*.py`, whatever is
    /// there, or one where a side of [`files`] held Python, that gate.toml places neither among the Python tests nor
    /// with what supports the tests (`test-files.support`). Unlike Rust's ([`RustChange::is_code`]), it does not ask
    /// what the change edits in the file: Python's test code is told by its file alone. A path on no side of the
    /// change is not code under test.
    ///
    /// [`files`]: PythonChange::files
    pub fn is_code(&self, path: &OsStr) -> bool {
        self.code.contains(path)
    }

    /// Whether the change edits Python code under test: whether a path on a side of one of its files [`is_code`].
    ///
    /// [`is_code`]: PythonChange::is_code
    pub fn edits_code(&self) -> bool {
        !self.code.is_empty()
    }

    /// Whether `path`, one of the change's, belongs with Python's tests rather than with the code they test, as a copy
    /// of the base the tests run in takes it from the working tree: a Python test file by gate.toml's
    /// `test-files.python`, or a file that goes with the tests by its `test-files.support`, such as a conftest.py or a
    /// fixture's data.
    pub fn beside_tests(&self, path: &OsStr) -> bool {
        let settings = &self.change.settings;
        python_test(settings, path) || settings.test_support.matches(path)
    }

    /// The bytes of the base side of [`files`] at `base_path`, its path at the base; None where no file of the
    /// change was read as Python there.
    ///
    /// [`files`]: PythonChange::files
    pub fn source_at_base(&self, base_path: &OsStr) -> Option<&[u8]> {
        self.bytes.at_base.get(base_path).map(|blob| &blob[..])
    }

    /// The bytes of the working-tree side of [`files`] at `path`; None where no file of the change was read as
    /// Python there.
    ///
    /// [`files`]: PythonChange::files
    pub fn source_now(&self, path: &OsStr) -> Option<&[u8]> {
        self.bytes.now.get(path).map(Vec::as_slice)
    }

    /// The units (lang_python::Unit) the change touched, each with its file's path, in the Python files it leaves
    /// as regular files in the working tree, adds lines to or removes lines from, and whose paths `in_scope` accepts;
    /// and each such file that does not parse.
    /// `touched(unit, added, removal_points)` says whether the change touched a unit of a file, given the lines the
    /// change added to the file and the points it only removed lines at (Change::removal_points).
    pub fn changed_units(
        &self,
        in_scope: impl Fn(&OsStr) -> bool,
        touched: impl Fn(&Unit, &BTreeSet<u32>, &BTreeSet<u32>) -> bool,
    ) -> (Vec<(OsString, Unit)>, UnreadFiles) {
        let none = BTreeSet::new();
        let (mut units, mut unreadable) = (vec![], vec![]);
        for file in &self.files {
            let Some(path) = file.after.as_ref().map(|after| &after.path) else { continue };
            let removed = self.change.removal_points.get(path).unwrap_or(&none);
            if (file.added.is_empty() && removed.is_empty()) || !in_scope(path) {
                continue;
            }
            // Every working-tree side of `files` has its bytes (SideBytes); one without would go untested unseen.
            let Some(source) = self.source_now(path) else {
                unreadable.push((path.clone(), Unreadable { line: None, why: "could not be read".into() }));
                continue;
            };
            match lang_python::units(source) {
                Ok(read) => {
                    let touched = read.into_iter().filter(|unit| touched(unit, &file.added, removed));
                    units.extend(touched.map(|unit| (path.clone(), unit)));
                }
                Err(unreadable_file) => unreadable.push((path.clone(), unreadable_file)),
            }
        }
        (units, unreadable)
    }
}

/// A change's Rust: the files, and which of the change's paths are the code under test rather than its tests.
pub struct RustChange<'a> {
    pub change: &'a Change,
    /// Each file of the change with a .rs path on a side, in the change's order, read with crates/lang-rust as
    /// [`Sources`] says. A side [`RustChange::among_tests`] places among the tests is read as test code whole.
    pub files: Vec<ChangedFile>,
    /// The paths on a side of the change that are Rust code under test, as [`RustChange::is_code`] says.
    code: HashSet<OsString>,
    /// The paths of the base's .rs files that only test code takes in (lang_rust::test_modules); none when the
    /// change touches no .rs path.
    test_modules_at_base: HashSet<OsString>,
    /// The same of the working tree's .rs files.
    test_modules_now: HashSet<OsString>,
}

impl<'a> RustChange<'a> {
    /// `change`'s Rust, its files read from `stored` by [`RustChange::among_tests`]. Errs when git cannot list the
    /// working tree's files, or one cannot be read.
    fn of(change: &'a Change, stored: &Stored) -> Result<RustChange<'a>, Unjudged> {
        let (mut test_modules_at_base, mut test_modules_now) = (HashSet::new(), HashSet::new());
        if any_path(change, |path| path.as_bytes().ends_with(b".rs")) {
            let (base, now) = trees(change, &stored.at_base, b".rs")?;
            test_modules_at_base = lang_rust::test_modules(&base);
            test_modules_now = lang_rust::test_modules(&now);
        }
        let mut rust =
            RustChange { change, files: vec![], code: HashSet::new(), test_modules_at_base, test_modules_now };
        rust.files = stored.files(&RUST, &|path, _, at_base| rust.among_tests(path, at_base))?.files;
        rust.code = rust.code_paths(&stored.gone);
        Ok(rust)
    }

    /// The paths on a side of the change that are Rust code under test, as [`RustChange::is_code`] says, `gone` being
    /// the base paths the change deletes or renames, where a Cargo.toml may have stood.
    fn code_paths(&self, gone: &HashSet<PathBuf>) -> HashSet<OsString> {
        let change = self.change;
        // Whether the change edits code at each path a file was read at, outside the test code of a file that is not
        // among the tests whole on each side it has.
        let mut edited: HashMap<&OsStr, bool> = HashMap::new();
        for f in &self.files {
            let sides = || [&f.before, &f.after].into_iter().flatten();
            let edits = !sides().all(|s| s.among_tests) && integrity::edits_code(f);
            for side in sides() {
                *edited.entry(&side.path).or_default() |= edits;
            }
        }
        paths_where(change, |path| {
            path.as_bytes().ends_with(b".rs")
                && !change.settings.rust_tests.matches(path)
                && edited.get(path).copied().unwrap_or(true)
                && in_project(change, gone, path, CARGO_MANIFEST)
        })
    }

    /// Whether the file at `path`, at the base when `at_base` and in the working tree otherwise, is among Rust's tests
    /// as a whole: gate.toml's `test-files.rust` matches it, or it is a .rs file only test code takes in there, as
    /// lang_rust::test_modules says. So a file whose `#[cfg(test)]` the change adds or removes is read as test code
    /// on one side only.
    pub fn among_tests(&self, path: &OsStr, at_base: bool) -> bool {
        let test_modules = if at_base { &self.test_modules_at_base } else { &self.test_modules_now };
        self.change.settings.rust_tests.matches(path) || test_modules.contains(path)
    }

    /// Whether `path`, on either side of the change, is Rust code under test: a .rs file of a Cargo package
    /// ([`in_project`]) that `test-files.rust` does not match, which the change adds, deletes, renames or edits
    /// outside its test code ([`integrity::edits_code`]), unless it is among the tests whole on each side it has
    /// ([`RustChange::among_tests`]). A path no file was read at, as a symlink's, counts as edited; a path on no side
    /// of the change is not code under test.
    pub fn is_code(&self, path: &OsStr) -> bool {
        self.code.contains(path)
    }

    /// Whether the change edits Rust code under test: whether a path on a side of one of its files [`is_code`].
    ///
    /// [`is_code`]: RustChange::is_code
    pub fn edits_code(&self) -> bool {
        !self.code.is_empty()
    }

    /// Whether `path`, one of the change's, belongs with Rust's tests rather than with the code they test, as a copy
    /// of the base the tests run in takes it from the working tree: a file gate.toml's `test-support` names, as
    /// Cargo's integration tests' data under a tests directory by default, a Rust test file as a whole in the working
    /// tree ([`RustChange::among_tests`]), and a .rs file the change edits only inside its test code, which
    /// [`RustChange::is_code`] does not count as code.
    pub fn beside_tests(&self, path: &OsStr) -> bool {
        self.change.settings.test_support.matches(path)
            || self.among_tests(path, false)
            || (path.as_bytes().ends_with(b".rs") && !self.is_code(path))
    }
}

/// A change's Go: the files, and which of the change's paths are the code under test rather than its tests.
pub struct GoChange<'a> {
    pub change: &'a Change,
    /// Each file of the change that is Go source of a Go module on a side ([`GO`]), in the change's order, read with
    /// crates/lang-go as [`Sources`] says. A `_test.go` file is read as test code whole.
    pub files: Vec<ChangedFile>,
    /// The paths on a side of the change that are Go code under test, as [`GoChange::is_code`] says.
    code: HashSet<OsString>,
    /// The bytes of each side of `files`, which [`GoChange::source_at_base`] and [`GoChange::source_now`] give.
    bytes: SideBytes,
}

impl<'a> GoChange<'a> {
    /// `change`'s Go, from the files `read` of it from `stored`.
    fn of(change: &'a Change, read: LanguageRead, stored: &Stored) -> GoChange<'a> {
        let code = paths_where(change, |path| {
            let bytes = path.as_bytes();
            bytes.ends_with(b".go")
                && !lang_go::among_tests(bytes)
                && !in_testdata(bytes)
                && in_project(change, &stored.gone, path, GO_MANIFEST)
        });
        GoChange { change, files: read.files, code, bytes: read.bytes }
    }

    /// Whether `path`, on either side of the change, is Go code under test: a `.go` file of a Go module
    /// ([`in_project`]) that is not a `_test.go` file and lies in no `testdata` directory, which holds a test's inputs.
    ///
    /// It counts more paths than [`files`] holds, as a file the gate does not judge may still be code the tests run:
    /// vendored and generated files are built into the module's packages, and a symlink's target is; a file under a
    /// directory starting with `.` or `_` is counted too, as erring wide only arms expected-value-changed, a finding
    /// to weigh. A path no file was read at counts, as Rust's does. Go has no test code inside a file of code, so,
    /// unlike Rust's ([`RustChange::is_code`]), it does not ask what the change edits in the file. A path on no side
    /// of the change is not code under test.
    ///
    /// [`files`]: GoChange::files
    pub fn is_code(&self, path: &OsStr) -> bool {
        self.code.contains(path)
    }

    /// Whether the change edits Go code under test: whether a path on a side of one of its files [`is_code`].
    ///
    /// [`is_code`]: GoChange::is_code
    pub fn edits_code(&self) -> bool {
        !self.code.is_empty()
    }

    /// Whether `path`, one of the change's, belongs with Go's tests rather than with the code they test, as a copy of
    /// the base the tests run in takes it from the working tree: a file gate.toml's `test-support` names, a
    /// `_test.go` file, and a file under a `testdata` directory, which holds the tests' inputs.
    pub fn beside_tests(&self, path: &OsStr) -> bool {
        let bytes = path.as_bytes();
        self.change.settings.test_support.matches(path) || lang_go::among_tests(bytes) || in_testdata(bytes)
    }

    /// The bytes of the base side of [`files`] at `base_path`, its path at the base; None where no file of the
    /// change was read as Go there.
    ///
    /// [`files`]: GoChange::files
    pub fn source_at_base(&self, base_path: &OsStr) -> Option<&[u8]> {
        self.bytes.at_base.get(base_path).map(|blob| &blob[..])
    }

    /// The bytes of the working-tree side of [`files`] at `path`; None where no file of the change was read as Go
    /// there.
    ///
    /// [`files`]: GoChange::files
    pub fn source_now(&self, path: &OsStr) -> Option<&[u8]> {
        self.bytes.now.get(path).map(Vec::as_slice)
    }
}

/// Whether `path`, from the tree's top, lies in a `testdata` directory, where Go keeps a test's inputs.
pub(crate) fn in_testdata(path: &[u8]) -> bool {
    path.split(|&b| b == b'/').any(|part| part == b"testdata")
}

/// Whether `holds` is true of a path on a side of one of `change`'s files.
fn any_path(change: &Change, holds: impl Fn(&OsStr) -> bool) -> bool {
    change.files.iter().flat_map(|f| [&f.before, &f.after]).flatten().any(|path| holds(path))
}

/// The paths on a side of one of `change`'s files of which `holds` is true.
fn paths_where(change: &Change, holds: impl Fn(&OsStr) -> bool) -> HashSet<OsString> {
    change.files.iter().flat_map(|f| [&f.before, &f.after]).flatten().filter(|path| holds(path)).cloned().collect()
}

/// Whether `settings` place the file at `path` among the Python tests: a `.py` file `test-files.python` matches.
pub(crate) fn python_test(settings: &Settings, path: &OsStr) -> bool {
    path.as_bytes().ends_with(b".py") && settings.python_tests.matches(path)
}

/// Files of a tree, as the front ends' imports take them: (path from the tree's top level, bytes).
pub(crate) type TreeFiles = Vec<(OsString, Vec<u8>)>;

/// (path, bytes) of each of the tree's judged regular files (Change::judged) outside mutmut's state
/// ([`under_mutmut_state`]) whose path ends in `suffix`, as `change`'s base holds them and as its working tree does,
/// `at_base` being the contents at the base of the change's files that are regular files there, by base path
/// ([`Stored::at_base`]). A base path is the file's there, which the change may rename. Errs when one of the working
/// tree's files cannot be read.
fn trees(change: &Change, at_base: &Blobs, suffix: &[u8]) -> Result<(TreeFiles, TreeFiles), Unjudged> {
    let now = working_tree_files(change, |path| path.as_bytes().ends_with(suffix))?;
    // A file the change leaves alone is the same at the base; one it touches is git's there, under its base path.
    let touched: HashSet<&OsStr> = change.files.iter().filter_map(|f| f.after.as_deref()).collect();
    let mut base: TreeFiles = now.iter().filter(|(path, _)| !touched.contains(path.as_os_str())).cloned().collect();
    let changed = at_base.iter().filter(|(path, _)| path.as_bytes().ends_with(suffix));
    base.extend(changed.map(|(path, bytes)| (path.clone(), bytes.to_vec())));
    Ok((base, now))
}

/// (path, bytes) of each of the regular files the gate judges in `change`'s working tree (Change::judged) outside
/// mutmut's state ([`under_mutmut_state`]) whose path `wanted` holds of, as the working tree has them, in byte order
/// of their paths. Errs when one cannot be read.
fn working_tree_files(change: &Change, wanted: impl Fn(&OsStr) -> bool) -> Result<TreeFiles, Unjudged> {
    let mut out = vec![];
    for path in change.judged.iter().map(OsString::as_os_str).filter(|p| wanted(p)) {
        let full = change.root.join(path);
        if under_mutmut_state(path) || !regular_file(&full) {
            continue;
        }
        let read = std::fs::read(&full);
        let unread = |e| Unjudged(format!("{} could not be read: {e}", text::shown_path(full.as_os_str())));
        let bytes = read.map_err(unread)?;
        out.push((path.to_os_string(), bytes));
    }
    Ok(out)
}

/// How one language's source files are told among a change's and read.
pub(crate) struct Language {
    /// Whether the file at `path`, from the tree's top level, holds the language's source. `head` gives the file's
    /// first [`FIRST_LINE_BYTES`] bytes, none for a file that cannot be read, and is called only when the name does
    /// not decide.
    holds: fn(path: &[u8], head: &dyn Fn() -> Vec<u8>) -> bool,
    /// The name of the file that makes its directory and those below it a project of the language, as Go's `go.mod`:
    /// a file of the language outside every such directory ([`in_project`]) is not read as the language's. None for a
    /// language whose files are read wherever they are.
    project: Option<&'static str>,
    /// The lines, from 1, of a file that holds the language's source, `source` being all its bytes, that say a tool
    /// generated it, as the language's generators mark their output in its comments.
    generated_markers: fn(source: &[u8]) -> Vec<u32>,
    /// Whether a file that holds the language's source in the working tree has its base read as the language's too,
    /// whatever the base's name and first line say, so that a file is compared with its base under any name.
    base_of_any_name: bool,
    /// The front end's reading of `source`, the file at `path`.
    read: fn(source: &[u8], path: &OsStr, among_tests: bool) -> Result<SourceFile, Unreadable>,
}

impl Language {
    /// Whether a file that holds the language's source, `source` being all its bytes, is marked generated: a
    /// generator's output, not code written to be judged. What a check reads of such a file is the check's to say.
    pub(crate) fn generated(&self, source: &[u8]) -> bool {
        !(self.generated_markers)(source).is_empty()
    }
}

pub(crate) const PYTHON: Language = Language {
    holds: |path, head| lang_python::is_python(path, head),
    base_of_any_name: true,
    project: None,
    generated_markers: lang_python::generated_markers,
    read: |source, path, among_tests| lang_python::read(source, Path::new(path), among_tests),
};

pub(crate) const RUST: Language = Language {
    holds: |path, _| path.ends_with(b".rs"),
    base_of_any_name: false,
    // Rust outside a Cargo package is still read, though it is no code under test ([`RustChange::is_code`]).
    project: None,
    generated_markers: lang_rust::generated_markers,
    read: |source, _, among_tests| lang_rust::read(source, among_tests),
};

pub(crate) const GO: Language = Language {
    holds: |path, _| lang_go::is_go(path),
    base_of_any_name: false,
    project: Some(GO_MANIFEST),
    generated_markers: lang_go::generated_markers,
    read: |source, _, among_tests| lang_go::read(source, among_tests),
};

/// Every language the gate reads the source of.
const LANGUAGES: [&Language; 3] = [&PYTHON, &RUST, &GO];

/// The lines, from 1, of `source`, the bytes of the file at `path` from the tree's top level, that hold the
/// generated-file marker ([`Language::generated_markers`]) of any language that holds the file, as
/// [`Sources::generated`] asks each of them: a `.rs` file with a python `#!` line is Python's and Rust's both. None for
/// a file no language holds.
pub(crate) fn generated_markers(path: &[u8], source: &[u8]) -> BTreeSet<u32> {
    let head = || source[..source.len().min(FIRST_LINE_BYTES)].to_vec();
    let held = LANGUAGES.into_iter().filter(|language| (language.holds)(path, &head));
    held.flat_map(|language| (language.generated_markers)(source)).collect()
}

/// The files whose directory, and those below it, are a Rust package and a Go module.
const CARGO_MANIFEST: &str = "Cargo.toml";
pub(crate) const GO_MANIFEST: &str = "go.mod";

/// The module path a go.mod's `module` line gives, bare or quoted, a comment after it allowed; None when it has none.
pub(crate) fn go_module_path(go_mod: &[u8]) -> Option<Vec<u8>> {
    go_mod.split(|&b| b == b'\n').find_map(|line| {
        let rest = line.trim_ascii().strip_prefix(b"module")?;
        if !rest.first().is_some_and(u8::is_ascii_whitespace) {
            return None;
        }
        let rest = rest.trim_ascii_start();
        let end = rest.windows(2).position(|w| w == b"//").unwrap_or(rest.len());
        let named = rest[..end].trim_ascii();
        let named = named.strip_prefix(b"\"").and_then(|n| n.strip_suffix(b"\"")).unwrap_or(named);
        (!named.is_empty()).then(|| named.to_vec())
    })
}

/// What git and the working tree hold of a change's files, for each [`Language`] to read its own from.
struct Stored<'a> {
    change: &'a Change,
    /// The contents at the base of each of the change's files that is a regular file there, by its base path.
    at_base: Blobs,
    /// The lines of its base the change removed from each file, by the file's path in the working tree.
    removed: ChangedLines,
    /// The base paths the change deletes or renames, where a project's file ([`Language::project`]) may have stood.
    gone: HashSet<PathBuf>,
}

impl<'a> Stored<'a> {
    /// Errs when git cannot list the base's tree or show a file of it.
    fn of(change: &'a Change) -> Result<Stored<'a>, Unjudged> {
        let base_paths: Vec<OsString> = change.files.iter().filter_map(|f| f.before.clone()).collect();
        let gone = change.files.iter().filter(|f| f.before != f.after).filter_map(|f| f.before.as_deref());
        Ok(Stored {
            change,
            at_base: regular_files_at_base(change, &base_paths)?.into_iter().map(|(p, b)| (p, b.into())).collect(),
            removed: removed_lines(&change.diff),
            gone: gone.map(PathBuf::from).collect(),
        })
    }

    /// Each file of the change that holds `language`'s source on a side, inside one of its projects where it has them
    /// ([`Language::project`]) and not generated ([`Language::generated`]), in the change's order, each such side read,
    /// with the bytes of each side read, and the base paths among them that held none of it by their name or first
    /// line, read all the same ([`Language::base_of_any_name`]). `among_tests(path, other, at_base)` says whether a
    /// side at `path`, the base's when `at_base`, whose other side, where the change gives it one, is at `other`, is
    /// among the language's tests as a whole, and is read as test code. Errs when such a file cannot be read in the
    /// working tree.
    fn files(
        &self,
        language: &Language,
        among_tests: &dyn Fn(&OsStr, Option<&OsStr>, bool) -> bool,
    ) -> Result<LanguageRead, Unjudged> {
        let change = self.change;
        let side = |path: &OsString, other: &Option<OsString>, source: &[u8], at_base: bool| {
            let among_tests = among_tests(path, other.as_deref(), at_base);
            Side { source: (language.read)(source, path, among_tests), path: path.clone(), among_tests }
        };
        let (mut out, mut bytes, mut bases_holding_none) = (vec![], SideBytes::default(), HashSet::new());
        for file in &change.files {
            let after = match file.after.as_ref().filter(|path| regular_file(&change.root.join(path))) {
                Some(path) => self.in_working_tree(path, language)?.map(|source| {
                    let after = side(path, &file.before, &source, false);
                    bytes.now.insert(path.clone(), source);
                    after
                }),
                None => None,
            };
            let whatever_it_holds = language.base_of_any_name && after.is_some();
            let before = file.before.as_ref().and_then(|path| {
                let (blob, holds) = self.at_base(path, language, whatever_it_holds)?;
                if !holds {
                    bases_holding_none.insert(path.clone());
                }
                let before = side(path, &file.after, blob, true);
                bytes.at_base.insert(path.clone(), Rc::clone(blob));
                Some(before)
            });
            if before.is_none() && after.is_none() {
                continue;
            }
            let lines =
                |from: &ChangedLines| file.after.as_ref().and_then(|p| from.get(p)).cloned().unwrap_or_default();
            out.push(ChangedFile { added: lines(&change.changed), removed: lines(&self.removed), before, after });
        }
        Ok(LanguageRead { files: out, bytes, bases_holding_none })
    }

    /// The bytes of the base's file at `path`, when it is a regular file there that holds `language`'s source or
    /// `whatever_it_holds`, lies in one of the language's projects ([`in_its_project`]) and is not generated
    /// ([`Language::generated`]), with whether it holds that source.
    fn at_base(&self, path: &OsStr, language: &Language, whatever_it_holds: bool) -> Option<(&Rc<[u8]>, bool)> {
        let blob = self.at_base.get(path)?;
        let holds = (language.holds)(path.as_bytes(), &|| blob[..blob.len().min(FIRST_LINE_BYTES)].to_vec());
        if (!whatever_it_holds && !holds) || !in_its_project(self.change, &self.gone, path, language) {
            return None;
        }
        Some((blob, holds)).filter(|(blob, _)| !language.generated(blob))
    }

    /// The bytes of the working tree's regular file at `path`, when it holds `language`'s source in one of its
    /// projects ([`holds_source`]) and is not generated ([`Language::generated`]).
    fn in_working_tree(&self, path: &OsStr, language: &Language) -> Result<Option<Vec<u8>>, Unjudged> {
        if !holds_source(self.change, &self.gone, path, language) {
            return Ok(None);
        }
        let full = self.change.root.join(path);
        let read = std::fs::read(&full);
        let unread = |e| Unjudged(format!("{} could not be read: {e}", text::shown_path(full.as_os_str())));
        let bytes = read.map_err(unread)?;
        Ok(Some(bytes).filter(|bytes| !language.generated(bytes)))
    }
}

/// One language's part of a change, as [`Stored::files`] reads it.
struct LanguageRead {
    /// Each file of the change that holds the language's source on a side, each such side read.
    files: Vec<ChangedFile>,
    /// The bytes of each side of `files`.
    bytes: SideBytes,
    /// The base paths of `files` that held none of the language's source by their name or first line, each read as
    /// the base of the language's file it became ([`Language::base_of_any_name`]).
    bases_holding_none: HashSet<OsString>,
}

/// Whether the working tree's file at `path`, from the tree's top, holds `language`'s source by its name or its first
/// line ([`Language::holds`]), in one of the language's projects where it has them ([`in_its_project`], `gone` as
/// there). A file that is not a regular one, or cannot be read, has no first line ([`head`]).
fn holds_source(change: &Change, gone: &HashSet<PathBuf>, path: &OsStr, language: &Language) -> bool {
    (language.holds)(path.as_bytes(), &|| head(&change.root.join(path))) && in_its_project(change, gone, path, language)
}

/// Whether the file at `path`, from `root`, a tree's top, holds the source of a language the gate reads, by its name
/// or, where the working tree has a regular file there, its first line ([`Language::holds`]), in one of the language's
/// projects or not.
pub(crate) fn names_source(root: &Path, path: &OsStr) -> bool {
    LANGUAGES.iter().any(|language| (language.holds)(path.as_bytes(), &|| head(&root.join(path))))
}

/// The first [`FIRST_LINE_BYTES`] bytes of the file at `full`, none for one that is not a regular file or cannot be
/// read: opening a FIFO, or a symlink to one, would block ([`Sources`]).
fn head(full: &Path) -> Vec<u8> {
    let mut head = vec![];
    let first = |file: std::fs::File| file.take(FIRST_LINE_BYTES as u64).read_to_end(&mut head);
    let read = regular_file(full).then(|| std::fs::File::open(full).and_then(first));
    if matches!(read, Some(Ok(_))) {
        head
    } else {
        vec![]
    }
}

/// Whether `path`, the path of a side that holds `language`'s source, lies in one of the language's projects
/// ([`in_project`], `gone` as there), as it must to be read as the language's where the language has them
/// ([`Language::project`]). It is asked after [`Language::holds`], which most paths fail by their name alone, as it
/// walks up the path's directories with a `stat` at each.
fn in_its_project(change: &Change, gone: &HashSet<PathBuf>, path: &OsStr, language: &Language) -> bool {
    language.project.is_none_or(|manifest| in_project(change, gone, path, manifest))
}

/// (path, bytes) of each of `paths`, each a path of the tree at `change`'s base, that is a regular file there, as
/// git's tree records it: not a symlink or a submodule. Errs when git cannot list the base's tree or show one of the
/// files.
pub(crate) fn regular_files_at_base(
    change: &Change,
    paths: &[OsString],
) -> Result<HashMap<OsString, Vec<u8>>, Unjudged> {
    if paths.is_empty() {
        return Ok(HashMap::new());
    }
    // The whole tree, listed once: naming the paths instead would put as many on one command line as the change
    // touches, more than the system allows (E2BIG) for a change to a large vendored tree.
    let listed = git::output(&change.root, &["ls-tree", "-r", "-z", "--full-tree", &change.base])?;
    let wanted: HashSet<&[u8]> = paths.iter().map(|p| p.as_bytes()).collect();
    // Each entry is `<mode> <type> <object>\t<path>`, NUL-ended; a regular file's mode is 100644 or 100755.
    let regular = listed.split(|&b| b == 0).filter(|entry| entry.starts_with(b"100"));
    let (mut found, mut objects) = (vec![], vec![]);
    for entry in regular {
        let Some(tab) = entry.iter().position(|&b| b == b'\t') else { continue };
        let (path, object) = (&entry[tab + 1..], entry[..tab].rsplit(|&b| b == b' ').next().unwrap_or_default());
        if wanted.contains(path) {
            found.push(OsStr::from_bytes(path).to_os_string());
            objects.push(object);
        }
    }
    Ok(found.into_iter().zip(git::objects(&change.root, &objects)?).collect())
}

/// Whether `path` is a regular file, not a symlink to one.
pub(crate) fn regular_file(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_file())
}

/// Whether a file named `manifest`, as a Cargo.toml or a go.mod, lies in the directory of `path`, from the tree's top,
/// or one above it up to the top: in the working tree, or at the base where the change deletes or renames it, as
/// `gone`, the base paths the change deletes or renames, says. One test serves both sides of a file, so a manifest
/// the change adds also places the file's base in a project. True too when one it looks for cannot be stat'ed, so that
/// no file goes unread for it; [`Sources::unstatable_manifests`] names it.
fn in_project(change: &Change, gone: &HashSet<PathBuf>, path: &OsStr, manifest: &str) -> bool {
    let now = project_dir(&change.root, path, manifest);
    !matches!(now, Ok(None)) || Path::new(path).ancestors().skip(1).any(|dir| gone.contains(&dir.join(manifest)))
}

/// The directory, from the top of the tree at `root`, empty for the top, of the project `path`, a path from there, lies
/// in: the nearest one above it, its own included, that holds a file named `manifest`, as a go.mod. None when no
/// directory up to the top holds one. Errs, as [`file_at`] does, when a nearer one than that cannot be stat'ed.
pub(crate) fn project_dir<'p>(root: &Path, path: &'p OsStr, manifest: &str) -> Result<Option<&'p Path>, Unstatable> {
    for dir in Path::new(path).ancestors().skip(1) {
        if file_at(root, &dir.join(manifest))? {
            return Ok(Some(dir));
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_is_marked_generated_by_a_comment_opening_with_at_generated_in_its_first_five_lines() {
        let python = [
            ("# @generated by protoc\n", true),
            ("#!/usr/bin/env python3\n#\n#  @generated\n", true),
            ("x = 1  # @generated\n", true),
            ("N = 10 // 3  # @generated\n", true),
            ("URL = \"http://x\"  # @generated\n", true),
            ("\n\n\n\n# @generated SignedSource<<0123>>\n", true),
            ("#!/usr/bin/env python3\n\n\n\n\"\"\"@generated\"\"\"\n", false),
            ("x@ @generated", false),
            ("# (@generated)\n", false),
            ("# see http://@generated\n", false),
            ("#! @generated\n", false),
            ("x = \"#\"  # @generated\n", true),
            ("// @generated\n", false),
            ("\n\n\n\n\n# @generated\n", false),
            ("# @generated_by x\n", false),
            ("# x@generated.dev\n", false),
            ("# @Generated\n", false),
            ("\"\"\"\n# @generated\n\"\"\"\n", false),
            ("x = \"# @generated\"\n", false),
            ("# @generated by x\ndef broken(:\n", true),
            ("# @generated by x\nname = '\u{e9}'\n", true),
            ("", false),
        ];
        let rust = [
            ("// @generated\n", true),
            ("//! @generated by a tool\n", true),
            ("/// @generated\n", true),
            ("// This file is @generated by prost-build.\r\n", true),
            ("#![allow(clippy::all)] // @generated\n", true),
            ("//! Detects files tagged @generated by codegen tools.\n", false),
            ("//! # @generated files\n", false),
            ("/// # @generated\n", false),
            ("# @generated\n", false),
            ("//// @generated\n", false),
            ("const X: &str = \"//\"; // @generated\n", true),
            ("const X: &str = \"// @generated\";\n", false),
            ("const X: &str = r#\"\n// @generated\n\"#;\n", false),
            ("/* // @generated */\n", false),
            ("// @generated\nfn broken( {\n", true),
        ];
        for (language, cases) in [(&PYTHON, &python[..]), (&RUST, &rust[..])] {
            for &(source, generated) in cases {
                assert_eq!(language.generated(source.as_bytes()), generated, "{source:?}");
            }
        }
        // A file in an encoding other than UTF-8 is marked as any other.
        assert!(PYTHON.generated(b"# -*- coding: latin-1 -*-\n# @generated\nname = '\xe9'\n"));
    }

    #[test]
    fn a_go_mod_names_its_module_bare_or_quoted() {
        for (go_mod, module) in [
            ("module example.com/a\n", Some("example.com/a")),
            ("\tmodule  \"example.com/b\" // why\r\n", Some("example.com/b")),
            ("modules x\nmodule\n", None),
            ("go 1.22\n", None),
        ] {
            assert_eq!(go_module_path(go_mod.as_bytes()).as_deref(), module.map(str::as_bytes), "{go_mod:?}");
        }
    }
}
