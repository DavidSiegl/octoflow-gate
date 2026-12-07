//! The licenses check: the packages a change adds to its lock files, or moves to another version, under a license
//! gate.toml's allow list does not take, as deps.dev knows their licenses through osv-scanner (docs/quality-gate.md,
//! "Licenses").

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::copies::failed;
use crate::lock_edits::{LockEdit, LockFile};
use crate::report::Finding;
use crate::scratch_directory::in_scratch_directory;
use crate::text::series;
use crate::tool::tool_process;

/// The program the check runs, which it finds on PATH.
const OSV_SCANNER: &str = "osv-scanner";

/// What osv-scanner calls the license of a package deps.dev does not know.
const UNKNOWN: &str = "UNKNOWN";

/// The packages of `locks`, the lock files of the change as they were read, at a version `edits` (lock_edits::
/// lock_edits of `locks`) says the working tree locks and the base does not, whose license is not one `allowed`
/// takes, as findings to weigh, and the failed conditions, each a sentence, when osv-scanner could not say; none of
/// either when `allowed` is None, which leaves the check off, and osv-scanner is not run when no package is at such a
/// version.
///
/// `allowed` holds SPDX license ids, none blank or holding a comma (settings::Settings::licenses). osv-scanner reads
/// the working tree's side of each lock file with such a version and looks each package it locks up at deps.dev, over
/// the network; a license that is an SPDX expression is taken when the list satisfies it, so `Apache-2.0 OR MIT` is
/// taken by `MIT`. A package deps.dev knows no license of is a finding too. Each finding, of severity "warning", is on
/// the lock file, with no line; its message names the package, its version as the quality file lists it, and each of
/// its licenses the list does not take. They come in the order of `locks`, then by package and version.
///
/// osv-scanner missing, failing, as it does without the network or for an id that is not SPDX's, not finishing within
/// process::TOOL_TIMEOUT seconds or printing no report the gate can read is a failed condition, as is a lock file that
/// cannot be written into the directory it runs in.
pub fn licenses(
    locks: &[LockFile],
    edits: &[LockEdit],
    allowed: Option<&[String]>,
) -> (Vec<Finding>, Vec<String>) {
    let Some(allowed) = allowed else {
        return (vec![], vec![]);
    };
    let scanned: Vec<Scanned> = locks
        .iter()
        .filter_map(|lock| {
            let bytes = lock.head.as_ref().ok()?.as_deref()?;
            let edit = edits.iter().find(|e| e.path == lock.path)?;
            let mut added: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
            for package in edit.packages.as_ref().ok()? {
                if !package.head.is_empty() {
                    added.insert(&package.name, package.head.iter().map(String::as_str).collect());
                }
            }
            (!added.is_empty()).then_some(Scanned { path: &lock.path, bytes, added })
        })
        .collect();
    if scanned.is_empty() {
        return (vec![], vec![]);
    }
    in_scratch_directory(OSV_SCANNER, |dir| match scan(dir, &scanned, allowed) {
        Ok(found) => (found, vec![]),
        Err(problem) => (vec![], vec![problem]),
    })
}

/// A lock file whose working-tree side [`scan`] gives osv-scanner.
struct Scanned<'a> {
    /// Its path from the tree's top level, at which it is written below the directory osv-scanner runs in.
    path: &'a OsString,
    /// The working tree's side, as `locks` read it, before any test command could rewrite it.
    bytes: &'a [u8],
    /// The versions of each package it locks that the base does not, by name, as lock_edits::PackageEdit lists them.
    added: BTreeMap<&'a str, Vec<&'a str>>,
}

/// The findings, in the order of `scanned`, then by package and version, that osv-scanner, run in `dir` over each of
/// `scanned` written there, reports for a package at an added version, as [`licenses`] says. Err with the failed
/// condition when a file could not be written or osv-scanner could not say.
fn scan(dir: &Path, scanned: &[Scanned], allowed: &[String]) -> Result<Vec<Finding>, String> {
    for lock in scanned {
        let copy = dir.join(lock.path);
        let written = match copy.parent() {
            Some(parent) => std::fs::create_dir_all(parent).map_err(|e| failed("make", parent, &e)),
            None => Ok(()),
        };
        written
            .and_then(|()| std::fs::write(&copy, lock.bytes).map_err(|e| failed("write", &copy, &e)))
            .map_err(|e| format!("`{OSV_SCANNER}` did not run: could not copy the lock files to scan: {e}"))?;
    }
    // osv-scanner names each file it scanned by its path with the symbolic links followed.
    let tree = dir.canonicalize().map_err(|e| {
        format!("`{OSV_SCANNER}` did not run: could not copy the lock files to scan: {}", failed("resolve", dir, &e))
    })?;
    let argv = osv_scanner_argv(scanned, allowed);
    let argv: Vec<&OsStr> = argv.iter().map(OsString::as_os_str).collect();
    let done = tool_process(OSV_SCANNER, &argv, &tree)?;
    // 1 means a package is under a license off the list, 0 none, and 128 that the files lock no package between them
    // (<https://google.github.io/osv-scanner/output/#return-codes>).
    if done.status == 128 {
        return Ok(vec![]);
    }
    if !matches!(done.status, 0 | 1) {
        return Err(format!("`{OSV_SCANNER}` failed with exit status {}: {}", done.status, done.said()));
    }
    let report: Report = serde_json::from_slice(&done.stdout)
        .map_err(|e| format!("`{OSV_SCANNER}` printed no report the gate could read: {e}."))?;
    let mut found = vec![];
    for lock in scanned {
        let path = tree.join(lock.path);
        let packages = (report.results.iter())
            .filter(|r| r.source.path == path)
            .flat_map(|r| &r.packages);
        found.extend(off_the_list(lock, packages));
    }
    Ok(found)
}

