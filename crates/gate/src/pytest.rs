//! Running pytest in a copy of a tree, for the checks that run a change's Python tests: which configuration each
//! test file takes, the run itself, and how pytest names a test in what it prints and in its JUnit report. The
//! Python is the judged project's (change::Change::python).

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::Duration;

use lang_python::Unit;
use regex::Regex;

use crate::paths::{file_at, rel_path, Unstatable};
use crate::process::{run_with, Extras, Finished};
use crate::report::Finding;
use crate::sources::{python_test, PythonChange, UnreadFiles};
use crate::text;

/// The changed tests a check runs: the line of each one's def, by its file's path and its qualified name, `test_f`
/// or `TestC.test_m`. The path is from the copy's top, or from a group's directory ([`Group::own`]).
pub type Tests = BTreeMap<(OsString, String), u32>;

/// The test functions and methods the change touched in the test files it left in the working tree
/// (PythonChange::changed_units, of the files gate.toml's `test-files.python` names): a unit whose own name starts
/// with `test`, to which the change added a line, or from which it removed one, between the statement before it and
/// its end. What lies above its def, such as its decorators and comments, may have changed it, and a decorator
/// replaced or removed leaves no line of the def itself changed; lines removed right after its last line count too,
/// though they may have been the blank lines below it. And each such file that could not be read or parsed.
pub fn changed_tests(python: &PythonChange) -> (Tests, UnreadFiles) {
    let in_scope = |path: &OsStr| python_test(&python.change.settings, path);
    let (units, unreadable) = python.changed_units(in_scope, |unit, added, removal_points| {
        added.iter().any(|&n| unit.floor < n && n <= unit.lines.last)
            || removal_points.iter().any(|&n| unit.floor <= n && n <= unit.lines.last)
    });
    let named_test = |unit: &Unit| unit.name.rsplit('.').next().is_some_and(|own| own.starts_with("test"));
    let tests = units.into_iter().filter(|(_, unit)| named_test(unit));
    (tests.map(|(path, unit)| ((path, unit.name), unit.line)).collect(), unreadable)
}

/// How the gate runs pytest in a copy of a tree: with which Python, where, and by what configuration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Setup {
    /// The program that runs Python, as change::Change::python names it.
    pub python: PathBuf,
    /// pytest's rootdir, the configuration's directory, from which its node ids and reports name paths. Absolute.
    pub root: PathBuf,
    /// The configuration file, given with `-c`, so that pytest looks for none above the copy. Absolute.
    pub inifile: PathBuf,
    /// The copy's top directory: where pytest runs, so that `python -m` puts it on the path, and above which no
    /// conftest.py is imported. `root` is it or lies under it.
    pub top: PathBuf,
}

impl Setup {
    /// `root`, by its path in the copy; empty for the top.
    fn place(&self) -> PathBuf {
        let place = rel_path(&self.root, &self.top);
        if place == Path::new(".") {
            PathBuf::new()
        } else {
            place
        }
    }

    /// `name`, a test file's path or a node id from `root`, as pytest is to be given it, run from `top`.
    pub fn argument(&self, name: &OsStr) -> OsString {
        self.place().join(name).into_os_string()
    }
}

/// Test files, or directories of them, that take one pytest configuration, as [`groups`] finds them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Group {
    /// How to run them, rooted at the configuration's directory.
    pub setup: Setup,
    /// The files and directories, by their paths in the copy.
    pub paths: BTreeSet<OsString>,
}

impl Group {
    /// Those of `tests`, keyed by their paths in the copy, whose files are the group's, keyed by their paths from the
    /// group's directory, as pytest names them run there.
    pub fn own(&self, tests: &Tests) -> Tests {
        let place = self.setup.place();
        let from_place = |path: &OsString| match path.as_bytes().strip_prefix(place.as_os_str().as_bytes()) {
            // Every file of the group lies under its directory, so what follows the directory's path is a slash.
            Some(rest) if !place.as_os_str().is_empty() => OsStr::from_bytes(&rest[1.min(rest.len())..]).to_os_string(),
            _ => path.clone(),
        };
        let own = tests.iter().filter(|((path, _), _)| self.paths.contains(path));
        own.map(|((path, name), line)| ((from_place(path), name.clone()), *line)).collect()
    }

    /// `finding`, its path one from the group's directory or None, with its path in the copy instead.
    pub fn in_tree(&self, finding: Finding) -> Finding {
        let path = finding.path.map(|path| self.setup.argument(&path));
        Finding { path, ..finding }
    }

    /// The group's tests, as a finding about all of them names them when the change's tests fall in more than one
    /// group: by their configuration file's path in the copy.
    pub fn label(&self) -> String {
        match self.inifile_in_tree() {
            Some(inifile) => format!("the changed tests configured by {}", text::shown_path(inifile.as_os_str())),
            None => "the changed tests with no pytest configuration".into(),
        }
    }

