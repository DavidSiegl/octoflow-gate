//! The declared-dependencies check: the runtime dependencies a change adds to a Python project's or a Rust crate's
//! manifest that its code never imports, and the imports it adds to a Python project's code of packages the project
//! does not declare (docs/quality-gate.md, "Declared dependencies"). deptry and cargo-machete judge a whole tree; the
//! check keeps what they find of what the change added.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use serde::de::IgnoredAny;
use serde::Deserialize;
use toml::Spanned;

use crate::change::Change;
use crate::copies::{finding, in_working_tree_copy, sort_by_place, OnCopy, ScratchCopy};
use crate::paths::normpath;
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
///   its working tree's side does not read as a manifest, or deptry or cargo-machete is missing, fails or gives no
///   report the check can read; or, on no file, a copy of the working tree that could not be made.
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
    let (projects, unread) = judged_manifests(sources, PYPROJECT, &pyproject_dependencies)?;
    out.extend(unread);
    let projects = python_projects(sources, projects);
    let (crates, unread) = judged_manifests(sources, CARGO_TOML, &cargo_dependencies)?;
    out.extend(unread);
    let crates: Vec<Manifest> = crates.into_iter().filter(|c| !c.added.is_empty()).collect();
    let mut runs: Vec<OnCopy> = vec![];
    if !projects.is_empty() {
        runs.push(Box::new(|copy: &ScratchCopy| {
            python_findings(change, &projects, copy)
        }));
    }
    if !crates.is_empty() {
        runs.push(Box::new(|copy: &ScratchCopy| crate_findings(&crates, copy)));
    }
    out.extend(in_working_tree_copy(
        change,
        "not-run",
        "the dependencies the change adds were not judged",
        runs,
    ));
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

/// The line of `bytes` that `offset` lies on, numbered from 1.
fn line_of(bytes: &[u8], offset: usize) -> u32 {
    let before = bytes.get(..offset).unwrap_or(bytes);
    u32::try_from(before.iter().filter(|&&b| b == b'\n').count() + 1).unwrap_or(u32::MAX)
}

/// The runtime dependencies one side of a manifest declares, each (name as written, offset of its name in the
/// manifest's bytes); None for a manifest that declares no project or crate, as a pyproject.toml without `[project]`
/// or a Cargo.toml without `[package]`; Err saying why the bytes do not read as such a manifest.
type Declared = dyn Fn(&[u8]) -> Result<Option<Vec<(String, usize)>>, String>;

/// Each manifest named `name` in the working tree of `sources`' change, outside settings' `test-files.support`, that
/// declares a project or a crate by `declared`, with the dependencies the change adds to it, as
/// [`declared_dependencies`] says, in path order; and the `not-run` finding on each such manifest the change adds or
/// edits whose working tree's side `declared` cannot read. Errs as sources::Sources::trees does.
fn judged_manifests(
    sources: &Sources,
    name: &[u8],
    declared: &Declared,
) -> Result<(Vec<Manifest>, Vec<Finding>), Unjudged> {
    let change = sources.change;
    let (base, now) = sources.trees(name)?;
    let named = |path: &OsStr| {
        Path::new(path)
            .file_name()
            .is_some_and(|n| n.as_bytes() == name)
            && !change.settings.test_support.matches(path)
    };
    let base: HashMap<&OsStr, &[u8]> = base
        .iter()
        .map(|(p, b)| (p.as_os_str(), b.as_slice()))
        .collect();
    // The base path of each of the change's files the working tree holds: None for one it adds.
    let before: HashMap<&OsStr, Option<&OsStr>> = change
        .files
        .iter()
        .filter_map(|f| Some((f.after.as_deref()?, f.before.as_deref())))
        .collect();
    let (mut manifests, mut unread) = (vec![], vec![]);
    for (path, bytes) in now.iter().filter(|(path, _)| named(path)) {
        let head = match declared(bytes) {
            Ok(Some(head)) => head,
            Ok(None) => continue,
            // One the change leaves alone is no more the change's to fix than any other file the tree holds.
            Err(why) if before.contains_key(path.as_os_str()) => {
                unread.push(not_run(
                    path,
                    &format!("it does not read as a manifest: {}", text::one_line(&why)),
                ));
                continue;
            }
            Err(_) => continue,
        };
        // A manifest the change leaves alone is its own base; one it adds has none.
        let at_base = match before.get(path.as_os_str()) {
            None => Some(bytes.as_slice()),
            Some(before) => before.and_then(|b| base.get(b).copied()),
        };
        let known: BTreeSet<String> = match at_base.map(declared) {
            Some(Ok(Some(at_base))) => at_base
                .into_iter()
                .map(|(name, _)| normalised(&name))
                .collect(),
            _ => BTreeSet::new(),
        };
        let mut added = BTreeMap::new();
        for (name, offset) in head {
            let key = normalised(&name);
            if !known.contains(&key) {
                added.entry(key).or_insert((name, line_of(bytes, offset)));
            }
        }
        manifests.push(Manifest {
            path: path.clone(),
            added,
        });
    }
    Ok((manifests, unread))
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
        let end =
            written.find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.')));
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
    Ok(Some(
        read.dependencies
            .into_keys()
            .map(|name| (name.get_ref().clone(), name.span().start))
            .collect(),
    ))
}

