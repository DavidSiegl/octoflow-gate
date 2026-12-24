//! The declared-dependencies check: the runtime dependencies a change adds to a Python project's or a Rust crate's
//! manifest that its code never imports, and the imports it adds to a Python project's code of packages the project
//! does not declare (docs/quality-gate.md, "Declared dependencies"). deptry and cargo-machete judge a whole tree; the
//! check keeps what they find of what the change added.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use serde::de::IgnoredAny;
use serde::Deserialize;
use toml::Spanned;

use crate::change::Change;
use crate::copies::{finding, in_working_tree_copy, sort_by_place, OnCopy, ScratchCopy};
use crate::paths::{file_at, normpath};
use crate::report::Finding;
use crate::sources::Sources;
use crate::text;
use crate::tool::tool_process;
use crate::Unjudged;

/// The program that finds a crate's unused dependencies, which the check finds on PATH.
const CARGO_MACHETE: &str = "cargo-machete";
/// The Python module that judges a Python project's dependencies, which the check runs in the change's Python.
const DEPTRY: &str = "deptry";

/// The findings to weigh on the dependencies `sources`' change declares and imports, in the order of their places
/// (copies::sort_by_place), each of the check's own rules:
///
/// - `unused`, at the line of a manifest that names a runtime dependency the change adds, by name, and the project's
///   code never imports: a distribution among `[project] dependencies` of a `pyproject.toml`, as deptry run in the
///   change's Python (Change::python) reads the project, or a crate among `[dependencies]` of a `Cargo.toml` with a
///   `[package]`, as cargo-machete reads the crate. A dependency is added when the manifest names it in the working
///   tree and did not at the base, under the manifest's base path where the change renames it, names compared as
///   [`normalised`]; every one a manifest the change adds names is added, and so is every one when the base's side
///   does not read as the manifest. Dev, optional, build and target-specific dependencies are not judged.
/// - `undeclared`, at a line the change adds to a project's Python code (sources::PythonChange::is_code) that imports
///   a package the project's `pyproject.toml` does not declare, as deptry says: one not installed in the change's
///   Python, or installed only as another package's dependency. An import of a dev dependency is none.
/// - `not-run`, on a manifest whose project or crate could not be judged, saying why: the change adds or edits it and
///   its working tree's side cannot be stat'ed or does not read as a manifest; it is a `pyproject.toml` that cannot be
///   stat'ed, which the change leaves alone, and what the change adds turns on it ([`python_projects`]); or deptry or
///   cargo-machete is missing, fails or gives no report the check can read; or, on no file, a copy of the working tree
///   that could not be made.
///
/// A Python project is the directory of a `pyproject.toml` with a `[project]` table, judged when the change adds a
/// dependency to it or a line to its Python code, each file belonging to the nearest such project above it; a crate is
/// the directory of a `Cargo.toml`, judged when the change adds a dependency to it. A manifest that settings'
/// `test-files.support` matches, as a fixture's, is neither. deptry and cargo-machete run in one copy of the working
/// tree (copies::in_working_tree_copy), only when a project or a crate is judged, each reading the project's own
/// configuration of it (`[tool.deptry]`, `[package.metadata.cargo-machete]`).
///
/// Errs as sources::Sources::trees does.
pub fn declared_dependencies(sources: &Sources) -> Result<Vec<Finding>, Unjudged> {
    let change = sources.change;
    let mut out = vec![];
    let mut pyprojects = judged_manifests(sources, PYPROJECT, &pyproject_dependencies)?;
    let projects = python_projects(sources, pyprojects.manifests, &mut pyprojects.unread);
    let cargo_tomls = judged_manifests(sources, CARGO_TOML, &cargo_dependencies)?;
    let unread = pyprojects.unread.iter().chain(&cargo_tomls.unread);
    out.extend(unread.filter(|u| u.is_finding).map(|u| not_run(&u.path, &u.why)));
    let crates: Vec<Manifest> = cargo_tomls.manifests.into_iter().filter(|c| !c.added.is_empty()).collect();
    let mut runs: Vec<OnCopy> = vec![];
    if !projects.is_empty() {
        runs.push(Box::new(|copy: &ScratchCopy| python_findings(change, &projects, copy)));
    }
    if !crates.is_empty() {
        runs.push(Box::new(|copy: &ScratchCopy| crate_findings(&crates, copy)));
    }
    out.extend(in_working_tree_copy(change, "not-run", "the dependencies the change adds were not judged", runs));
    sort_by_place(&mut out);
    Ok(out)
}