/// osv-scanner's argv to look up the licenses of the packages of `scanned`, by their paths below the directory it runs
/// in, against the allow list `allowed`.
fn osv_scanner_argv(scanned: &[Scanned], allowed: &[String]) -> Vec<OsString> {
    let mut argv: Vec<OsString> = [
        OSV_SCANNER,
        "scan",
        "source",
        "--format",
        "json",
        &format!("--licenses={}", allowed.join(",")),
        // Licenses alone: no package goes to osv.dev for its advisories, and none is analysed for calls.
        "--x-disable-plugins=vulnmatch/osvdev",
        "--no-call-analysis=all",
    ]
    .map(OsString::from)
    .into();
    for lock in scanned {
        // `<parser>:<path>`, the parser named as the file is, so that a colon in the path is not read as one's end.
        let mut lockfile = Path::new(lock.path).file_name().unwrap_or_default().to_os_string();
        lockfile.push(":");
        lockfile.push(lock.path);
        argv.extend([OsString::from("--lockfile"), lockfile]);
    }
    argv
}

/// The findings on `lock` of `packages`, what osv-scanner reported on it, for each at a version the change added
/// under a license off the list, by package and version.
fn off_the_list<'a>(lock: &Scanned, packages: impl Iterator<Item = &'a Licensed>) -> Vec<Finding> {
    let mut found: Vec<(&str, &str, &[String])> = packages
        .filter(|p| !p.license_violations.is_empty())
        .filter_map(|p| {
            let listed = lock.added.get(p.package.name.as_str())?;
            let version = listed.iter().find(|v| same_version(v, &p.package.version))?;
            Some((p.package.name.as_str(), *version, p.license_violations.as_slice()))
        })
        .collect();
    found.sort();
    found.dedup();
    found
        .into_iter()
        .map(|(name, version, licenses)| {
            let named: Vec<String> = (licenses.iter())
                .map(|l| match l.as_str() {
                    UNKNOWN => "a license deps.dev does not know".to_string(),
                    l => format!("`{l}`"),
                })
                .collect();
            Finding {
                path: Some(lock.path.clone()),
                line: None,
                severity: "warning".into(),
                rule: String::new(),
                message: format!(
                    "`{name}` {version} is under {}, which `licenses.allow` does not take",
                    series(&named, None)
                ),
            }
        })
        .collect()
}

/// Whether `listed`, a version as lock_edits::PackageEdit lists it, is the version osv-scanner reports as `reported`:
/// the same but for the source in parentheses that follows one fetched from git or a URL, and the `v` that starts a
/// Go module's, which osv-scanner leaves out.
fn same_version(listed: &str, reported: &str) -> bool {
    let bare = |v: &str| v.split(' ').next().unwrap_or_default().trim_start_matches('v').to_string();
    bare(listed) == bare(reported)
}

/// osv-scanner's JSON report, the part the check reads (<https://google.github.io/osv-scanner/output/>).
#[derive(Deserialize)]
struct Report {
    #[serde(default)]
    results: Vec<FileReport>,
}

/// What osv-scanner reports on one file it scanned: each package under a license off the list, and others.
#[derive(Deserialize)]
struct FileReport {
    source: Source,
    #[serde(default)]
    packages: Vec<Licensed>,
}

#[derive(Deserialize)]
struct Source {
    /// The file's absolute path, as the directory osv-scanner ran in leads to it.
    path: PathBuf,
}

/// A package osv-scanner reports, with its licenses that the allow list does not take.
#[derive(Deserialize)]
struct Licensed {
    package: Package,
    /// Each license, an SPDX id or expression, or [`UNKNOWN`]; none when the list takes them all.
    #[serde(default)]
    license_violations: Vec<String>,
}

