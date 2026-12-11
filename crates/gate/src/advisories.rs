//! The advisories check: the known vulnerabilities, from OSV's database through osv-scanner, that a change brings in
//! with the packages its lock files lock (docs/quality-gate.md, "Advisories").

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::change::Change;
use crate::copies::{copy_working_tree, failed};
use crate::lock_edits::{own_packages, LockFile};
use crate::osv_scanner::{not_run, osv_scanner_argv, osv_scanner_report, OSV_SCANNER};
use crate::report::Finding;
use crate::scratch_directory::in_scratch_directory;
use crate::settings::AdvisoryDatabase;
use crate::sources::regular_files_at_base;
use crate::text::{self, series};
use crate::tool::tool_process;

/// The advisories the working-tree sides of `locks`, the lock files of `change` as they were read, bring in, as
/// findings to weigh, and the failed conditions, each a sentence, when osv-scanner could not say; none of either when
/// `database` is None, which leaves the check off.
///
/// osv-scanner matches every package each side of each lock file locks against `database`. An advisory is brought in
/// when it affects a version of a package a lock file locks in the working tree and no version of the same package, by
/// name, that the same file locks at the base, the tree's own crates and projects (lock_edits::own_packages) being no
/// such packages on either side: a move into a version that an advisory of the old one still affects brings in
/// nothing. Of those, one that osv-scanner's Go call analysis, run in a copy of the working tree, says the module never
/// calls the code of is left out; an analysis that could not run, as for want of `go` or of a module's source, says
/// nothing, and the advisory stays. The base's side is not analysed: an advisory it had, called or not, is not brought
/// in, so a change that only starts calling its code brings in nothing. Advisories are compared by every id and alias
/// osv-scanner groups them under, so the same flaw under a CVE at the base and a GHSA in the working tree is one. A
/// side the change adds or deletes, or that is no regular file, locks nothing.
///
/// An advisory osv-scanner is told to ignore is not found on either side. It reads for both sides of a lock file the
/// base's `osv-scanner.toml` in the directory of the lock file's base path, and never the working tree's, so that only
/// a change already merged can silence an advisory ([`base_configs`]). It reads none where the base has no regular
/// file there, where it would not read the base's, and where the working tree puts two lock files into one directory
/// whose base files differ.
///
/// Each finding, of severity "warning", is on the lock file, with no line; its rule is the advisory's id, and its
/// message names the package, the version, the advisory's summary as the record gives it, where it has one, and its
/// other ids. They come in the order of `locks`, then by package, version and id, after a finding of the rule
/// `config-not-read` on each base `osv-scanner.toml` osv-scanner would not read beside a working tree's side, saying
/// why, by path.
///
/// osv-scanner missing, failing, not finishing within process::TOOL_TIMEOUT seconds or printing no report the gate
/// can read is a failed condition, as is a base `osv-scanner.toml` git cannot show, and a copy of the working tree or
/// of a base's file, or a directory to make it in, that cannot be made or removed.
pub fn advisories(
    change: &Change,
    locks: &[LockFile],
    database: Option<AdvisoryDatabase>,
) -> (Vec<Finding>, Vec<String>) {
    let Some(database) = database else {
        return (vec![], vec![]);
    };
    in_scratch_directory(OSV_SCANNER, |dir| {
        let scanned = base_configs(dir, change, locks).and_then(|(configs, notes)| {
            let base = scan(dir, change, locks, &configs, database, true)?;
            Ok((
                notes,
                base,
                scan(dir, change, locks, &configs, database, false)?,
            ))
        });
        let (notes, base, head) = match scanned {
            Ok(scanned) => scanned,
            Err(problem) => return (vec![], vec![problem]),
        };
        let found = locks
            .iter()
            .zip(base)
            .zip(head)
            .flat_map(|((lock, base), head)| {
                let fetched = |affected: Vec<Affected>, at_base| {
                    let own = own_packages(lock, at_base);
                    let fetched = affected
                        .into_iter()
                        .filter(|a| !own.contains(&a.package.name));
                    fetched.collect::<Vec<Affected>>()
                };
                brought_in(&lock.path, &fetched(base, true), &fetched(head, false))
            });
        (notes.into_iter().chain(found).collect(), vec![])
    })
}

