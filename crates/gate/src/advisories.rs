//! The advisories check: the known vulnerabilities, from OSV's database through osv-scanner, that a change brings in
//! with the packages its lock files lock (docs/quality-gate.md, "Advisories").

use std::collections::{BTreeSet, HashSet};
use std::ffi::{OsStr, OsString};
use std::path::Path;

use serde::Deserialize;

use crate::linters::tool_process;
use crate::lock_edits::LockFile;
use crate::report::Finding;
use crate::scratch_directory::ScratchDirectory;
use crate::settings::AdvisoryDatabase;
use crate::text::{self, series};

/// The check's name, which leads each of its findings' rules.
const CHECK: &str = "advisories";
/// The program the check runs, which it finds on PATH.
const OSV_SCANNER: &str = "osv-scanner";

/// The advisories the working-tree sides of `locks` bring in, as findings to weigh, and the failed conditions, each a
/// sentence, when osv-scanner could not say; none of either when `database` is None, which leaves the check off.
///
/// osv-scanner matches every package each side of each lock file locks against `database`. An advisory is brought in
/// when it affects a version of a package a lock file locks in the working tree and no version of the same package,
/// by name, that the same file locks at the base: a move into a version that an advisory of the old one still
/// affects brings in nothing. Advisories are compared by every id and alias osv-scanner groups them under, so the
/// same flaw under a CVE at the base and a GHSA in the working tree is one. A side the change adds or deletes, or that
/// is no regular file, locks nothing. Each finding, of severity "warning", is on the lock file, with no line; its rule
/// is `advisories` and the advisory's id, and its message names the package, the version, the advisory's summary as
/// the record gives it, where it has one, and its other ids. They come in the order of `locks`, then by package, version and id.
///
/// osv-scanner missing, failing, not finishing within process::TOOL_TIMEOUT seconds or printing no report the gate
/// can read is a failed condition, as is a directory to run it in that cannot be made, written or removed.
pub fn advisories(
    locks: &[LockFile],
    database: Option<AdvisoryDatabase>,
) -> (Vec<Finding>, Vec<String>) {
    let Some(database) = database else {
        return (vec![], vec![]);
    };
    let dir = match ScratchDirectory::new(&std::env::temp_dir()) {
        Ok(dir) => dir,
        Err(e) => {
            return (
                vec![],
                vec![not_run(&format!(
                    "could not make a directory to run it in: {e}"
                ))],
            )
        }
    };
    let scanned = scan(dir.path(), locks, database);
    let path = dir.path().to_path_buf();
    let mut conditions = vec![];
    if let Err(e) = dir.remove() {
        conditions.push(format!(
            "Could not remove the directory `{OSV_SCANNER}` ran in, `{}`: {e}.",
            path.display()
        ));
    }
    match scanned {
        Ok(scanned) => {
            let found = locks.iter().enumerate().flat_map(|(k, lock)| {
                let side = |at_base| {
                    scanned
                        .iter()
                        .filter(move |s| s.side == Some((k, at_base)))
                        .flat_map(|s| &s.packages)
                };
                brought_in(&lock.path, side(true), side(false))
            });
            (found.collect(), conditions)
        }
        Err(problem) => {
            conditions.insert(0, problem);
            (vec![], conditions)
        }
    }
}

/// The failed condition that osv-scanner did not run, `why` saying what stopped it.
fn not_run(why: &str) -> String {
    format!("`{OSV_SCANNER}` did not run: {why}.")
}

