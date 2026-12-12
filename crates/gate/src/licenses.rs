//! The licenses check: the packages a change adds to its lock files, or moves to another version, under a license
//! gate.toml's allow list does not take, as deps.dev knows their licenses through osv-scanner (docs/quality-gate.md,
//! "Licenses").

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::copies::failed;
use crate::lock_edits::{go_replacement, LockEdit, LockFile};
use crate::osv_scanner::{not_run, osv_scanner_argv, osv_scanner_report, OSV_SCANNER};
use crate::report::Finding;
use crate::scratch_directory::in_scratch_directory;
use crate::text::series;

/// The packages of `locks`, the lock files of the change as they were read, at a version `edits` (lock_edits::
/// lock_edits of `locks`) says the working tree locks and the base does not, whose license is not one `allowed`
/// takes, as findings to weigh, and the failed conditions, each a sentence, when osv-scanner could not say; none of
/// either when `allowed` is None, which leaves the check off, and osv-scanner is not run when no package is at such a
/// version.
///
/// `allowed` holds SPDX license ids, none blank or holding a comma (settings::Settings::licenses). osv-scanner reads
/// the working tree's side of each lock file with such a version and looks each package it locks up at deps.dev, over
/// the network; a license that is an SPDX expression is taken when the list satisfies it, so `Apache-2.0 OR MIT` is
/// taken by `MIT`. A package deps.dev knows no license of, or none by an SPDX id, is a finding too. A module a go.mod
/// replaces with another is judged by the license of the one that replaces it, and adding, retargeting or removing
/// that `replace` moves its version (lock_edits::lock_edits). Each finding, of severity "warning", is on the lock file,
/// with no line; its message names the package, its version as the quality file lists it, which names the module that
/// replaces it, if any, and each of its licenses the list does not take. A lock file whose packages could not be
/// listed (lock_edits::LockEdit::packages) is a finding too, `not-run`, saying why. They come in the order of
/// `edits`, the files' findings by package and version.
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
    let mut not_weighed = vec![];
    let mut scanned = vec![];
    for edit in edits {
        let packages = match &edit.packages {
            Ok(packages) => packages,
            Err(why) => {
                not_weighed.push(Finding {
                    path: Some(edit.path.clone()),
                    line: None,
                    severity: "warning".into(),
                    rule: "not-run".into(),
                    message: format!("The file {why}, so the licenses of its packages were not weighed."),
                });
                continue;
            }
        };
        // A side that is no regular file has packages that could not be listed, above; a deleted one adds none.
        let lock = locks.iter().find(|lock| lock.path == edit.path);
        let Some(Ok(Some(bytes))) = lock.map(|lock| &lock.head) else {
            continue;
        };
        let added: BTreeMap<&str, Vec<&str>> = (packages.iter())
            .filter(|p| !p.head.is_empty())
            .map(|p| (p.name.as_str(), p.head.iter().map(String::as_str).collect()))
            .collect();
        if added.is_empty() {
            continue;
        }
        scanned.push(Scanned { path: &edit.path, bytes, added });
    }
    if scanned.is_empty() {
        return (not_weighed, vec![]);
    }
    in_scratch_directory(OSV_SCANNER, |dir| match scan(dir, &scanned, allowed) {
        Ok(found) => (not_weighed.into_iter().chain(found).collect(), vec![]),
        Err(problem) => (not_weighed, vec![problem]),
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
    let copied = |e: String| not_run(&format!("could not copy the lock files to scan: {e}"));
    for lock in scanned {
        let copy = dir.join(lock.path);
        let written = match copy.parent() {
            Some(parent) => std::fs::create_dir_all(parent).map_err(|e| failed("make", parent, &e)),
            None => Ok(()),
        };
        written
            .and_then(|()| std::fs::write(&copy, lock.bytes).map_err(|e| failed("write", &copy, &e)))
            .map_err(copied)?;
    }
    // osv-scanner names each file it scanned by its path with the symbolic links followed.
    let tree = dir.canonicalize().map_err(|e| copied(failed("resolve", dir, &e)))?;
    let argv = osv_scanner_argv(&options(allowed), scanned.iter().map(|lock| Path::new(lock.path)));
    let Some(report) = osv_scanner_report::<Report>(&argv, &tree)? else {
        return Ok(vec![]);
    };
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

/// osv-scanner's options to look up licenses against the allow list `allowed`, and nothing else: no package goes to
/// osv.dev for its advisories, and none is analysed for calls.
fn options(allowed: &[String]) -> [String; 3] {
    [
        format!("--licenses={}", allowed.join(",")),
        "--x-disable-plugins=vulnmatch/osvdev".into(),
        "--no-call-analysis=all".into(),
    ]
}

/// A package at a version the change added, under a license off the list: (name, version as listed, the licenses off
/// the list).
type OffTheList<'a> = (&'a str, &'a str, &'a [String]);

/// The findings on `lock` of `packages`, what osv-scanner reported on it, for each at a version the change added
/// under a license off the list, by package and version.
fn off_the_list<'a>(lock: &'a Scanned, packages: impl Iterator<Item = &'a Licensed>) -> Vec<Finding> {
    let mut found: Vec<OffTheList> = vec![];
    for p in packages.filter(|p| !p.license_violations.is_empty()) {
        let (reported, violations) = (p.package.name.as_str(), p.license_violations.as_slice());
        for (name, listed) in &lock.added {
            let reports = |version: &str| match go_replacement(version) {
                // osv-scanner reports a go.mod module a `replace` swaps as what replaces it: the module at its own
                // version, or the directory at none.
                Some((module, at)) => module == reported && at.is_none_or(|at| same_version(at, &p.package.version)),
                None => *name == reported && same_version(version, &p.package.version),
            };
            found.extend(listed.iter().filter(|v| reports(v)).map(|version| (*name, *version, violations)));
        }
    }
    found.sort();
    found.dedup();
    found
        .into_iter()
        .map(|(name, version, licenses)| {
            let named: Vec<String> = licenses.iter().map(|l| license_named(l)).collect();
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

/// `license`, as osv-scanner reports one off the list, as a finding's message names it: an SPDX id or expression in
/// backticks, or what deps.dev's words for a license it cannot name by one mean.
fn license_named(license: &str) -> String {
    match license {
        "UNKNOWN" => "a license deps.dev does not know".into(),
        "non-standard" => "a license deps.dev knows no SPDX id for".into(),
        id => format!("`{id}`"),
    }
}

/// Whether `listed`, a version as lock_edits::PackageEdit lists it, is the version osv-scanner reports as `reported`:
/// the same but for anything in parentheses after it (a git or URL source, or what replaces a go.mod module), and the
/// `v` that starts a Go module's, which osv-scanner leaves out.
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
    /// Each license, an SPDX id or expression, `UNKNOWN` or `non-standard` ([`license_named`]); none when the list
    /// takes them all.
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
        let added: &[(&str, &[&str])] = &[("b", &["2.0.0"]), ("a", &["1.0.0"]), ("c", &["0.16.20"])];
        let reported: &[(&str, &str, &[&str])] = &[
            ("b", "2.0.0", &["GPL-3.0", "UNKNOWN"]),
            ("a", "1.0.0", &["UNKNOWN"]),
            ("c", "0.16.20", &["non-standard"]),
        ];
        assert_eq!(
            messages(added, reported),
            [
                "`a` 1.0.0 is under a license deps.dev does not know, which `licenses.allow` does not take",
                "`b` 2.0.0 is under `GPL-3.0` and a license deps.dev does not know, which `licenses.allow` does not \
                 take",
                "`c` 0.16.20 is under a license deps.dev knows no SPDX id for, which `licenses.allow` does not take",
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
    fn a_module_go_mod_replaces_is_judged_by_the_one_that_replaces_it() {
        // `example.com/kept` is required at v2.0.0 with no replace; `example.com/other-fork` replaces nothing listed.
        let added: &[(&str, &[&str])] = &[
            ("example.com/lib", &["v1.0.0 (=> example.com/gpl-fork v1.3.0)"]),
            ("example.com/kept", &["v2.0.0"]),
        ];
        let reported: &[(&str, &str, &[&str])] = &[
            ("example.com/gpl-fork", "1.3.0", &["GPL-3.0"]),
            ("example.com/other-fork", "1.0.0", &["GPL-3.0"]),
            ("example.com/lib", "1.0.0", &["GPL-3.0"]),
        ];
        assert_eq!(
            messages(added, reported),
            ["`example.com/lib` v1.0.0 (=> example.com/gpl-fork v1.3.0) is under `GPL-3.0`, which `licenses.allow` \
              does not take"]
        );
    }

    #[test]
    fn a_replace_alone_to_a_module_off_the_list_is_a_finding_naming_it() {
        let go_mod = |replace: &str| format!("module m\n\nrequire example.com/lib v1.0.0\n{replace}").into_bytes();
        let lock = LockFile {
            path: "go.mod".into(),
            base_path: "go.mod".into(),
            base: Ok(Some(go_mod(""))),
            head: Ok(Some(go_mod("replace example.com/lib => example.com/gpl-fork v1.3.0\n"))),
        };
        let edits = crate::lock_edits::lock_edits(&[lock]);
        let packages = edits[0].packages.as_ref().unwrap();
        let heads: Vec<Vec<&str>> = packages.iter().map(|p| p.head.iter().map(String::as_str).collect()).collect();
        let added: Vec<(&str, &[&str])> = packages.iter().zip(&heads).map(|(p, h)| (p.name.as_str(), &h[..])).collect();
        let reported: &[(&str, &str, &[&str])] = &[("example.com/gpl-fork", "1.3.0", &["GPL-3.0"])];
        assert_eq!(
            messages(&added, reported),
            ["`example.com/lib` v1.0.0 (=> example.com/gpl-fork v1.3.0) is under `GPL-3.0`, which `licenses.allow` \
              does not take"]
        );
    }

    #[test]
    fn a_module_replaced_by_itself_at_another_version_is_judged_at_that_version() {
        let added: &[(&str, &[&str])] = &[("example.com/a", &["v1.0.0 (=> example.com/a v1.5.0)"])];
        let reported: &[(&str, &str, &[&str])] = &[("example.com/a", "1.5.0", &["GPL-3.0"])];
        assert_eq!(
            messages(added, reported),
            ["`example.com/a` v1.0.0 (=> example.com/a v1.5.0) is under `GPL-3.0`, which `licenses.allow` does not \
              take"]
        );
    }

    #[test]
    fn every_module_one_replaces_is_judged_and_a_directory_at_any_version() {
        let added: &[(&str, &[&str])] = &[
            ("example.com/a", &["v1.0.0 (=> example.com/fork v1.3.0)"]),
            ("example.com/b", &["v2.0.0 (=> example.com/fork v1.3.0)"]),
            ("example.com/c", &["v0.1.0 (=> ../c)"]),
        ];
        let reported: &[(&str, &str, &[&str])] =
            &[("example.com/fork", "1.3.0", &["GPL-3.0"]), ("../c", "", &["UNKNOWN"])];
        assert_eq!(
            messages(added, reported),
            [
                "`example.com/a` v1.0.0 (=> example.com/fork v1.3.0) is under `GPL-3.0`, which `licenses.allow` does \
                 not take",
                "`example.com/b` v2.0.0 (=> example.com/fork v1.3.0) is under `GPL-3.0`, which `licenses.allow` does \
                 not take",
                "`example.com/c` v0.1.0 (=> ../c) is under a license deps.dev does not know, which `licenses.allow` \
                 does not take",
            ]
        );
    }

    #[test]
    fn a_lock_file_whose_packages_could_not_be_listed_is_a_finding_that_says_so_without_osv_scanner() {
        let lock = LockFile {
            path: "Cargo.lock".into(),
            base_path: "Cargo.lock".into(),
            base: Ok(None),
            head: Err("is not a regular file in the working tree".into()),
        };
        let edit = LockEdit {
            path: "Cargo.lock".into(),
            packages: Err("is not a regular file in the working tree".into()),
        };
        let (found, problems) = licenses(&[lock], &[edit], Some(&["MIT".to_string()]));
        assert_eq!(problems, Vec::<String>::new());
        let found: Vec<(Option<OsString>, String, String)> =
            found.into_iter().map(|f| (f.path, f.rule, f.message)).collect();
        assert_eq!(
            found,
            [(
                Some("Cargo.lock".into()),
                "not-run".to_string(),
                "The file is not a regular file in the working tree, so the licenses of its packages were not weighed."
                    .to_string()
            )]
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
        let argv = osv_scanner_argv(&options(&["MIT".into(), "Apache-2.0".into()]), [Path::new(&path)]);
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