/// The name of a Python project's manifest, and of a crate's.
const PYPROJECT: &[u8] = b"pyproject.toml";
const CARGO_TOML: &[u8] = b"Cargo.toml";

/// A manifest the check judges, with the runtime dependencies the change adds to it.
struct Manifest {
    /// Its path from the tree's top.
    path: OsString,
    /// Each dependency the change adds, by its [`normalised`] name, with its name as the manifest writes it and the
    /// line of the manifest that names it, numbered from 1.
    added: BTreeMap<String, (String, u32)>,
}

impl Manifest {
    /// The directory of the project or crate, from the tree's top: empty for the top itself.
    fn dir(&self) -> &Path {
        Path::new(&self.path).parent().unwrap_or(Path::new(""))
    }

    /// The `unused` finding on the dependency `name`, as the tool that judged it names it, `never` saying how the
    /// code never uses it; None when the change did not add it.
    fn unused(&self, name: &str, never: &str) -> Option<Finding> {
        let (written, line) = self.added.get(&normalised(name))?;
        let message = format!("`{written}` is a dependency the change adds that {never}.");
        Some(finding(Some(&self.path), Some(*line), "unused", message))
    }

    /// The `not-run` finding on the manifest, `why` a clause or a sentence saying what stopped the check.
    fn not_run(&self, why: &str) -> Finding {
        not_run(&self.path, why)
    }
}

/// The `not-run` finding on the manifest at `path`, `why` a clause or a sentence saying what stopped the check.
fn not_run(path: &OsStr, why: &str) -> Finding {
    let why = why.trim_end().trim_end_matches('.');
    let message = format!("{why}; the dependencies it declares were not judged.");
    finding(Some(path), None, "not-run", message)
}

/// The name of a Python distribution or a crate as the check compares it: as PEP 503 normalises a distribution's,
/// lower case with each run of `-`, `_` and `.` one `-` (<https://peps.python.org/pep-0503/#normalized-names>), which
/// takes a crate's, letters, digits, `-` and `_`, to itself but for case and `_`, which cargo-machete keeps as written.
fn normalised(name: &str) -> String {
    let mut out = String::new();
    for c in name.chars() {
        if matches!(c, '-' | '_' | '.') {
            if !out.ends_with('-') {
                out.push('-');
            }
        } else {
            out.extend(c.to_lowercase());
        }
    }
    out
}

/// The dependencies of `head`, as a [`Declared`] read `bytes`, the working tree's manifest, that `at_base`, the
/// base's manifest as the same [`Declared`] read it, does not name, as [`Manifest`]'s `added` holds them: a dependency
/// named twice keeps its first line. `at_base` is None where the base has no manifest there, or one that does not read
/// as a manifest or declares no project or crate, and every dependency of `head` is then added.
fn added_dependencies(
    head: Vec<(String, usize)>,
    bytes: &[u8],
    at_base: Option<Vec<(String, usize)>>,
) -> BTreeMap<String, (String, u32)> {
    let known: BTreeSet<String> = at_base.into_iter().flatten().map(|(name, _)| normalised(&name)).collect();
    let mut added = BTreeMap::new();
    for (name, offset) in head {
        let key = normalised(&name);
        if !known.contains(&key) {
            added.entry(key).or_insert((name, line_of(bytes, offset)));
        }
    }
    added
}

/// The line of `bytes` that `offset` lies on, numbered from 1.
fn line_of(bytes: &[u8], offset: usize) -> u32 {
    let before = bytes.get(..offset).unwrap_or(bytes);
    u32::try_from(before.iter().filter(|&&b| b == b'\n').count() + 1).unwrap_or(u32::MAX)
}