/// What osv-scanner, run in `dir` against `database`, reports on every side of `locks` that holds bytes, each written
/// into `dir` under its lock file's name; Err with the failed condition when it could not say.
fn scan(
    dir: &Path,
    locks: &[LockFile],
    database: AdvisoryDatabase,
) -> Result<Vec<Scanned>, String> {
    let mut argv: Vec<OsString> = [
        OSV_SCANNER,
        "scan",
        "source",
        "--format",
        "json",
        "--no-call-analysis=all",
    ]
    .map(OsString::from)
    .into();
    argv.extend(
        match database {
            AdvisoryDatabase::Download => {
                &["--offline-vulnerabilities", "--download-offline-databases"][..]
            }
            AdvisoryDatabase::Local => &["--offline"][..],
        }
        .iter()
        .map(OsString::from),
    );
    let mut written = false;
    for (k, lock) in locks.iter().enumerate() {
        for (at_base, side) in [(true, &lock.base), (false, &lock.head)] {
            let (Ok(Some(bytes)), Some(name)) = (side, Path::new(&lock.path).file_name()) else {
                continue;
            };
            // Relative to `dir`, so that no colon of a temporary directory's path reads as osv-scanner's
            // `<parser>:<path>`; the directory's name says which side of which lock file osv-scanner reports on.
            let copy = Path::new(&side_dir(k, at_base)).join(name);
            let write = std::fs::create_dir(dir.join(side_dir(k, at_base)))
                .and_then(|()| std::fs::write(dir.join(&copy), bytes));
            write.map_err(|e| {
                not_run(&format!(
                    "could not write a copy of `{}` to scan: {e}",
                    text::shown_path(&lock.path)
                ))
            })?;
            argv.extend([OsString::from("--lockfile"), copy.into_os_string()]);
            written = true;
        }
    }
    if !written {
        return Ok(vec![]);
    }
    let argv: Vec<&OsStr> = argv.iter().map(OsString::as_os_str).collect();
    let done = tool_process(OSV_SCANNER, &argv, dir)?;
    // 1 means it found advisories, 0 none.
    if !matches!(done.status, 0 | 1) {
        return Err(format!(
            "`{OSV_SCANNER}` failed with exit status {}: {}",
            done.status,
            done.said()
        ));
    }
    let report: Report = serde_json::from_slice(&done.stdout)
        .map_err(|e| format!("`{OSV_SCANNER}` printed no report the gate could read: {e}."))?;
    Ok(report.results)
}

/// The name of the directory that holds the copy of the base's side, when `at_base`, or the working tree's, of the
/// `k`th lock file, from 0.
fn side_dir(k: usize, at_base: bool) -> String {
    format!("{k}-{}", if at_base { "base" } else { "head" })
}

/// The findings, on the lock file at `path`, of the advisories osv-scanner finds for its packages at `head` that it
/// does not find for the same packages at `base`, as [`advisories`] says.
fn brought_in<'a>(
    path: &OsString,
    base: impl Iterator<Item = &'a Affected>,
    head: impl Iterator<Item = &'a Affected>,
) -> Vec<Finding> {
    let mut known: HashSet<(&str, &str)> = HashSet::new();
    for affected in base {
        for group in &affected.groups {
            known.extend(group.names().map(|id| (affected.package.name.as_str(), id)));
        }
    }
    let mut found: Vec<(&Affected, &Group)> = head
        .flat_map(|affected| affected.groups.iter().map(move |group| (affected, group)))
        .filter(|(affected, group)| {
            !group
                .names()
                .any(|id| known.contains(&(affected.package.name.as_str(), id)))
        })
        .collect();
    found.sort_by(|(a, g), (b, h)| {
        (&a.package.name, &a.package.version, &g.ids).cmp(&(
            &b.package.name,
            &b.package.version,
            &h.ids,
        ))
    });
    found
        .into_iter()
        .map(|(affected, group)| finding(path, affected, group))
        .collect()
}

/// The finding, on the lock file at `path`, that `group`, one advisory under all its ids, affects `affected`. Its rule
/// names the advisory by its first id, so its message does not.
fn finding(path: &OsString, affected: &Affected, group: &Group) -> Finding {
    let id = group.ids.first().map_or("", String::as_str);
    let mut message = format!(
        "`{}` {} is affected",
        affected.package.name, affected.package.version
    );
    let summary = (affected.vulnerabilities.iter())
        .filter(|v| group.ids.contains(&v.id))
        .map(|v| text::py_strip(&v.summary))
        .find(|s| !s.is_empty());
    if let Some(summary) = summary {
        message += &format!(": {}", text::one_line(summary));
    }
    let others: BTreeSet<&str> = group.names().filter(|&n| n != id).collect();
    if !others.is_empty() {
        let others: Vec<String> = others.into_iter().map(String::from).collect();
        message += &format!(" (also {})", series(&others, None));
    }
    Finding {
        path: Some(path.clone()),
        line: None,
        severity: "warning".into(),
        rule: format!("{CHECK} {id}"),
        message,
    }
}