/// The name of the file osv-scanner reads, beside a lock file it scans, for the advisories and packages to ignore
/// (<https://google.github.io/osv-scanner/configuration/>); it reads none in a directory above.
const CONFIG: &str = "osv-scanner.toml";

/// The bytes of the `osv-scanner.toml` osv-scanner is to read beside a lock file; None where it is to read none.
type Config = Option<Vec<u8>>;

/// The `osv-scanner.toml` osv-scanner is to read beside each of `locks`, in their order: the base's regular file in
/// the directory of the lock file's base path, None where the base has none there or osv-scanner would not read it,
/// as for TOML that does not parse or a key it does not know, and for a lock file with no working tree's side to
/// scan, which brings no advisory in whatever the base's scan ignores. With them, for each base file it would not
/// read, by path, a finding to weigh on that file, of the rule `config-not-read`, saying why. osv-scanner judges
/// the files in `dir`. Err with the failed condition when git cannot show the base's files, one cannot be written
/// to judge, or osv-scanner could not say.
fn base_configs(
    dir: &Path,
    change: &Change,
    locks: &[LockFile],
) -> Result<(Vec<Config>, Vec<Finding>), String> {
    let paths: Vec<Option<OsString>> = (locks.iter())
        .map(|lock| {
            let dir = Path::new(&lock.base_path).parent().unwrap_or(Path::new(""));
            let brings_in = matches!(lock.head, Ok(Some(_)));
            brings_in.then(|| dir.join(CONFIG).into_os_string())
        })
        .collect();
    let mut wanted: Vec<OsString> = paths.iter().flatten().cloned().collect();
    wanted.sort();
    wanted.dedup();
    let at_base = regular_files_at_base(change, &wanted)
        .map_err(|e| not_run(&format!("could not read the base's `{CONFIG}`: {}", e.0)))?;
    let mut read: HashMap<&OsString, &Vec<u8>> = HashMap::new();
    let mut notes = vec![];
    for path in &wanted {
        let Some(bytes) = at_base.get(path) else {
            continue;
        };
        match rejection(dir, bytes)? {
            None => {
                read.insert(path, bytes);
            }
            Some(why) => notes.push(Finding {
                path: Some(path.clone()),
                line: None,
                severity: "warning".into(),
                rule: "config-not-read".into(),
                message: format!(
                    "the base's file is not read, so no advisory it ignores is ignored: osv-scanner would not read \
                     it: {why}"
                ),
            }),
        }
    }
    let configs = paths
        .iter()
        .map(|path| path.as_ref().and_then(|p| read.get(p)).map(|b| b.to_vec()));
    Ok((configs.collect(), notes))
}

/// Why osv-scanner would not read `bytes` as an `osv-scanner.toml`, as it words it; None when it would. It is asked in
/// `dir`, given the file by `--config`, which it reads as it reads one beside a lock file but fails on one it would
/// not, and a lock file of no package to scan. Err with the failed condition when the files cannot be written or
/// osv-scanner could not say.
fn rejection(dir: &Path, bytes: &[u8]) -> Result<Option<String>, String> {
    let (config, lock) = (
        dir.join("config").join(CONFIG),
        dir.join("config/Cargo.lock"),
    );
    put_copy(&config, Some(bytes))
        .and_then(|()| put_copy(&lock, Some(b"version = 4\n")))
        .map_err(|e| {
            not_run(&format!(
                "could not write the base's `{CONFIG}` to check: {e}"
            ))
        })?;
    let options = [
        OsString::from("--offline"),
        "--config".into(),
        config.into(),
    ];
    let argv = osv_scanner_argv(&options, [lock.as_path()]);
    let argv: Vec<&OsStr> = argv.iter().map(OsString::as_os_str).collect();
    let done = tool_process(OSV_SCANNER, &argv, dir)?;
    let stderr = text::lossless(&done.stderr);
    let why = stderr
        .lines()
        .find_map(|line| line.strip_prefix("Failed to read config file: "));
    // 128 says the lock file locks no package, which osv-scanner learns only after reading the configuration; 127 is
    // its general error, a configuration it could not read among them (osv-scanner 2.7.1's return codes).
    match (done.status, why) {
        (128, _) => Ok(None),
        (127, Some(why)) => Ok(Some(text::py_strip(why).to_string())),
        _ => Err(format!(
            "`{OSV_SCANNER}` failed with exit status {}: {}",
            done.status,
            done.said()
        )),
    }
}