    /// The group's configuration file by its path in the copy; None for the empty one [`groups`] writes beside it.
    pub fn inifile_in_tree(&self) -> Option<PathBuf> {
        // The empty configuration is the one file given with -c that lies outside the copy.
        let in_tree = self.setup.inifile.starts_with(&self.setup.top);
        in_tree.then(|| rel_path(&self.setup.inifile, &self.setup.top))
    }
}

/// Test files, or directories of them, whose pytest configuration cannot be told, as [`groups`] finds them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unplaced {
    /// A clause that names the file that may configure them, by its path in the copy, and says why it is not known to.
    pub why: String,
    /// The files and directories, by their paths in the copy.
    pub paths: BTreeSet<OsString>,
}

/// Test files, or directories of them, by the pytest configuration they take, as [`groups`] finds them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Grouping {
    /// Those whose configuration is known, in the order of their directories.
    pub groups: Vec<Group>,
    /// Those whose configuration is not, in the order of the files that may configure them.
    pub unplaced: Vec<Unplaced>,
}

impl Grouping {
    /// Each of `groups` with how a finding about all of its tests names them: by their configuration, or None when
    /// they are all the changed tests, the group being the only one and nothing `unplaced`.
    pub fn labelled(&self) -> Vec<(&Group, Option<String>)> {
        let several = self.groups.len() + self.unplaced.len() > 1;
        self.groups.iter().map(|group| (group, several.then(|| group.label()))).collect()
    }
}

/// `paths`, test files or directories by their paths in `tree`, a copy of a tree, "" for its top, grouped by the
/// configuration pytest takes for each, to run with `python`: the one [`inifile`] finds in the file's directory, or
/// in the directory itself, else in the nearest directory above it that has one, up to `tree`'s top and never above
/// it, as pytest 9's `locate_config` walks up from the paths it is given (its `_pytest/config/findpaths.py`). Those
/// for which it would have to pass a file that cannot be stat'ed are `unplaced`, and the others grouped as without
/// them. Paths with none share an empty pytest.ini that this writes in `tmp`, the private directory beside the copy, so
/// that pytest, given it with `-c`, looks for none above the copy, where another account may write. Errs, a clause,
/// when that file cannot be written, or `tmp` has one already.
pub fn groups(python: &Path, tree: &Path, tmp: &Path, paths: &BTreeSet<OsString>) -> Result<Grouping, String> {
    let mut read = HashMap::new();
    // The paths under each configuration, by its directory's path in the tree; those with none under "".
    let mut found: BTreeMap<OsString, (Option<PathBuf>, BTreeSet<OsString>)> = BTreeMap::new();
    let mut unplaced: BTreeMap<Unstatable, BTreeSet<OsString>> = BTreeMap::new();
    for path in paths {
        match nearest_inifile(tree, Path::new(path), &mut read) {
            Ok(nearest) => {
                let (place, own) = nearest.map(|(dir, own)| (dir.into(), Some(own))).unwrap_or_default();
                found.entry(place).or_insert_with(|| (own, BTreeSet::new())).1.insert(path.clone());
            }
            Err(unstatable) => {
                unplaced.entry(unstatable).or_default().insert(path.clone());
            }
        }
    }
    let mut out = Grouping::default();
    for (place, (own, members)) in found {
        let inifile = match own {
            Some(own) => own,
            None => empty_ini(tmp).map_err(|e| format!("could not write an empty pytest configuration: {e}"))?,
        };
        let setup = Setup { python: python.to_path_buf(), root: tree.join(place), inifile, top: tree.to_path_buf() };
        out.groups.push(Group { setup, paths: members });
    }
    let why = |unstatable: Unstatable| format!("cannot stat pytest's configuration {unstatable}");
    out.unplaced = unplaced.into_iter().map(|(file, paths)| Unplaced { why: why(file), paths }).collect();
    Ok(out)
}

/// The configuration [`groups`] says pytest takes for `path`, a test file or directory of `tree`, with the directory
/// that holds it, by its path in the tree; None when no directory up to the tree's top has one. `read` keeps what
/// [`inifile`] gave for each directory asked about, by its path in the tree, from one call to the next. Errs, as
/// [`inifile`] does, for a candidate that cannot be stat'ed and is nearer than any configuration.
fn nearest_inifile<'p>(
    tree: &Path,
    path: &'p Path,
    read: &mut HashMap<&'p Path, Result<Option<PathBuf>, Unstatable>>,
) -> Result<Option<(&'p Path, PathBuf)>, Unstatable> {
    let above_a_file = usize::from(!tree.join(path).is_dir());
    for dir in path.ancestors().skip(above_a_file) {
        if let Some(own) = read.entry(dir).or_insert_with(|| inifile(tree, dir)).clone()? {
            return Ok(Some((dir, own)));
        }
    }
    Ok(None)
}