/// osv-scanner's JSON report, the part the check reads (<https://google.github.io/osv-scanner/output/>).
#[derive(Deserialize)]
struct Report {
    #[serde(default)]
    results: Vec<Scanned>,
}

/// What osv-scanner reports on one file it scanned: each package it found an advisory for.
#[derive(Deserialize)]
struct Scanned {
    /// Which side of which lock file the file is a copy of, as (index in the locks, at the base), read from the name of
    /// the directory that holds it ([`side_dir`]); None for a file the check did not write.
    #[serde(rename = "source", deserialize_with = "side_of")]
    side: Option<(usize, bool)>,
    #[serde(default)]
    packages: Vec<Affected>,
}

/// [`Scanned::side`] from osv-scanner's `source`, which names the file it scanned by its absolute path.
fn side_of<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<(usize, bool)>, D::Error> {
    #[derive(Deserialize)]
    struct Source {
        path: String,
    }
    let source = Source::deserialize(deserializer)?;
    let dir = Path::new(&source.path)
        .parent()
        .and_then(Path::file_name)
        .and_then(OsStr::to_str)
        .unwrap_or("");
    let side = dir
        .split_once('-')
        .and_then(|(k, side)| Some((k.parse().ok()?, side)));
    Ok(match side {
        Some((k, "base")) => Some((k, true)),
        Some((k, "head")) => Some((k, false)),
        _ => None,
    })
}

/// A package osv-scanner found advisories for, with them, and the groups it puts them in, each one advisory.
#[derive(Deserialize)]
struct Affected {
    package: Package,
    #[serde(default)]
    vulnerabilities: Vec<Vulnerability>,
    #[serde(default)]
    groups: Vec<Group>,
}

#[derive(Deserialize)]
struct Package {
    name: String,
    #[serde(default)]
    version: String,
}

/// One advisory record of OSV's.
#[derive(Deserialize)]
struct Vulnerability {
    id: String,
    /// One line on what is wrong; empty when the record has none.
    #[serde(default)]
    summary: String,
}

/// One advisory as osv-scanner groups its records: the ids of the records it found, the first the one it is known
/// by, and every alias they give, which may repeat an id.
#[derive(Deserialize)]
struct Group {
    ids: Vec<String>,
    #[serde(default)]
    aliases: Vec<String>,
}