/// What osv-scanner, run against `database`, reports on the base's side of each of `locks`, when `at_base`, or on the
/// working tree's, in their order: each package it found advisories for, with them, and none for a side that holds no
/// bytes. It reads the working tree's sides in a copy of `change`'s working tree made in `dir`, with its Go call
/// analysis on, and the base's from their bytes alone, written into `dir`, with it off, since [`brought_in`] does not
/// weigh the base's; each side with `configs`' file for its lock file beside it, as [`scanned_tree`] places them.
/// Nothing is written when no side holds bytes. Err with the failed condition when a copy could not be made or
/// osv-scanner could not say.
fn scan(
    dir: &Path,
    change: &Change,
    locks: &[LockFile],
    configs: &[Config],
    database: AdvisoryDatabase,
    at_base: bool,
) -> Result<Vec<Vec<Affected>>, String> {
    let mut out: Vec<Vec<Affected>> = locks.iter().map(|_| vec![]).collect();
    let sides = sides(locks, configs, at_base);
    if sides.is_empty() {
        return Ok(out);
    }
    let tree = scanned_tree(dir, change, &sides, at_base)?;
    let argv = osv_scanner_argv(&options(database, at_base), sides.iter().map(|side| side.path.as_path()));
    let Some(report) = osv_scanner_report::<Report>(&argv, &tree)? else {
        return Ok(out);
    };
    for scanned in report.results {
        let side = sides
            .iter()
            .find(|side| tree.join(&side.path) == scanned.source.path);
        if let Some(side) = side {
            out[side.lock].extend(scanned.packages);
        }
    }
    Ok(out)
}

/// One side of a lock file that [`scan`] gives osv-scanner.
struct Side<'a> {
    /// The lock file's place in `locks`.
    lock: usize,
    /// Its path below the directory osv-scanner runs in: the base's under a directory named for `lock`, so that two of
    /// one name do not meet, by its name at the base, which says how to parse it; the working tree's at its own path.
    path: PathBuf,
    /// Its bytes, as `locks` read them, before any test command could rewrite the working tree's.
    bytes: &'a [u8],
    /// The `osv-scanner.toml` to read beside it, as [`base_configs`] gives it; None for none.
    config: Option<&'a [u8]>,
}

/// The sides of `locks` that hold bytes, the base's when `at_base`, else the working tree's, in the order of `locks`,
/// each with the file of `configs`, in the same order, to read beside it.
fn sides<'a>(locks: &'a [LockFile], configs: &'a [Config], at_base: bool) -> Vec<Side<'a>> {
    let mut out = vec![];
    for (lock, file) in locks.iter().enumerate() {
        let (bytes, path) = match at_base {
            true => {
                let name = Path::new(&file.base_path).file_name().unwrap_or_default();
                (&file.base, Path::new(&lock.to_string()).join(name))
            }
            false => (&file.head, PathBuf::from(&file.path)),
        };
        if let Ok(Some(bytes)) = bytes {
            let config = configs.get(lock).and_then(Option::as_deref);
            out.push(Side {
                lock,
                path,
                bytes,
                config,
            });
        }
    }
    out
}