#[derive(Deserialize)]
struct Package {
    name: String,
    #[serde(default)]
    version: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The messages of the findings on `Cargo.lock`, whose added versions are `added`, (name, versions as listed),
    /// for osv-scanner's report `packages`, each (name, version, license violations).
    fn messages(added: &[(&str, &[&str])], packages: &[(&str, &str, &[&str])]) -> Vec<String> {
        let path = OsString::from("Cargo.lock");
        let lock = Scanned {
            path: &path,
            bytes: b"",
            added: added.iter().map(|(n, v)| (*n, v.to_vec())).collect(),
        };
        let packages: Vec<Licensed> = packages
            .iter()
            .map(|(name, version, violations)| {
                serde_json::from_value(serde_json::json!({
                    "package": {"name": name, "version": version, "ecosystem": "crates.io"},
                    "licenses": violations,
                    "license_violations": violations,
                }))
                .unwrap()
            })
            .collect();
        let found = off_the_list(&lock, packages.iter());
        assert!(found.iter().all(|f| f.path == Some(path.clone())
            && f.line.is_none()
            && f.severity == "warning"
            && f.rule.is_empty()));
        found.into_iter().map(|f| f.message).collect()
    }

    #[test]
    fn a_package_at_an_added_version_off_the_list_is_a_finding_naming_its_licenses() {
        let added: &[(&str, &[&str])] = &[("b", &["2.0.0"]), ("a", &["1.0.0"])];
        let reported: &[(&str, &str, &[&str])] = &[
            ("b", "2.0.0", &["GPL-3.0", "UNKNOWN"]),
            ("a", "1.0.0", &["UNKNOWN"]),
        ];
        assert_eq!(
            messages(added, reported),
            [
                "`a` 1.0.0 is under a license deps.dev does not know, which `licenses.allow` does not take",
                "`b` 2.0.0 is under `GPL-3.0` and a license deps.dev does not know, which `licenses.allow` does not \
                 take",
            ]
        );
    }

    #[test]
    fn a_package_the_change_left_at_its_version_or_on_the_list_is_none() {
        // `kept` is locked at 1.0.0 on both sides; `moved` moved to 2.0.0 and is also locked at 1.0.0 on both.
        let added: &[(&str, &[&str])] = &[("moved", &["2.0.0"]), ("allowed", &["1.0.0"])];
        let reported: &[(&str, &str, &[&str])] = &[
            ("kept", "1.0.0", &["GPL-3.0"]),
            ("moved", "1.0.0", &["GPL-3.0"]),
            ("allowed", "1.0.0", &[]),
        ];
        assert_eq!(messages(added, reported), Vec::<String>::new());
    }

    #[test]
    fn a_version_is_matched_without_its_source_or_go_s_v() {
        let added: &[(&str, &[&str])] = &[
            ("golang.org/x/text", &["v0.14.0"]),
            ("forked", &["1.2.0 (git+https://example.com/forked)"]),
        ];
        let reported: &[(&str, &str, &[&str])] = &[
            ("golang.org/x/text", "0.14.0", &["BSD-3-Clause"]),
            ("forked", "1.2.0", &["GPL-3.0"]),
        ];
        assert_eq!(
            messages(added, reported),
            [
                "`forked` 1.2.0 (git+https://example.com/forked) is under `GPL-3.0`, which `licenses.allow` does not \
                 take",
                "`golang.org/x/text` v0.14.0 is under `BSD-3-Clause`, which `licenses.allow` does not take",
            ]
        );
    }

    #[test]
    fn the_check_is_off_without_an_allow_list() {
        let lock = LockFile {
            path: "Cargo.lock".into(),
            base_path: "Cargo.lock".into(),
            base: Ok(None),
            head: Ok(Some(b"version = 4\n".to_vec())),
        };
        let edit = LockEdit {
            path: "Cargo.lock".into(),
            packages: Ok(vec![crate::lock_edits::PackageEdit {
                name: "a".into(),
                base: vec![],
                head: vec!["1.0.0".into()],
            }]),
        };
        assert_eq!(licenses(&[lock], &[edit], None), (vec![], vec![]));
    }

    #[test]
    fn the_argv_looks_up_licenses_alone_against_the_whole_list() {
        let path = OsString::from("py/uv.lock");
        let lock = Scanned { path: &path, bytes: b"", added: BTreeMap::new() };
        let argv = osv_scanner_argv(&[lock], &["MIT".into(), "Apache-2.0".into()]);
        let argv: Vec<&str> = argv.iter().map(|a| a.to_str().unwrap()).collect();
        assert_eq!(
            argv,
            [
                "osv-scanner",
                "scan",
                "source",
                "--format",
                "json",
                "--licenses=MIT,Apache-2.0",
                "--x-disable-plugins=vulnmatch/osvdev",
                "--no-call-analysis=all",
                "--lockfile",
                "uv.lock:py/uv.lock",
            ]
        );
    }
}