/// The runtime dependencies one side of a manifest declares, each (name as written, offset of its name in the
/// manifest's bytes); None for a manifest that declares no project or crate, as a pyproject.toml without `[project]`
/// or a Cargo.toml without `[package]`; Err saying why the bytes do not read as such a manifest.
type Declared = dyn Fn(&[u8]) -> Result<Option<Vec<(String, usize)>>, String>;

/// The manifests of one name in a change's working tree, as [`judged_manifests`] reads them.
struct ManifestsRead {
    /// Each that declares a project or a crate, with the dependencies the change adds to it, in path order.
    manifests: Vec<Manifest>,
    /// Each whose working tree's side cannot be stat'ed or does not read as a manifest: whatever it declares, the files
    /// below it are its own, not a project's around it.
    unread: Vec<UnreadManifest>,
}

/// A manifest whose dependencies are not known.
struct UnreadManifest {
    /// Its path from the tree's top.
    path: OsString,
    /// A clause saying what kept it from being read.
    why: String,
    /// Whether its stat failed, rather than the reading of what it holds.
    unstatable: bool,
    /// Whether it is a `not-run` finding: one the change leaves alone is no more the change's to fix than any other
    /// file the tree holds, unless it cannot be stat'ed and [`python_projects`] finds that a judgement turns on it.
    is_finding: bool,
}

/// The manifests named `name` in the working tree of `sources`' change, outside settings' `test-files.support`, each
/// read by `declared`, with the dependencies the change adds to each as [`declared_dependencies`] says. Errs as
/// sources::Sources::trees does.
fn judged_manifests(sources: &Sources, name: &[u8], declared: &Declared) -> Result<ManifestsRead, Unjudged> {
    let change = sources.change;
    let (base, now) = sources.trees(name)?;
    let named = |path: &OsStr| {
        Path::new(path).file_name().is_some_and(|n| n.as_bytes() == name) && !change.settings.test_support.matches(path)
    };
    let base: HashMap<&OsStr, &[u8]> = base.iter().map(|(p, b)| (p.as_os_str(), b.as_slice())).collect();
    // The base path of each of the change's files the working tree holds: None for one it adds.
    let before: HashMap<&OsStr, Option<&OsStr>> =
        change.files.iter().filter_map(|f| Some((f.after.as_deref()?, f.before.as_deref()))).collect();
    let mut read = ManifestsRead { manifests: vec![], unread: vec![] };
    let mut unread = |path: &OsString, why: String, unstatable: bool| {
        let is_finding = before.contains_key(path.as_os_str());
        read.unread.push(UnreadManifest { path: path.clone(), why, unstatable, is_finding });
    };
    // `now` holds only regular files, so not a link that cannot be followed.
    for path in change.judged.iter().filter(|path| named(path)) {
        if let Err(unstatable) = file_at(&change.root, Path::new(path)) {
            unread(path, format!("cannot stat {unstatable}"), true);
        }
    }
    for (path, bytes) in now.iter().filter(|(path, _)| named(path)) {
        let head = match declared(bytes) {
            Ok(Some(head)) => head,
            Ok(None) => continue,
            Err(why) => {
                unread(path, format!("it does not read as a manifest: {}", text::one_line(&why)), false);
                continue;
            }
        };
        // A manifest the change leaves alone is its own base; one it adds has none.
        let at_base = match before.get(path.as_os_str()) {
            None => Some(bytes.as_slice()),
            Some(before) => before.and_then(|b| base.get(b).copied()),
        };
        read.manifests.push(Manifest {
            path: path.clone(),
            added: added_dependencies(head, bytes, at_base.and_then(|b| declared(b).ok().flatten())),
        });
    }
    Ok(read)
}