/// The directory in `dir` that osv-scanner scans for `sides`, resolved with its symbolic links followed, as osv-scanner
/// names each file it scanned: for the working tree's sides (`at_base` false), a copy of `change`'s working tree, for
/// the Go call analysis; then in either, each side written at its path, and beside it its `config` in place of any
/// `osv-scanner.toml` the copy holds there, or none where it has none, or where two sides in one directory have
/// different ones. Err with the failed condition when it cannot be made.
fn scanned_tree(
    dir: &Path,
    change: &Change,
    sides: &[Side],
    at_base: bool,
) -> Result<PathBuf, String> {
    let (what, tree) = match at_base {
        true => ("base's lock files", dir.join("base")),
        false => ("working tree", dir.join("head")),
    };
    let code = match at_base {
        true => Ok(()),
        false => copy_working_tree(change, &tree),
    };
    let mut configs: BTreeMap<&Path, Option<&[u8]>> = BTreeMap::new();
    for side in sides {
        let dir = side.path.parent().unwrap_or(Path::new(""));
        let config = configs.entry(dir).or_insert(side.config);
        if *config != side.config {
            *config = None;
        }
    }
    let write = |side: &Side| put_copy(&tree.join(&side.path), Some(side.bytes));
    let place =
        |(dir, config): (&&Path, &Option<&[u8]>)| put_copy(&tree.join(dir).join(CONFIG), *config);
    code.and_then(|()| sides.iter().try_for_each(write))
        .and_then(|()| configs.iter().try_for_each(place))
        .and_then(|()| tree.canonicalize().map_err(|e| failed("resolve", &tree, &e)))
        .map_err(|e| not_run(&format!("could not copy the {what} to scan: {e}")))
}

/// Leaves at `copy` a regular file of `bytes`, or nothing when None, making its directory and first removing whatever
/// is there: a file, which the working tree's copy gives that file's mode, one that may not let it be written over, a
/// symbolic link or a directory. Err saying what could not be done.
fn put_copy(copy: &Path, bytes: Option<&[u8]>) -> Result<(), String> {
    if let Some(parent) = copy.parent() {
        std::fs::create_dir_all(parent).map_err(|e| failed("make", parent, &e))?;
    }
    let removed = match std::fs::symlink_metadata(copy) {
        Ok(found) if found.is_dir() => std::fs::remove_dir_all(copy),
        Ok(_) => std::fs::remove_file(copy),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    };
    removed.map_err(|e| failed("remove", copy, &e))?;
    match bytes {
        Some(bytes) => std::fs::write(copy, bytes).map_err(|e| failed("write", copy, &e)),
        None => Ok(()),
    }
}

/// osv-scanner's options to match against `database`, with its Go call analysis on for the working tree's sides and
/// off for the base's (`at_base`), which [`brought_in`] does not weigh.
fn options(database: AdvisoryDatabase, at_base: bool) -> Vec<&'static str> {
    let analysis = if at_base { "--no-call-analysis=all" } else { "--call-analysis=go" };
    let mut options = vec![analysis];
    options.extend(match database {
        AdvisoryDatabase::Download => ["--offline-vulnerabilities", "--download-offline-databases"].as_slice(),
        AdvisoryDatabase::Local => ["--offline"].as_slice(),
    });
    options
}

/// The findings, on the lock file at `path`, of the advisories osv-scanner finds for its packages at `head`, and does
/// not find for the same packages at `base`, that the working tree's module may call the code of, as [`advisories`]
/// says.
fn brought_in(path: &OsString, base: &[Affected], head: &[Affected]) -> Vec<Finding> {
    let mut known: HashSet<(&str, &str)> = HashSet::new();
    for affected in base {
        for group in &affected.groups {
            known.extend(group.names().map(|id| (affected.package.name.as_str(), id)));
        }
    }
    let mut found: Vec<(&Affected, &Group)> = head
        .iter()
        .flat_map(|affected| affected.groups.iter().map(move |group| (affected, group)))
        .filter(|(_, group)| group.called())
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
        rule: id.to_string(),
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
    source: Source,
    #[serde(default)]
    packages: Vec<Affected>,
}

#[derive(Deserialize)]
struct Source {
    /// The file's absolute path, as the directory osv-scanner ran in leads to it.
    path: PathBuf,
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
    /// What call analysis found of the record of each id it ran for; an id it did not run for is missing.
    #[serde(default)]
    experimental_analysis: HashMap<String, Analysis>,
}

#[derive(Deserialize)]
struct Analysis {
    /// False when the module never calls the code the record names.
    called: bool,
}