/// The PYTHONPATH of a pytest run in the copy whose top is `tree`: the copy's import roots, its top and its src/ when
/// it has one, then `more`, then the gate's own PYTHONPATH when it has one; so the copy's code is imported ahead of
/// site-packages, and ahead of what an editable install puts there, which would import the code of the tree the copy
/// was made from.
pub fn copy_python_path(tree: &Path, more: &[&OsStr]) -> OsString {
    let src = tree.join("src");
    let mut roots = vec![tree.as_os_str()];
    roots.extend(src.is_dir().then_some(src.as_os_str()));
    roots.extend(more);
    let inherited = std::env::var_os("PYTHONPATH").filter(|inherited| !inherited.is_empty());
    roots.extend(inherited.as_deref());
    roots.join(OsStr::new(":"))
}

/// The path of an empty pytest.ini that this writes in `tmp`, where none is yet.
fn empty_ini(tmp: &Path) -> std::io::Result<PathBuf> {
    let path = tmp.join("pytest.ini");
    std::fs::File::create_new(&path)?;
    Ok(path)
}

/// The file in `dir`, a directory from the top of `tree`, that pytest 9 takes its configuration from when run there:
/// the first of pytest.toml, .pytest.toml, pytest.ini and .pytest.ini, a pyproject.toml with a `[tool.pytest]` table
/// that is not empty, a tox.ini with a `[pytest]` section and a setup.cfg with `[tool:pytest]`, as pytest's
/// `locate_config` orders them. None when it has none. A candidate that cannot be read or parsed is taken, so that
/// pytest reports what is wrong with it. Errs, as [`file_at`] does, for a candidate that cannot be stat'ed.
fn inifile(tree: &Path, dir: &Path) -> Result<Option<PathBuf>, Unstatable> {
    /// An ini file's section lines, each `[name]` with its name captured.
    static SECTION: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?m)^\[\s*([^]\n]*?)\s*]").expect("a regex"));
    for name in ["pytest.toml", ".pytest.toml", "pytest.ini", ".pytest.ini", "pyproject.toml", "tox.ini", "setup.cfg"] {
        if !file_at(tree, &dir.join(name))? {
            continue;
        }
        let path = tree.join(dir).join(name);
        let section = match name {
            "pyproject.toml" => None,
            "tox.ini" => Some("pytest"),
            "setup.cfg" => Some("tool:pytest"),
            _ => return Ok(Some(path)),
        };
        let Ok(source) = std::fs::read_to_string(&path) else { return Ok(Some(path)) };
        let configures = match section {
            Some(section) => SECTION.captures_iter(&source).any(|found| &found[1] == section),
            None => match source.parse::<toml::Table>() {
                // An empty [tool.pytest] table is not one; an empty [tool.pytest.ini_options] is, and fills it.
                Ok(table) => table.get("tool").and_then(|tool| tool.get("pytest")).is_some_and(truthy),
                Err(_) => true,
            },
        };
        if configures {
            return Ok(Some(path));
        }
    }
    Ok(None)
}

/// Whether Python takes the TOML `value` for true: not an empty table, array or string, zero or false.
pub(crate) fn truthy(value: &toml::Value) -> bool {
    match value {
        toml::Value::Table(table) => !table.is_empty(),
        toml::Value::Array(array) => !array.is_empty(),
        toml::Value::String(string) => !string.is_empty(),
        toml::Value::Integer(n) => *n != 0,
        toml::Value::Float(n) => *n != 0.0,
        toml::Value::Boolean(b) => *b,
        toml::Value::Datetime(_) => true,
    }
}

/// A pytest run that told nothing: it could not start, was stopped or exited with a status the caller did not expect.
#[derive(Debug)]
pub struct Problem {
    /// What went wrong, as a clause a finding can open with: "pytest, collecting the changed tests, exited with
    /// status 4: ...".
    pub clause: String,
    /// What the run printed until its timeout stopped it; None for any other problem.
    pub stopped: Option<Finished>,
}