/// The dependencies a pyproject.toml declares, as [`Declared`] gives them: the names of `[project] dependencies`,
/// each a PEP 508 requirement (<https://peps.python.org/pep-0508/>) whose name is its first run of letters, digits,
/// `-`, `_` and `.`.
fn pyproject_dependencies(bytes: &[u8]) -> Result<Option<Vec<(String, usize)>>, String> {
    #[derive(Deserialize)]
    struct Pyproject {
        project: Option<Project>,
    }
    #[derive(Deserialize)]
    struct Project {
        #[serde(default)]
        dependencies: Vec<Spanned<String>>,
    }
    let text = std::str::from_utf8(bytes).map_err(|e| e.to_string())?;
    let read: Pyproject = toml::from_str(text).map_err(|e| e.message().to_string())?;
    let Some(project) = read.project else {
        return Ok(None);
    };
    let named = project.dependencies.into_iter().filter_map(|requirement| {
        let start = requirement.span().start;
        let written = requirement.get_ref().trim_start();
        let end = written.find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.')));
        let name = &written[..end.unwrap_or(written.len())];
        (!name.is_empty()).then(|| (name.to_string(), start))
    });
    Ok(Some(named.collect()))
}

/// The dependencies a Cargo.toml declares, as [`Declared`] gives them: the keys of its `[dependencies]`, each the
/// name the crate's code uses, a renamed one's included.
fn cargo_dependencies(bytes: &[u8]) -> Result<Option<Vec<(String, usize)>>, String> {
    #[derive(Deserialize)]
    struct CargoToml {
        package: Option<IgnoredAny>,
        #[serde(default)]
        dependencies: BTreeMap<Spanned<String>, IgnoredAny>,
    }
    let text = std::str::from_utf8(bytes).map_err(|e| e.to_string())?;
    let read: CargoToml = toml::from_str(text).map_err(|e| e.message().to_string())?;
    if read.package.is_none() {
        return Ok(None);
    }
    Ok(Some(read.dependencies.into_keys().map(|name| (name.get_ref().clone(), name.span().start)).collect()))
}

/// A Python project the check judges: its manifest, and the lines the change adds to its code.
struct PythonProject {
    manifest: Manifest,
    /// Each of the project's files of Python code (sources::PythonChange::is_code) the change adds lines to, by its
    /// path from the tree's top, with those lines.
    added_code: BTreeMap<OsString, BTreeSet<u32>>,
    /// The directory of each other project, or unread pyproject.toml, below this one's, from this one's: their
    /// files are theirs, so deptry leaves them out of this one's.
    nested: Vec<PathBuf>,
}

/// The projects of `manifests` the check judges: those the change adds a dependency to or a line of Python code. Each
/// file of code belongs to the nearest project above it, of `manifests` or of the pyproject.toml files `unread`, which
/// judge none of theirs, so that a `pyproject.toml` with no `[project]`, as one of tools' settings alone, takes no file
/// from the project around it, and one that does not read gives none to it.
///
/// Makes each of `unread` that cannot be stat'ed a finding where a judgement turns on it: the change adds lines to code
/// that belongs to it, which no project then judges, or a dependency to the project right around it, whose code may be
/// all that uses the dependency.
fn python_projects(sources: &Sources, manifests: Vec<Manifest>, unread: &mut [UnreadManifest]) -> Vec<PythonProject> {
    let dir = |path: &OsStr| Path::new(path).parent().unwrap_or(Path::new("")).to_path_buf();
    /// Whose a directory's files are, by its place in `manifests` or `unread`.
    #[derive(Clone, Copy)]
    enum Owner {
        Project(usize),
        Unread(usize),
    }
    let boundaries: Vec<(PathBuf, Owner)> = (manifests.iter().enumerate())
        .map(|(k, m)| (m.dir().to_path_buf(), Owner::Project(k)))
        .chain(unread.iter().enumerate().map(|(k, u)| (dir(&u.path), Owner::Unread(k))))
        .collect();
    let owner = |path: &Path| {
        let around = boundaries.iter().filter(|(dir, _)| path.starts_with(dir));
        around.max_by_key(|(dir, _)| dir.as_os_str().len()).map(|(_, owner)| *owner)
    };
    let mut projects: Vec<PythonProject> = manifests
        .into_iter()
        .map(|manifest| {
            let own = manifest.dir().to_path_buf();
            let nested = (boundaries.iter())
                .filter_map(|(other, _)| other.strip_prefix(&own).ok())
                .filter(|below| !below.as_os_str().is_empty())
                .map(Path::to_path_buf)
                .collect();
            PythonProject { manifest, added_code: BTreeMap::new(), nested }
        })
        .collect();
    let code =
        (sources.change.changed.iter()).filter(|(path, lines)| !lines.is_empty() && sources.python.is_code(path));
    for (path, lines) in code {
        match owner(Path::new(path)) {
            Some(Owner::Project(k)) => {
                projects[k].added_code.insert(path.clone(), lines.clone());
            }
            Some(Owner::Unread(k)) => unread[k].is_finding |= unread[k].unstatable,
            None => {}
        }
    }
    for unstatable in unread.iter_mut().filter(|u| u.unstatable) {
        if let Some(Owner::Project(k)) = dir(&unstatable.path).parent().and_then(owner) {
            unstatable.is_finding |= !projects[k].manifest.added.is_empty();
        }
    }
    projects.retain(|p| !p.manifest.added.is_empty() || !p.added_code.is_empty());
    projects
}