impl Group {
    /// Whether the module may call the code the advisory is in: false only when call analysis ran for every record of
    /// it and found each uncalled.
    fn called(&self) -> bool {
        (self.ids.iter()).any(|id| self.experimental_analysis.get(id).is_none_or(|a| a.called))
    }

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
        let findings = brought_in(&"Cargo.lock".into(), &base.packages, &head.packages);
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
                    "RUSTSEC-1".to_string(),
                    "`other` 1.0.0 is affected: Old flaw (also CVE-1)".to_string()
                ),
                (
                    "RUSTSEC-2".into(),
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
                "RUSTSEC-9".to_string(),
                "`a` 1.0.0 is affected (also CVE-9 and GHSA-9)".to_string()
            )]
        );
    }

    #[test]
    fn an_advisory_is_left_out_when_call_analysis_found_every_record_of_it_uncalled_in_the_working_tree() {
        // smallvec's advisories, each (ids, what call analysis found of each id, None where it did not run).
        let side = |path: &str, groups: &[(&[&str], &[Option<bool>])]| {
            let groups: Vec<serde_json::Value> = (groups.iter())
                .map(|(ids, called)| {
                    let analysis: serde_json::Map<String, serde_json::Value> =
                        (ids.iter().zip(called.iter()))
                            .filter_map(|(id, called)| {
                                Some((id.to_string(), serde_json::json!({"called": (*called)?})))
                            })
                            .collect();
                    serde_json::json!({"ids": ids, "experimental_analysis": analysis})
                })
                .collect();
            let package = serde_json::json!({"package": {"name": "smallvec", "version": "1.0.0"}, "groups": groups});
            serde_json::json!({"source": {"path": path}, "packages": [package]})
        };
        let base = side(
            "/t/base/Cargo.lock",
            &[(&["A"], &[Some(false)]), (&["B"], &[Some(true)])],
        );
        let head = side(
            "/t/head/Cargo.lock",
            &[
                // Known at the base, called or not there, whatever the working tree's analysis says.
                (&["A"], &[Some(true)]),
                (&["B"], &[None]),
                (&["C"], &[Some(false)]),
                (&["D", "D2"], &[Some(false), None]),
                (&["E", "E2"], &[Some(false), Some(true)]),
                (&["F", "F2"], &[Some(false), Some(false)]),
            ],
        );
        let rules: Vec<String> = found(base, head)
            .into_iter()
            .map(|(rule, _)| rule)
            .collect();
        assert_eq!(rules, ["D", "E"]);
    }

    #[test]
    fn the_check_is_off_without_a_database() {
        let lock = LockFile {
            path: "Cargo.lock".into(),
            base_path: "Cargo.lock".into(),
            base: Ok(None),
            head: Ok(Some(b"version = 4\n".to_vec())),
        };
        let change = Change {
            root: "/".into(),
            base: "b".into(),
            diff: vec![],
            changed: Default::default(),
            removal_points: Default::default(),
            files: vec![],
            mutmut_state: vec![],
            judged: vec![],
            settings: Default::default(),
            python: "python3".into(),
        };
        assert_eq!(advisories(&change, &[lock], None), (vec![], vec![]));
    }

    #[test]
    fn a_side_that_cannot_be_copied_is_a_condition_that_says_so() {
        // No directory can be made below a regular file.
        let dir = Path::new("/dev/null");
        let change = Change {
            root: "/".into(),
            base: "b".into(),
            diff: vec![],
            changed: Default::default(),
            removal_points: Default::default(),
            files: vec![],
            mutmut_state: vec![],
            judged: vec![],
            settings: Default::default(),
            python: "python3".into(),
        };
        let locks = [LockFile {
            path: "Cargo.lock".into(),
            base_path: "Cargo.lock".into(),
            base: Ok(Some(b"version = 4\n".to_vec())),
            head: Ok(Some(b"version = 4\n".to_vec())),
        }];
        for (at_base, what) in [(true, "base's lock files"), (false, "working tree")] {
            let Err(problem) = scan(
                dir,
                &change,
                &locks,
                &[None],
                AdvisoryDatabase::Local,
                at_base,
            ) else {
                panic!("the {what} was copied below {}", dir.display());
            };
            let start = format!("`osv-scanner` did not run: could not copy the {what} to scan: ");
            assert!(problem.starts_with(&start), "{problem}");
            assert!(problem.ends_with('.'), "{problem}");
        }
    }
}