impl Group {
    /// Every name the advisory goes by, its ids and its aliases.
    fn names(&self) -> impl Iterator<Item = &str> {
        self.ids.iter().chain(&self.aliases).map(String::as_str)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An advisory as a test gives it: (ids, aliases, summary).
    type Advisory<'a> = (&'a [&'a str], &'a [&'a str], &'a str);

    /// osv-scanner's report on the packages `affected`, each (name, version, its advisories), as a JSON result for the
    /// file at `path`.
    fn result(path: &str, affected: &[(&str, &str, &[Advisory])]) -> serde_json::Value {
        let packages: Vec<serde_json::Value> = affected
            .iter()
            .map(|(name, version, groups)| {
                let vulnerabilities: Vec<serde_json::Value> = (groups.iter())
                    .flat_map(|(ids, _, summary)| {
                        ids.iter()
                            .map(move |id| serde_json::json!({"id": id, "summary": summary}))
                    })
                    .collect();
                let groups: Vec<serde_json::Value> = groups
                    .iter()
                    .map(|(ids, aliases, _)| serde_json::json!({"ids": ids, "aliases": aliases}))
                    .collect();
                serde_json::json!({
                    "package": {"name": name, "version": version, "ecosystem": "crates.io"},
                    "vulnerabilities": vulnerabilities,
                    "groups": groups,
                })
            })
            .collect();
        serde_json::json!({"source": {"path": path, "type": "lockfile"}, "packages": packages})
    }

    /// The (rule, message) of each finding [`brought_in`] gives for the results `base` and `head`.
    fn found(base: serde_json::Value, head: serde_json::Value) -> Vec<(String, String)> {
        let read = |v| serde_json::from_value::<Scanned>(v).unwrap();
        let (base, head) = (read(base), read(head));
        let findings = brought_in(
            &"Cargo.lock".into(),
            base.packages.iter(),
            head.packages.iter(),
        );
        assert!(findings.iter().all(|f| f.path == Some("Cargo.lock".into())
            && f.line.is_none()
            && f.severity == "warning"));
        findings.into_iter().map(|f| (f.rule, f.message)).collect()
    }

    #[test]
    fn an_advisory_the_base_s_package_had_under_any_of_its_names_is_not_brought_in() {
        let base = result(
            "/t/0-base/Cargo.lock",
            &[(
                "smallvec",
                "1.6.0",
                &[(&["RUSTSEC-1"], &["CVE-1"], "Old flaw")],
            )],
        );
        let head = result(
            "/t/0-head/Cargo.lock",
            &[
                (
                    "smallvec",
                    "1.6.1",
                    &[
                        (&["GHSA-1"], &["CVE-1"], "Old flaw"),
                        (&["RUSTSEC-2"], &[], "New flaw"),
                    ],
                ),
                (
                    "other",
                    "1.0.0",
                    &[(&["RUSTSEC-1"], &["CVE-1"], "Old flaw")],
                ),
            ],
        );
        assert_eq!(
            found(base, head),
            [
                (
                    "advisories RUSTSEC-1".to_string(),
                    "`other` 1.0.0 is affected: Old flaw (also CVE-1)".to_string()
                ),
                (
                    "advisories RUSTSEC-2".into(),
                    "`smallvec` 1.6.1 is affected: New flaw".into()
                ),
            ]
        );
    }

    #[test]
    fn an_advisory_under_several_ids_is_one_finding_by_its_first() {
        let head = result(
            "/t/0-head/Cargo.lock",
            &[(
                "a",
                "1.0.0",
                &[(&["RUSTSEC-9", "GHSA-9"], &["CVE-9", "GHSA-9"], "")],
            )],
        );
        assert_eq!(
            found(result("/t/0-base/Cargo.lock", &[]), head),
            [(
                "advisories RUSTSEC-9".to_string(),
                "`a` 1.0.0 is affected (also CVE-9 and GHSA-9)".to_string()
            )]
        );
    }

    #[test]
    fn a_scanned_file_is_known_by_the_directory_of_its_copy() {
        let side = |path: &str| {
            serde_json::from_value::<Scanned>(result(path, &[]))
                .unwrap()
                .side
        };
        assert_eq!(side("/tmp/gate-1-0/3-base/uv.lock"), Some((3, true)));
        assert_eq!(side("/tmp/gate-1-0/0-head/go.mod"), Some((0, false)));
        assert_eq!(side("/tmp/gate-1-0/0-left/go.mod"), None);
        assert_eq!(side("/tmp/gate-1-0/x-head/go.mod"), None);
        assert_eq!(side("go.mod"), None);
    }

    #[test]
    fn the_check_is_off_without_a_database() {
        let lock = LockFile {
            path: "Cargo.lock".into(),
            base: Ok(None),
            head: Ok(Some(b"version = 4\n".to_vec())),
        };
        assert_eq!(advisories(&[lock], None), (vec![], vec![]));
    }

    #[test]
    fn a_copy_that_cannot_be_written_is_a_condition_that_says_so() {
        let lock = LockFile {
            path: "Cargo.lock".into(),
            base: Ok(None),
            head: Ok(Some(b"version = 4\n".to_vec())),
        };
        let gone =
            std::env::temp_dir().join(format!("gate-{}-no-such-directory", std::process::id()));
        let Err(problem) = scan(&gone, &[lock], AdvisoryDatabase::Local) else {
            panic!("a copy was written into {}", gone.display());
        };
        assert!(
            problem.starts_with(
                "`osv-scanner` did not run: could not write a copy of `Cargo.lock` to scan: "
            ),
            "{problem}"
        );
        assert!(problem.ends_with('.'), "{problem}");
    }
}