/// The findings of deptry, run in `change`'s Python in `copy` on each of `projects`, as [`declared_dependencies`]
/// says.
fn python_findings(change: &Change, projects: &[PythonProject], copy: &ScratchCopy) -> Vec<Finding> {
    let mut out = vec![];
    for (k, project) in projects.iter().enumerate() {
        let report = copy.scratch.join(format!("{DEPTRY}-{k}.json"));
        match deptry(change, &copy.tree, project, &report) {
            Ok(violations) => out.extend(violations.iter().filter_map(|v| python_finding(project, v))),
            Err(why) => out.push(project.manifest.not_run(&why)),
        }
    }
    out
}

/// What deptry, run in `change`'s Python on `project` in `tree`, a copy of the working tree, finds there, but in its
/// nested projects' files ([`exclude_nested`]), its report written to `report`; Err with a clause or a sentence saying
/// why it gave none.
fn deptry(change: &Change, tree: &Path, project: &PythonProject, report: &Path) -> Result<Vec<Violation>, String> {
    exclude_nested(tree, &project.manifest.path, &project.nested)?;
    let mut argv: Vec<OsString> = [change.python.as_os_str(), OsStr::new("-m"), OsStr::new(DEPTRY), OsStr::new(".")]
        .map(OsStr::to_os_string)
        .into();
    argv.extend(["--no-ansi", "--json-output"].map(OsString::from));
    argv.push(report.as_os_str().to_os_string());
    let argv: Vec<&OsStr> = argv.iter().map(OsString::as_os_str).collect();
    let done = tool_process(DEPTRY, &argv, &tree.join(project.manifest.dir()))?;
    // 0 means it found nothing, 1 that it found something or failed, which the report's absence tells apart.
    let read = match done.status {
        0 | 1 => std::fs::read(report),
        _ => return Err(format!("`{DEPTRY}` failed with exit status {}: {}", done.status, done.said())),
    };
    // The report's path is the scratch directory's, a new one each run, so the finding does not name it.
    let bytes = read.map_err(|_| {
        format!("`{DEPTRY}` wrote no report, as when the project's Python does not have it: {}", done.said())
    })?;
    serde_json::from_slice(&bytes).map_err(|e| format!("`{DEPTRY}` wrote a report the gate could not read: {e}."))
}