/// A Python project the check judges: its manifest, and the lines the change adds to its code.
struct PythonProject {
    manifest: Manifest,
    /// Each of the project's files of Python code (sources::PythonChange::is_code) the change adds lines to, by its
    /// path from the tree's top, with those lines.
    added_code: BTreeMap<OsString, BTreeSet<u32>>,
}

/// The projects of `manifests` the check judges: those the change adds a dependency to or a line of Python code, each
/// file of code belonging to the nearest of `manifests` above it, so that a `pyproject.toml` with no `[project]`, as
/// one of tools' settings alone, takes no file from the project around it.
fn python_projects(sources: &Sources, manifests: Vec<Manifest>) -> Vec<PythonProject> {
    let mut projects: Vec<PythonProject> = manifests
        .into_iter()
        .map(|manifest| PythonProject {
            manifest,
            added_code: BTreeMap::new(),
        })
        .collect();
    let code = sources
        .change
        .changed
        .iter()
        .filter(|(path, lines)| !lines.is_empty() && sources.python.is_code(path));
    for (path, lines) in code {
        let nearest = (projects.iter_mut())
            .filter(|p| Path::new(path).starts_with(p.manifest.dir()))
            .max_by_key(|p| p.manifest.dir().as_os_str().len());
        if let Some(project) = nearest {
            project.added_code.insert(path.clone(), lines.clone());
        }
    }
    projects.retain(|p| !p.manifest.added.is_empty() || !p.added_code.is_empty());
    projects
}

/// The findings of deptry, run in `change`'s Python in `copy` on each of `projects`, as [`declared_dependencies`]
/// says.
fn python_findings(
    change: &Change,
    projects: &[PythonProject],
    copy: &ScratchCopy,
) -> Vec<Finding> {
    let mut out = vec![];
    for (k, project) in projects.iter().enumerate() {
        let report = copy.scratch.join(format!("{DEPTRY}-{k}.json"));
        match deptry(change, &copy.tree.join(project.manifest.dir()), &report) {
            Ok(violations) => {
                out.extend(violations.iter().filter_map(|v| python_finding(project, v)))
            }
            Err(why) => out.push(project.manifest.not_run(&why)),
        }
    }
    out
}

/// What deptry, run in `change`'s Python in the project directory `dir`, finds there, its report written to `report`;
/// Err with a clause or a sentence saying why it gave none.
fn deptry(change: &Change, dir: &Path, report: &Path) -> Result<Vec<Violation>, String> {
    let argv = [
        change.python.as_os_str(),
        OsStr::new("-m"),
        OsStr::new(DEPTRY),
        OsStr::new("."),
    ];
    let argv: Vec<&OsStr> = argv
        .into_iter()
        .chain([
            OsStr::new("--no-ansi"),
            OsStr::new("--json-output"),
            report.as_os_str(),
        ])
        .collect();
    let done = tool_process(DEPTRY, &argv, dir)?;
    // 0 means it found nothing, 1 that it found something or failed, which the report's absence tells apart.
    let read = match done.status {
        0 | 1 => std::fs::read(report),
        _ => {
            return Err(format!(
                "`{DEPTRY}` failed with exit status {}: {}",
                done.status,
                done.said()
            ))
        }
    };
    // The report's path is the scratch directory's, a new one each run, so the finding does not name it.
    let bytes = read.map_err(|_| {
        format!(
            "`{DEPTRY}` wrote no report, as when the project's Python does not have it: {}",
            done.said()
        )
    })?;
    serde_json::from_slice(&bytes)
        .map_err(|e| format!("`{DEPTRY}` wrote a report the gate could not read: {e}."))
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
        "DEP002" => {
            return manifest.unused(
                &violation.module,
                "no file of the project imports, as deptry reads it",
            )
        }
        "DEP001" => "",
        "DEP003" => ": it is installed only as another package's dependency",
        _ => return None,
    };
    let path = normpath(&manifest.dir().join(&violation.location.file)).into_os_string();
    let line = violation.location.line?;
    if !project
        .added_code
        .get(&path)
        .is_some_and(|lines| lines.contains(&line))
    {
        return None;
    }
    let message = format!(
        "`{}` is imported, but `{shown}` does not declare it{installed}.",
        violation.module
    );
    Some(finding(Some(&path), Some(line), "undeclared", message))
}