/// pytest run by `setup` with `args` after the gate's own, for at most `timeout`, and what it printed; a
/// [`Problem`], its clause naming `doing`, as "collecting the changed tests", when it could not start, took longer
/// than `timeout` or exited with a status outside `ok`. Status 0 is all passed, 1 some failed.
///
/// It runs at `setup.top` as process::run_with runs a tool, killed at once at the timeout, with `env`'s variables
/// beside process::tool_env's: at verbosity -1, for test cases too, without its cache, taking no configuration but
/// `setup.inifile` and no conftest.py from above `setup.top`, its output unbuffered, so that what it printed before
/// a kill is whole. pytest writes a name that is not UTF-8 as its bytes, so the node ids in its output hold paths as
/// git's do, and only `\n` ends a line. pytest-randomly 5.0.0 cannot shuffle such a name: under `-p randomly` pytest
/// stops with an internal error.
pub fn run(
    setup: &Setup,
    doing: &str,
    args: &[OsString],
    timeout: Duration,
    ok: &[i32],
    env: &[(&str, &OsStr)],
) -> Result<Finished, Problem> {
    // --verbosity sets the level outright, and pytest reads the project's addopts and PYTEST_ADDOPTS before the
    // command line, so a -v or -q of theirs cannot change what the collection prints. The list of collected tests
    // follows verbosity_test_cases where the project's configuration sets it, and -o overrides that; in pytest 9.0
    // no other option changes the list.
    // Without -c pytest looks for its configuration in every directory above the test files, and the copy is in a
    // temporary directory another account may write to, along with a conftest.py beside it: -c ends that search,
    // and --confcutdir keeps conftest.py files above the copy from being imported.
    let mut argv: Vec<&OsStr> = vec![setup.python.as_os_str()];
    argv.extend(["-m", "pytest", "-p", "no:cacheprovider", "-c"].map(OsStr::new));
    argv.extend([setup.inifile.as_os_str(), OsStr::new("--rootdir"), setup.root.as_os_str()]);
    argv.extend([OsStr::new("--confcutdir"), setup.top.as_os_str()]);
    argv.extend(["--verbosity=-1", "-o", "verbosity_test_cases=-1"].map(OsStr::new));
    argv.extend(args.iter().map(OsString::as_os_str));
    let mut all_env = env.to_vec();
    let unbuffered = [("PYTHONUNBUFFERED", "1"), ("PYTHONIOENCODING", "utf-8:surrogateescape")];
    all_env.extend(unbuffered.map(|(name, set_to)| (name, OsStr::new(set_to))));
    let extras = Extras { env: &all_env, ..Extras::default() };
    let finished = match run_with(&argv, &setup.top, timeout, &extras) {
        Ok(finished) => finished,
        Err(e) => {
            let python = text::shown_path(setup.python.as_os_str());
            let clause = format!("could not start pytest with the Python `{python}`, {doing}: {e}");
            return Err(Problem { clause, stopped: None });
        }
    };
    if finished.stopped {
        let clause = format!("pytest, {doing}, did not finish within {} seconds", timeout.as_secs_f64());
        return Err(Problem { clause, stopped: Some(finished) });
    }
    if !ok.contains(&finished.status) {
        let clause = format!("pytest, {doing}, exited with status {}: {}", finished.status, finished.said());
        return Err(Problem { clause, stopped: None });
    }
    Ok(finished)
}

/// The path, the qualified name and the parameters of the pytest node id `id`, such as `tests/t.py`,
/// `TestX.test_y` and `[a::b]` for `tests/t.py::TestX::test_y[a::b]`; "" for a node without parameters. As pytest's
/// JUnit report splits it: the parameters start at the first `[`, and only the `::` before them separate names. The
/// qualified name is the one lang_python::Unit gives the test; it and the parameters are written by text::lossless.
pub fn node_parts(id: &OsStr) -> (OsString, String, String) {
    let id = id.as_bytes();
    let (head, params) = id.split_at(id.iter().position(|&b| b == b'[').unwrap_or(id.len()));
    let mut names: Vec<&[u8]> = vec![];
    let mut rest = head;
    while let Some(at) = rest.windows(2).position(|pair| pair == b"::") {
        names.push(&rest[..at]);
        rest = &rest[at + 2..];
    }
    names.push(rest);
    let path = OsString::from_vec(names.remove(0).to_vec());
    (path, text::lossless(&names.join(&b"."[..])), text::lossless(params))
}

/// How junit::junit_outcomes names the test of the pytest node id `id`: pytest's JUnit classname, the path dotted
/// without its `.py` and the classes after it, then a dot and the test's name with its parameters, as pytest's
/// `mangle_test_address` makes them, without the dots that a path under a hidden directory opens with, as
/// junit::junit_outcomes leaves them out.
pub fn junit_case(id: &OsStr) -> String {
    let (path, name, params) = node_parts(id);
    let module = text::shown_path(&path);
    let module = module.strip_suffix(".py").unwrap_or(&module).replace('/', ".");
    let module = module.trim_start_matches('.');
    if name.is_empty() {
        return format!("{module}{params}");
    }
    format!("{module}.{name}{params}")
}

/// The pytest node ids of `tests`, keyed by their paths from `setup`'s root, one per parameter set and sorted, as
/// `setup` collects them within `timeout`, given `env` as [`run`] is; a test pytest does not collect, as a method of a
/// class it takes for no test class, has none. A [`Problem`] when it could not collect them.
pub fn collect(
    setup: &Setup,
    tests: &Tests,
    timeout: Duration,
    env: &[(&str, &OsStr)],
) -> Result<Vec<OsString>, Problem> {
    let doing = "collecting the changed tests";
    let files: BTreeSet<&OsString> = tests.keys().map(|(path, _)| path).collect();
    // Without pytest-randomly, which only shuffles the list, and cannot hash a node id that is not UTF-8.
    let mut args: Vec<OsString> = ["-p", "no:randomly", "--collect-only"].map(OsString::from).into();
    args.extend(files.into_iter().map(|file| setup.argument(file)));
    // Exit status 5: pytest collected no test from the files, as for a file of helpers named test_*.
    let collected = run(setup, doing, &args, timeout, &[0, 5], env)?;
    listed_tests(&collected, doing, tests).map_err(|clause| Problem { clause, stopped: None })
}