/// Adds to `[tool.deptry] extend_exclude` of the pyproject.toml at `manifest`, from the top of `tree`, a copy of the
/// working tree, a pattern for each directory of `nested`, from the manifest's, so that deptry leaves their files out besides those the
/// project's own patterns do; leaves the file alone when `nested` is empty. Only the copy is written: deptry would
/// take a pattern given on its command line in place of the project's own, not beside them, and would split it at each
/// comma. Err with a clause saying what could not be read or written.
fn exclude_nested(tree: &Path, manifest: &OsStr, nested: &[PathBuf]) -> Result<(), String> {
    if nested.is_empty() {
        return Ok(());
    }
    // Named by its path in the tree, not the copy's, which is a new one each run.
    let shown = format!("`{}`", text::shown_path(manifest));
    let manifest = tree.join(manifest);
    let unread = |e: &dyn std::fmt::Display| format!("could not read {shown} to leave its nested projects out: {e}");
    let text = std::fs::read_to_string(&manifest).map_err(|e| unread(&e))?;
    let mut table: toml::Table = toml::from_str(&text).map_err(|e| unread(&e))?;
    // Each table on the way, made where the project has none; a value of another kind is the project's error.
    let mut level = &mut table;
    for key in ["tool", "deptry"] {
        let entry = level.entry(key).or_insert_with(|| toml::Value::Table(toml::Table::new()));
        level = entry.as_table_mut().ok_or_else(|| unread(&format!("`{key}` is not a table")))?;
    }
    let patterns = level.entry("extend_exclude").or_insert_with(|| toml::Value::Array(vec![]));
    let patterns = patterns.as_array_mut().ok_or_else(|| unread(&"`extend_exclude` is not an array"))?;
    // deptry matches each pattern, a Python regular expression, against a file's path from the directory it runs in.
    for dir in nested {
        patterns.push(toml::Value::String(format!("^{}/", regex::escape(&dir.to_string_lossy()))));
    }
    let written = toml::to_string(&table).map_err(|e| unread(&e))?;
    // Removed first: the copy keeps the file's mode, which may not let it be written over.
    let unwritten = |e: std::io::Error| format!("could not write {shown} to leave its nested projects out: {e}");
    std::fs::remove_file(&manifest).map_err(unwritten)?;
    std::fs::write(&manifest, written).map_err(unwritten)
}

/// One thing deptry found, as its JSON report gives it (<https://deptry.com/usage/#json-output>), the part the check
/// reads.
#[derive(Deserialize)]
struct Violation {
    error: ViolationError,
    /// The dependency's name as the manifest writes it, for an unused one; the module's, for an import.
    module: String,
    location: Location,
}

#[derive(Deserialize)]
struct ViolationError {
    /// Its rule (<https://deptry.com/rules-violations/>): DEP001 an import of a package not installed and not
    /// declared, DEP002 a dependency declared and never imported, DEP003 an import of a package installed only as
    /// another's dependency, DEP004 of a dev dependency.
    code: String,
}

#[derive(Deserialize)]
struct Location {
    /// From the directory deptry ran in.
    file: String,
    /// None for a manifest's finding.
    line: Option<u32>,
}

/// The finding, if any, that deptry's `violation` in `project` is, as [`declared_dependencies`] says.
fn python_finding(project: &PythonProject, violation: &Violation) -> Option<Finding> {
    let manifest = &project.manifest;
    let shown = text::shown_path(manifest.path.as_os_str());
    let installed = match violation.error.code.as_str() {
        "DEP002" => return manifest.unused(&violation.module, "no file of the project imports, as deptry reads it"),
        "DEP001" => "",
        "DEP003" => ": it is installed only as another package's dependency",
        _ => return None,
    };
    let path = normpath(&manifest.dir().join(&violation.location.file)).into_os_string();
    let line = violation.location.line?;
    if !project.added_code.get(&path).is_some_and(|lines| lines.contains(&line)) {
        return None;
    }
    let message = format!("`{}` is imported, but `{shown}` does not declare it{installed}.", violation.module);
    Some(finding(Some(&path), Some(line), "undeclared", message))
}

/// The findings of cargo-machete, run in `copy` on the directory of each of `crates`, as [`declared_dependencies`]
/// says.
fn crate_findings(crates: &[Manifest], copy: &ScratchCopy) -> Vec<Finding> {
    let never = "no code of the crate uses, as cargo-machete reads it";
    let mut out = vec![];
    for manifest in crates {
        match machete(&copy.tree.join(manifest.dir())) {
            Ok(unused) => out.extend(unused.iter().filter_map(|name| manifest.unused(name, never))),
            Err(why) => out.push(manifest.not_run(&why)),
        }
    }
    out
}