/// The findings of cargo-machete, run in `copy` on the directory of each of `crates`, as [`declared_dependencies`]
/// says.
fn crate_findings(crates: &[Manifest], copy: &ScratchCopy) -> Vec<Finding> {
    // Each crate's directory below the copy's top, as cargo-machete then names its manifest.
    let dirs: Vec<OsString> = crates
        .iter()
        .map(|c| Path::new(".").join(c.dir()).into_os_string())
        .collect();
    let argv: Vec<&OsStr> = [OsStr::new(CARGO_MACHETE), OsStr::new("--json")]
        .into_iter()
        .chain(dirs.iter().map(OsString::as_os_str))
        .collect();
    let report =
        tool_process(CARGO_MACHETE, &argv, &copy.tree).and_then(|done| match done.status {
            // 0 means it found nothing unused, 1 something (`cargo-machete --help`).
            0 | 1 => serde_json::from_slice::<MacheteReport>(&done.stdout).map_err(|e| {
                format!("`{CARGO_MACHETE}` printed no report the gate could read: {e}.")
            }),
            _ => Err(format!(
                "`{CARGO_MACHETE}` failed with exit status {}: {}",
                done.status,
                done.said()
            )),
        });
    let report = match report {
        Ok(report) => report,
        Err(why) => return crates.iter().map(|c| c.not_run(&why)).collect(),
    };
    let mut out = vec![];
    for judged in report.crates {
        let path = normpath(Path::new(&judged.manifest_path)).into_os_string();
        if let Some(manifest) = crates.iter().find(|c| c.path == path) {
            let never = "no code of the crate uses, as cargo-machete reads it";
            out.extend(
                judged
                    .unused
                    .iter()
                    .filter_map(|name| manifest.unused(name, never)),
            );
        }
    }
    out
}

/// cargo-machete's `--json` report, the part the check reads.
#[derive(Deserialize)]
struct MacheteReport {
    crates: Vec<MacheteCrate>,
}

#[derive(Deserialize)]
struct MacheteCrate {
    /// As the directory it was given leads to it.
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
        let lines: Vec<(String, u32)> = read
            .into_iter()
            .map(|(name, offset)| (name, line_of(text.as_bytes(), offset)))
            .collect();
        assert_eq!(
            lines,
            [("PyYAML".to_string(), 4), ("requests".to_string(), 5)]
        );
        assert_eq!(pyproject_dependencies(b"[tool.ruff]\n").unwrap(), None);
        assert!(pyproject_dependencies(b"[project\n").is_err());
        assert!(pyproject_dependencies(b"[project]\ndependencies = 3\n").is_err());
    }

    #[test]
    fn a_cargo_toml_declares_each_key_of_its_dependencies_at_its_line() {
        let text = "[package]\nname = \"c\"\n\n[dependencies]\nregex = \"1\"\nalias = { package = \"serde\" }\n\n\
                    [dependencies.libc]\nversion = \"0.2\"\n\n[dev-dependencies]\nproptest = \"1\"\n";
        let read = cargo_dependencies(text.as_bytes()).unwrap().unwrap();
        let mut lines: Vec<(String, u32)> = read
            .into_iter()
            .map(|(name, offset)| (name, line_of(text.as_bytes(), offset)))
            .collect();
        lines.sort();
        assert_eq!(
            lines,
            [
                ("alias".to_string(), 6),
                ("libc".to_string(), 8),
                ("regex".to_string(), 5)
            ]
        );
        assert_eq!(
            cargo_dependencies(b"[workspace]\nmembers = []\n").unwrap(),
            None
        );
    }
}