/// The node ids, one per parameter set and sorted, of those of `tests` that `collected`, a `pytest --collect-only`
/// that [`run`] ran, listed; `tests` are keyed by their paths from the run's rootdir. Errs as [`listed_node_ids`]
/// does, when it listed no node id of their files.
pub fn listed_tests(collected: &Finished, doing: &str, tests: &Tests) -> Result<Vec<OsString>, String> {
    let files: BTreeSet<&OsStr> = tests.keys().map(|(path, _)| path.as_os_str()).collect();
    let ids = listed_node_ids(collected, doing, |file| files.contains(file))?;
    let wanted = |id: &OsString| {
        let (path, name, _) = node_parts(id);
        tests.contains_key(&(path, name))
    };
    Ok(ids.into_iter().filter(wanted).collect())
}

/// The node ids, sorted, that `collected`, a `pytest --collect-only` that [`run`] ran at verbosity -1, listed of the
/// files `of_file` accepts, each given as its path from the run's rootdir. Errs with the problem, a clause naming
/// `doing`, when it exited with status 0 but listed no such node id in a form the gate can read.
pub fn listed_node_ids(
    collected: &Finished,
    doing: &str,
    of_file: impl Fn(&OsStr) -> bool,
) -> Result<BTreeSet<OsString>, String> {
    // pytest lists one node id a line, unindented, before its summary; a warnings summary repeats some, indented or
    // not. A collection that found tests but listed none in that form cannot be judged.
    let named = |line: &&[u8]| {
        line.first().is_some_and(|b| !b.is_ascii_whitespace()) && line.windows(2).any(|pair| pair == b"::")
    };
    let ids: BTreeSet<OsString> = collected
        .stdout
        .split(|&b| b == b'\n')
        .filter(named)
        .map(|line| OsString::from_vec(line.to_vec()))
        .filter(|id| of_file(&node_parts(id).0))
        .collect();
    if collected.status == 0 && ids.is_empty() {
        return Err(format!("pytest, {doing}, printed no node id the gate could read: {}", collected.said()));
    }
    Ok(ids)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scratch::ScratchDir;

    /// Writes `contents` to `path` under `dir`, with the directories above it.
    fn write(dir: &Path, path: &str, contents: &str) {
        let path = dir.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, contents).unwrap();
    }

    fn printed(status: i32, stdout: &str) -> Finished {
        Finished { status, stdout: stdout.into(), stderr: vec![], stopped: false }
    }

    #[test]
    fn a_node_id_is_a_path_the_names_after_it_and_the_parameters() {
        let parts = |id: &str| {
            let (path, name, params) = node_parts(OsStr::new(id));
            (path.into_string().unwrap(), name, params)
        };
        let strings = |(a, b, c): (&str, &str, &str)| (a.to_string(), b.to_string(), c.to_string());
        assert_eq!(parts("tests/t.py::TestX::test_y[a::b]"), strings(("tests/t.py", "TestX.test_y", "[a::b]")));
        assert_eq!(parts("t.py::test_y"), strings(("t.py", "test_y", "")));
        assert_eq!(parts("t.py"), strings(("t.py", "", "")));
        assert_eq!(junit_case(OsStr::new("tests/t.py::TestX::test_y[a::b]")), "tests.t.TestX.test_y[a::b]");
        assert_eq!(junit_case(OsStr::new("t.py::test_y")), "t.test_y");
    }

    #[test]
    fn the_configuration_is_the_first_file_pytest_would_take() {
        let dir = ScratchDir::new();
        assert_eq!(inifile(&dir, Path::new("")).unwrap(), None);
        write(&dir, "setup.cfg", "[metadata]\nname = x\n");
        write(&dir, "tox.ini", "[tox]\n");
        write(&dir, "pyproject.toml", "[tool.pytest]\n[tool.ruff]\n");
        assert_eq!(inifile(&dir, Path::new("")).unwrap(), None);
        write(&dir, "setup.cfg", "[metadata]\n[ tool:pytest ]\n");
        assert_eq!(inifile(&dir, Path::new("")).unwrap(), Some(dir.join("setup.cfg")));
        write(&dir, "tox.ini", "[tox]\n[pytest]\n");
        assert_eq!(inifile(&dir, Path::new("")).unwrap(), Some(dir.join("tox.ini")));
        write(&dir, "pyproject.toml", "[tool.pytest.ini_options]\n");
        assert_eq!(inifile(&dir, Path::new("")).unwrap(), Some(dir.join("pyproject.toml")));
        write(&dir, "pyproject.toml", "[tool.ruff]\n");
        assert_eq!(inifile(&dir, Path::new("")).unwrap(), Some(dir.join("tox.ini")));
        // One that cannot be parsed is taken, for pytest to say what is wrong with it.
        write(&dir, "pyproject.toml", "[tool\n");
        assert_eq!(inifile(&dir, Path::new("")).unwrap(), Some(dir.join("pyproject.toml")));
        write(&dir, ".pytest.ini", "");
        assert_eq!(inifile(&dir, Path::new("")).unwrap(), Some(dir.join(".pytest.ini")));
    }

    #[test]
    fn the_configuration_is_found_as_pytest_finds_it() {
        // Each case is the files of a directory, and the one pytest takes its configuration from.
        type Files = [(&'static str, &'static str)];
        let cases: [(&Files, Option<&str>); 10] = [
            (&[], None),
            (&[("pyproject.toml", "[project]\n"), ("tox.ini", "[tox]\n"), ("setup.cfg", "[metadata]\n")], None),
            (&[("pyproject.toml", "[tool.pytest]\n")], None),
            (&[("pyproject.toml", "[tool.pytest.ini_options]\n"), ("pytest.ini", "")], Some("pytest.ini")),
            (&[("pyproject.toml", "[tool.pytest.ini_options]\n"), ("tox.ini", "[pytest]\n")], Some("pyproject.toml")),
            (&[("pyproject.toml", "[tool.pytest]\naddopts = []\n")], Some("pyproject.toml")),
            (&[("tox.ini", "[pytest]\n"), ("setup.cfg", "[tool:pytest]\n")], Some("tox.ini")),
            (&[("tox.ini", "[tool:pytest]\n"), ("setup.cfg", "[tool:pytest]\n")], Some("setup.cfg")),
            (&[(".pytest.ini", ""), ("pytest.toml", "")], Some("pytest.toml")),
            (&[("pyproject.toml", "not toml [")], Some("pyproject.toml")),
        ];
        for (files, expected) in cases {
            let dir = ScratchDir::new();
            for (name, contents) in files {
                write(&dir, name, contents);
            }
            assert_eq!(inifile(&dir, Path::new("")).unwrap(), expected.map(|name| dir.join(name)), "{files:?}");
        }
    }

    #[test]
    fn a_group_s_label_names_its_configuration_or_its_lack_of_one() {
        let group = |inifile: &str| {
            let top = PathBuf::from("/w/tree");
            let setup = Setup { python: "py".into(), root: top.clone(), inifile: inifile.into(), top };
            Group { setup, paths: BTreeSet::new() }
        };
        assert_eq!(group("/w/pytest.ini").label(), "the changed tests with no pytest configuration");
        assert_eq!(group("/w/tree/..ci/pytest.ini").label(), "the changed tests configured by ..ci/pytest.ini");
        assert_eq!(group("/w/tree/b/tox.ini").label(), "the changed tests configured by b/tox.ini");
    }

    #[test]
    fn a_run_that_tells_nothing_is_a_problem_that_says_why() {
        use std::os::unix::fs::PermissionsExt;
        let dir = ScratchDir::new();
        // A Python that is a shell script, running `script` whatever it is asked.
        let run_script = |script: &str, timeout: u64| {
            let python = dir.join("python");
            std::fs::write(&python, format!("#!/bin/sh\n{script}\n")).unwrap();
            std::fs::set_permissions(&python, std::fs::Permissions::from_mode(0o755)).unwrap();
            let (root, inifile, top) = (dir.to_path_buf(), dir.join("pytest.ini"), dir.to_path_buf());
            let setup = Setup { python, root, inifile, top };
            run(&setup, "collecting", &[], Duration::from_secs(timeout), &[0, 5], &[])
        };
        assert_eq!(run_script("echo listed; exit 5", 10).unwrap().stdout, b"listed\n");
        let failed = run_script("echo 'ERROR: usage' >&2; exit 4", 10).unwrap_err();
        assert_eq!(failed.clause, "pytest, collecting, exited with status 4: ERROR: usage");
        assert!(failed.stopped.is_none());
        let late = run_script("echo started; exec sleep 30", 1).unwrap_err();
        assert_eq!(late.clause, "pytest, collecting, did not finish within 1 seconds");
        assert_eq!(late.stopped.unwrap().stdout, b"started\n");
        let python = dir.join("none");
        let setup = Setup { python, root: dir.to_path_buf(), inifile: dir.join("pytest.ini"), top: dir.to_path_buf() };
        let missing = run(&setup, "collecting", &[], Duration::from_secs(10), &[0], &[]).unwrap_err();
        let named = format!("could not start pytest with the Python `{}`, collecting: ", dir.join("none").display());
        assert_eq!(missing.clause, format!("{named}No such file or directory (os error 2)"));
    }

    #[test]
    fn an_empty_configuration_that_cannot_be_written_is_an_error() {
        // Only the error is held here: the checks make a finding of it, but no run of the gate can be made to fail
        // writing into the directory it has made.
        let dir = ScratchDir::new();
        let (tree, tmp) = (dir.join("tree"), dir.join("tmp"));
        write(&tree, "test_top.py", "");
        let paths: BTreeSet<OsString> = [OsString::from("test_top.py")].into();
        // No directory to write it in.
        let why = |e: &str| Err(format!("could not write an empty pytest configuration: {e}"));
        let written = || groups(Path::new("py"), &tree, &tmp, &paths).map(|_| ());
        assert_eq!(written(), why("No such file or directory (os error 2)"));
        // One is there already, which may be another's.
        write(&tmp, "pytest.ini", "[pytest]\n");
        assert_eq!(written(), why("File exists (os error 17)"));
        // A tree with a configuration of its own needs none written.
        write(&tree, "pytest.ini", "");
        let found = groups(Path::new("py"), &tree, &tmp, &paths).unwrap().groups;
        assert_eq!(found.iter().map(|g| g.setup.inifile.clone()).collect::<Vec<_>>(), [tree.join("pytest.ini")]);
    }

    #[test]
    fn a_configuration_that_cannot_be_stat_ed_leaves_its_tests_alone_unplaced_unless_a_file_before_it_decides() {
        let dir = ScratchDir::new();
        let (tree, tmp) = (dir.join("tree"), dir.join("tmp"));
        std::fs::create_dir_all(&tmp).unwrap();
        write(&tree, "pytest.ini", "");
        for path in ["a/test_a.py", "a/deep/test_d.py", "test_top.py"] {
            write(&tree, path, "");
        }
        std::os::unix::fs::symlink("tox.ini", tree.join("a/tox.ini")).unwrap();
        let paths: BTreeSet<OsString> = ["a/test_a.py", "a/deep/test_d.py", "test_top.py"].map(OsString::from).into();
        let found = || groups(Path::new("py"), &tree, &tmp, &paths).unwrap();
        let eloop = std::fs::metadata(tree.join("a/tox.ini")).unwrap_err();
        let unplaced = Unplaced {
            why: format!("cannot stat pytest's configuration `a/tox.ini`: {eloop}"),
            paths: ["a/deep/test_d.py", "a/test_a.py"].map(OsString::from).into(),
        };
        let grouping = found();
        assert_eq!(grouping.unplaced, [unplaced]);
        let labelled: Vec<_> = grouping.labelled().into_iter().map(|(g, label)| (g.paths.clone(), label)).collect();
        let label = "the changed tests configured by pytest.ini".to_string();
        assert_eq!(labelled, [([OsString::from("test_top.py")].into(), Some(label))]);
        write(&tree, "a/pytest.ini", "");
        let inifiles: Vec<PathBuf> = found().groups.into_iter().map(|g| g.setup.inifile).collect();
        assert_eq!((inifiles, found().unplaced), (vec![tree.join("pytest.ini"), tree.join("a/pytest.ini")], vec![]));
    }

    #[test]
    fn test_files_are_grouped_by_the_nearest_configuration_above_them() {
        let dir = ScratchDir::new();
        let (tree, tmp) = (dir.join("tree"), dir.join("tmp"));
        std::fs::create_dir_all(&tmp).unwrap();
        write(&tree, "a/pytest.ini", "");
        write(&tree, "a/b/tox.ini", "[tox]\n");
        for path in ["a/b/test_deep.py", "a/test_a.py", "test_top.py", "c/test_c.py"] {
            write(&tree, path, "");
        }
        let paths: BTreeSet<OsString> =
            ["a/b/test_deep.py", "a/test_a.py", "test_top.py", "c/test_c.py"].map(OsString::from).into();
        let grouping = groups(Path::new("py"), &tree, &tmp, &paths).unwrap();
        let found = &grouping.groups;
        let files = |g: &Group| -> Vec<String> { g.paths.iter().map(|p| text::shown_path(p)).collect() };
        let shown: Vec<(PathBuf, PathBuf, Vec<String>)> =
            found.iter().map(|g| (g.setup.root.clone(), g.setup.inifile.clone(), files(g))).collect();
        assert_eq!(
            shown,
            [
                (tree.clone(), tmp.join("pytest.ini"), vec!["c/test_c.py".to_string(), "test_top.py".into()]),
                (tree.join("a"), tree.join("a/pytest.ini"), vec!["a/b/test_deep.py".into(), "a/test_a.py".into()]),
            ]
        );
        assert_eq!(
            grouping.labelled().into_iter().map(|(_, label)| label).collect::<Vec<_>>(),
            [
                Some("the changed tests with no pytest configuration".to_string()),
                Some("the changed tests configured by a/pytest.ini".to_string()),
            ]
        );
        let alone = Grouping { groups: vec![found[1].clone()], unplaced: vec![] };
        assert_eq!(alone.labelled(), [(&found[1], None)]);

        // A group names its tests from its own directory, and its findings from the copy's top.
        let tests: Tests =
            [(("a/b/test_deep.py".into(), "test_x".to_string()), 3), (("test_top.py".into(), "test_y".to_string()), 1)]
                .into();
        assert_eq!(found[1].own(&tests), [(("b/test_deep.py".into(), "test_x".to_string()), 3)].into());
        assert_eq!(found[0].own(&tests), [(("test_top.py".into(), "test_y".to_string()), 1)].into());
        assert_eq!(found[1].setup.argument(OsStr::new("b/test_deep.py::test_x")), "a/b/test_deep.py::test_x");
        assert_eq!(found[0].setup.argument(OsStr::new("test_top.py")), "test_top.py");
        let finding = |path: Option<&str>| crate::copies::finding(path.map(OsStr::new), Some(3), "r", "m".into());
        assert_eq!(found[1].in_tree(finding(Some("b/test_deep.py"))), finding(Some("a/b/test_deep.py")));
        assert_eq!(found[1].in_tree(finding(None)), finding(None));
        // The empty configuration is written once: a second grouping beside the same copy cannot.
        assert!(groups(Path::new("py"), &tree, &tmp, &paths).is_err());
    }

    #[test]
    fn a_directory_takes_the_configuration_found_from_itself_up() {
        let dir = ScratchDir::new();
        let (tree, tmp) = (dir.join("tree"), dir.join("tmp"));
        std::fs::create_dir_all(&tmp).unwrap();
        write(&tree, "tox.ini", "[pytest]\n");
        write(&tree, "tests/pytest.ini", "");
        write(&tree, "tests/unit/test_u.py", "");
        let inifiles = |paths: &[&str]| -> Vec<PathBuf> {
            let paths: BTreeSet<OsString> = paths.iter().map(OsString::from).collect();
            groups(Path::new("py"), &tree, &tmp, &paths).unwrap().groups.into_iter().map(|g| g.setup.inifile).collect()
        };
        assert_eq!(inifiles(&["tests"]), [tree.join("tests/pytest.ini")]);
        assert_eq!(inifiles(&["tests/unit", "tests/unit/test_u.py"]), [tree.join("tests/pytest.ini")]);
        assert_eq!(inifiles(&[""]), [tree.join("tox.ini")]);
        assert_eq!(inifiles(&["", "tests"]), [tree.join("tox.ini"), tree.join("tests/pytest.ini")]);
    }

    #[test]
    fn a_listing_s_node_ids_are_its_unindented_lines_that_name_a_test_of_the_files_asked_for() {
        let stdout = "t.py::test_a\nu.py::test_b\n\n  t.py::test_c: a warning\n\tt.py::test_d\n2 tests collected\n";
        let ids = |of_file: fn(&OsStr) -> bool| listed_node_ids(&printed(0, stdout), "collecting", of_file);
        assert_eq!(ids(|_| true).unwrap(), ["t.py::test_a", "u.py::test_b"].map(OsString::from).into());
        assert_eq!(ids(|file| file == "t.py").unwrap(), [OsString::from("t.py::test_a")].into());
        let listed = ids(|file| file == "v.py").unwrap_err();
        assert!(listed.starts_with("pytest, collecting, printed no node id the gate could read: "), "{listed}");
        // The only ids an indented line names do not count, and a collection of nothing names none.
        let indented = listed_node_ids(&printed(0, "  t.py::test_a\n"), "collecting", |_| true);
        assert!(indented.is_err(), "{indented:?}");
        assert_eq!(listed_node_ids(&printed(5, "no tests collected\n"), "collecting", |_| true), Ok(BTreeSet::new()));
    }

    #[test]
    fn the_listed_tests_are_the_wanted_ones_among_the_node_ids_printed() {
        let test = |name: &str, line: u32| ((OsString::from("t.py"), name.to_string()), line);
        let tests: Tests = [test("test_a", 1), test("T.test_b", 5)].into();
        let stdout = "t.py::test_a[1]\nt.py::test_a[0]\nt.py::T::test_b\nt.py::test_other\nu.py::test_a\n\
                      \n  t.py::test_a[0]: a warning\n3 tests collected in 0.01s\n";
        let ids = listed_tests(&printed(0, stdout), "collecting", &tests).unwrap();
        assert_eq!(ids, ["t.py::T::test_b", "t.py::test_a[0]", "t.py::test_a[1]"].map(OsString::from));
        let none = listed_tests(&printed(5, "no tests collected\n"), "collecting", &tests).unwrap();
        assert_eq!(none, Vec::<OsString>::new());
        assert_eq!(
            listed_tests(&printed(0, "<Module t.py>\n"), "collecting", &tests).unwrap_err(),
            "pytest, collecting, printed no node id the gate could read: <Module t.py>"
        );
    }

    #[test]
    fn a_test_under_a_hidden_directory_is_named_as_the_report_reader_names_its_case() {
        assert_eq!(junit_case(OsStr::new(".github/t/test_a.py::TestX::test_y[1]")), "github.t.test_a.TestX.test_y[1]");
    }
}