/// The dependencies cargo-machete finds unused in the crate whose directory is `dir`, by their keys in its manifest;
/// Err with a clause or a sentence saying why it gave none. It runs on that crate alone: given several directories it
/// prints a report for each, and one directory inside another, as a workspace's members below its top, would name the
/// inner crate in both.
fn machete(dir: &Path) -> Result<Vec<String>, String> {
    let argv = [CARGO_MACHETE, "--json", "."].map(OsStr::new);
    let done = tool_process(CARGO_MACHETE, &argv, dir)?;
    // 0 means it found nothing unused, 1 something (`cargo-machete --help`).
    if !matches!(done.status, 0 | 1) {
        return Err(format!("`{CARGO_MACHETE}` failed with exit status {}: {}", done.status, done.said()));
    }
    let report: MacheteReport = serde_json::from_slice(&done.stdout)
        .map_err(|e| format!("`{CARGO_MACHETE}` printed no report the gate could read: {e}."))?;
    // It walks the directory for every crate below it, so it reports the nested crates too.
    let own = report.crates.into_iter().find(|c| normpath(Path::new(&c.manifest_path)) == Path::new("Cargo.toml"));
    Ok(own.map(|c| c.unused).unwrap_or_default())
}

/// cargo-machete's `--json` report, the part the check reads.
#[derive(Deserialize)]
struct MacheteReport {
    /// Missing when it found nothing unused.
    #[serde(default)]
    crates: Vec<MacheteCrate>,
}

#[derive(Deserialize)]
struct MacheteCrate {
    /// As the directory it was given, `.`, leads to it.
    manifest_path: String,
    /// The names of the dependencies it found unused, as the manifest's keys write them.
    unused: Vec<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_compared_as_pep_503_normalises_them() {
        assert_eq!(normalised("PyYAML"), "pyyaml");
        assert_eq!(normalised("Unused__Thing.-x"), "unused-thing-x");
        assert_eq!(normalised("serde_json"), normalised("serde-json"));
    }

    #[test]
    fn a_pyproject_declares_each_requirement_s_name_at_its_line() {
        let text = "[project]\nname = \"p\"\ndependencies = [\n  \"PyYAML>=6\",\n  \" requests[socks] ; os_name == 'nt'\",\n  \"\",\n]\n";
        let read = pyproject_dependencies(text.as_bytes()).unwrap().unwrap();
        let lines: Vec<(String, u32)> =
            read.into_iter().map(|(name, offset)| (name, line_of(text.as_bytes(), offset))).collect();
        assert_eq!(lines, [("PyYAML".to_string(), 4), ("requests".to_string(), 5)]);
        assert_eq!(pyproject_dependencies(b"[tool.ruff]\n").unwrap(), None);
        assert!(pyproject_dependencies(b"[project\n").is_err());
        assert!(pyproject_dependencies(b"[project]\ndependencies = 3\n").is_err());
    }

    #[test]
    fn a_cargo_toml_declares_each_key_of_its_dependencies_at_its_line() {
        let text = "[package]\nname = \"c\"\n\n[dependencies]\nregex = \"1\"\nalias = { package = \"serde\" }\n\n\
                    [dependencies.libc]\nversion = \"0.2\"\n\n[dev-dependencies]\nproptest = \"1\"\n";
        let read = cargo_dependencies(text.as_bytes()).unwrap().unwrap();
        let mut lines: Vec<(String, u32)> =
            read.into_iter().map(|(name, offset)| (name, line_of(text.as_bytes(), offset))).collect();
        lines.sort();
        assert_eq!(lines, [("alias".to_string(), 6), ("libc".to_string(), 8), ("regex".to_string(), 5)]);
        assert_eq!(cargo_dependencies(b"[workspace]\nmembers = []\n").unwrap(), None);
    }
}
