//! The advisories check, as the `gate` binary runs osv-scanner over real git repositories against a database of
//! made-up advisories the tests write, never the network.

use std::path::{Path, PathBuf};
use std::process::Command;

use common::Repo;

mod common;

/// A gate.toml that turns the Python linters off and the advisories check on, against osv-scanner's local database.
const ADVISORIES_ON: (&str, &[u8]) = (
    "gate.toml",
    b"[linters]\nruff = []\nmypy = []\n\n[advisories]\ndatabase = \"local\"\n",
);

/// A made-up OSV record: (ecosystem, id, aliases, package, the version it is fixed in, summary). It affects every
/// version before the fixed one.
type Record<'a> = (&'a str, &'a str, &'a [&'a str], &'a str, &'a str, &'a str);

/// OSV's records of the advisories the tests match against, one ecosystem of each lock file.
const RECORDS: [Record; 4] = [
    (
        "crates.io",
        "RUSTSEC-2099-0001",
        &["CVE-2099-1"],
        "smallvec",
        "1.6.1",
        "Smallvec overflows",
    ),
    (
        "PyPI",
        "PYSEC-2099-1",
        &[],
        "requests",
        "2.32.0",
        "Requests leaks headers",
    ),
    (
        "Go",
        "GO-2099-0001",
        &[],
        "golang.org/x/text",
        "0.3.8",
        "Text panics",
    ),
    // The same flaw as RUSTSEC-2099-0001 under GitHub's id, as OSV's database holds both.
    (
        "crates.io",
        "GHSA-2099-aaaa-bbbb",
        &["CVE-2099-1"],
        "smallvec",
        "1.6.1",
        "Smallvec overflows",
    ),
];

/// Writes `records` as the database osv-scanner reads offline from the directory it gives back, which
/// OSV_SCANNER_LOCAL_DB_CACHE_DIRECTORY names: a zip of OSV JSON records per ecosystem, at
/// `osv-scalibr/<ecosystem>/all.zip` under it, as osv-scanner 2.7.1 keeps its download.
fn database(repo: &Repo, records: &[Record]) -> PathBuf {
    let dir = repo.outside.join("osv");
    for (ecosystem, id, aliases, package, fixed, summary) in records {
        let range = if *ecosystem == "Go" {
            "SEMVER"
        } else {
            "ECOSYSTEM"
        };
        let record = serde_json::json!({
            "schema_version": "1.6.0",
            "id": id,
            "aliases": aliases,
            "modified": "2099-01-01T00:00:00Z",
            "summary": summary,
            "affected": [{
                "package": {"ecosystem": ecosystem, "name": package},
                "ranges": [{"type": range, "events": [{"introduced": "0"}, {"fixed": fixed}]}],
            }],
        });
        let zip = dir.join("osv-scalibr").join(ecosystem).join("all.zip");
        std::fs::create_dir_all(zip.parent().unwrap()).unwrap();
        let add = "import sys, zipfile\n\
                   with zipfile.ZipFile(sys.argv[1], 'a') as z: z.writestr(sys.argv[2] + '.json', sys.argv[3])\n";
        let done = Command::new("python3")
            .args(["-I", "-c", add])
            .arg(&zip)
            .args([id.to_string(), record.to_string()])
            .output()
            .unwrap();
        assert!(
            done.status.success(),
            "{}",
            String::from_utf8_lossy(&done.stderr)
        );
    }
    dir
}

/// The gate's quality.json on the change from HEAD to the working tree of `repo`, every file in it tracked, with
/// `bin`, when given, ahead of PATH and the database at `db`.
fn report(repo: &Repo, bin: Option<&Path>, db: &Path) -> serde_json::Value {
    repo.git(&["add", "-A"]);
    let path = repo.stub_linters();
    let path = match bin {
        Some(bin) => format!("{}:{path}", bin.display()),
        None => path,
    };
    let done = repo
        .gate_command("HEAD")
        .arg("--out")
        .arg(repo.outside.join("quality.md"))
        .env("PATH", path)
        .env("OSV_SCANNER_LOCAL_DB_CACHE_DIRECTORY", db)
        .output()
        .unwrap();
    assert!(
        matches!(done.status.code(), Some(0 | 1)),
        "{}",
        String::from_utf8_lossy(&done.stderr)
    );
    serde_json::from_slice(&std::fs::read(repo.outside.join("quality.json")).unwrap()).unwrap()
}

/// The (path, rule, message, fails) of each finding of the advisories check in `report`.
fn advisories(report: &serde_json::Value) -> Vec<(String, String, String, bool)> {
    let findings = report["findings"].as_array().unwrap().iter();
    let ours = findings.filter(|f| f["check"] == "advisories");
    ours.map(|f| {
        let text = |key: &str| f[key].as_str().unwrap().to_string();
        (
            text("path"),
            text("rule"),
            text("message"),
            f["fails"].as_bool().unwrap(),
        )
    })
    .collect()
}

fn failed_conditions(report: &serde_json::Value) -> Vec<String> {
    let conditions = report["failed_conditions"].as_array().unwrap().iter();
    conditions
        .map(|c| c.as_str().unwrap().to_string())
        .collect()
}

const CRATES_IO: &str = "registry+https://github.com/rust-lang/crates.io-index";

fn cargo_lock(packages: &[(&str, &str)]) -> String {
    let mut out = String::from("version = 4\n");
    for (name, version) in packages {
        out += &format!(
            "\n[[package]]\nname = \"{name}\"\nversion = \"{version}\"\nsource = \"{CRATES_IO}\"\n"
        );
    }
    out
}

fn uv_lock(packages: &[(&str, &str)]) -> String {
    let mut out = String::from("version = 1\nrequires-python = \">=3.12\"\n");
    for (name, version) in packages {
        out += &format!("\n[[package]]\nname = \"{name}\"\nversion = \"{version}\"\n");
        out += "source = { registry = \"https://pypi.org/simple\" }\n";
    }
    out
}

fn go_mod(requires: &[(&str, &str)]) -> String {
    let lines: String = requires
        .iter()
        .map(|(m, v)| format!("\t{m} {v}\n"))
        .collect();
    format!("module example.com/svc\n\ngo 1.22\n\nrequire (\n{lines})\n")
}

#[test]
fn a_change_into_an_affected_version_brings_its_advisory_in_for_each_kind_of_lock_file() {
    let repo = Repo::with(&[
        ADVISORIES_ON,
        (
            "Cargo.lock",
            cargo_lock(&[("smallvec", "1.6.1")]).as_bytes(),
        ),
        ("py/uv.lock", uv_lock(&[("idna", "3.7")]).as_bytes()),
        (
            "svc/go.mod",
            go_mod(&[("golang.org/x/text", "v0.3.8")]).as_bytes(),
        ),
    ]);
    repo.put(
        "Cargo.lock",
        cargo_lock(&[("smallvec", "1.6.0")]).as_bytes(),
    );
    repo.put(
        "py/uv.lock",
        uv_lock(&[("idna", "3.7"), ("requests", "2.31.0")]).as_bytes(),
    );
    repo.put(
        "svc/go.mod",
        go_mod(&[("golang.org/x/text", "v0.3.7")]).as_bytes(),
    );
    let db = database(&repo, &RECORDS);

    let report = report(&repo, None, &db);
    assert_eq!(failed_conditions(&report), Vec::<String>::new());
    let found =
        |path: &str, rule: &str, message: &str| (path.into(), rule.into(), message.into(), false);
    assert_eq!(
        advisories(&report),
        [
            found(
                "Cargo.lock",
                "advisories RUSTSEC-2099-0001",
                "`smallvec` 1.6.0 is affected: Smallvec overflows (also CVE-2099-1 and GHSA-2099-aaaa-bbbb)",
            ),
            found(
                "py/uv.lock",
                "advisories PYSEC-2099-1",
                "`requests` 2.31.0 is affected: Requests leaks headers",
            ),
            found(
                "svc/go.mod",
                "advisories GO-2099-0001",
                "`golang.org/x/text` 0.3.7 is affected: Text panics",
            ),
        ]
    );
    let md = std::fs::read_to_string(repo.outside.join("quality.md")).unwrap();
    assert!(
        md.contains(
            "warning advisories GO-2099-0001: `golang.org/x/text` 0.3.7 is affected: Text panics\n"
        ),
        "{md}"
    );
}

#[test]
fn an_advisory_the_base_s_version_of_the_package_had_is_not_brought_in() {
    let repo = Repo::with(&[
        ADVISORIES_ON,
        ("uv.lock", uv_lock(&[("requests", "2.30.0")]).as_bytes()),
        (
            "Cargo.lock",
            cargo_lock(&[("smallvec", "1.5.0"), ("serde", "1.0.1")]).as_bytes(),
        ),
    ]);
    // requests stays affected by the same advisory, and smallvec, its version unchanged, by its two, while another
    // crate moves.
    repo.put("uv.lock", uv_lock(&[("requests", "2.31.0")]).as_bytes());
    repo.put(
        "Cargo.lock",
        cargo_lock(&[("smallvec", "1.5.0"), ("serde", "1.0.2")]).as_bytes(),
    );
    let db = database(&repo, &RECORDS);

    let report = report(&repo, None, &db);
    assert_eq!(failed_conditions(&report), Vec::<String>::new());
    assert_eq!(advisories(&report), []);
}

#[test]
fn advisories_are_off_unless_gate_toml_turns_them_on() {
    let repo = Repo::with(&[
        common::NO_PYTHON_LINTERS,
        (
            "Cargo.lock",
            cargo_lock(&[("smallvec", "1.6.1")]).as_bytes(),
        ),
    ]);
    repo.put(
        "Cargo.lock",
        cargo_lock(&[("smallvec", "1.6.0")]).as_bytes(),
    );
    let db = database(&repo, &RECORDS);
    // Run, it would fail the gate.
    let bin = repo.stub("osv-scanner", "exit 3");

    let report = report(&repo, Some(&bin), &db);
    assert_eq!(failed_conditions(&report), Vec::<String>::new());
    assert_eq!(advisories(&report), []);
}

#[test]
fn lock_files_that_lock_no_package_hold_no_advisory() {
    let repo = Repo::with(&[ADVISORIES_ON]);
    // osv-scanner finds no package in either file, and says so with an exit status of its own.
    repo.put("svc/go.mod", b"module example.com/m\n");
    repo.put("Cargo.lock", b"version = 4\n");
    let db = database(&repo, &RECORDS);

    let report = report(&repo, None, &db);
    assert_eq!(failed_conditions(&report), Vec::<String>::new());
    assert_eq!(advisories(&report), []);
}

#[test]
fn the_tree_s_own_crates_and_projects_are_not_matched_against_the_registry() {
    let own_crate = |version: &str| {
        format!("version = 4\n\n[[package]]\nname = \"smallvec\"\nversion = \"{version}\"\n")
    };
    let own_project = |version: &str| {
        let package = format!("[[package]]\nname = \"requests\"\nversion = \"{version}\"\n");
        format!("version = 1\n\n{package}source = {{ editable = \".\" }}\n")
    };
    let repo = Repo::with(&[
        ADVISORIES_ON,
        ("Cargo.lock", own_crate("1.6.1").as_bytes()),
        ("py/uv.lock", own_project("2.32.0").as_bytes()),
    ]);
    // Each moves into a version the registry's package of its name is affected at.
    repo.put("Cargo.lock", own_crate("1.6.0").as_bytes());
    repo.put("py/uv.lock", own_project("2.31.0").as_bytes());
    let db = database(&repo, &RECORDS);

    let report = report(&repo, None, &db);
    assert_eq!(failed_conditions(&report), Vec::<String>::new());
    assert_eq!(advisories(&report), []);
}

#[test]
fn a_registry_crate_that_replaces_the_tree_s_own_of_its_name_brings_its_advisory_in() {
    let own_crate = "version = 4\n\n[[package]]\nname = \"smallvec\"\nversion = \"1.6.0\"\n";
    let repo = Repo::with(&[ADVISORIES_ON, ("Cargo.lock", own_crate.as_bytes())]);
    repo.put(
        "Cargo.lock",
        cargo_lock(&[("smallvec", "1.6.0")]).as_bytes(),
    );
    let db = database(&repo, &RECORDS);

    let report = report(&repo, None, &db);
    assert_eq!(failed_conditions(&report), Vec::<String>::new());
    let rules: Vec<String> = advisories(&report)
        .into_iter()
        .map(|(_, rule, _, _)| rule)
        .collect();
    assert_eq!(rules, ["advisories RUSTSEC-2099-0001"]);
}

#[test]
fn osv_scanner_failing_or_missing_is_a_failed_condition() {
    let repo = Repo::with(&[
        ADVISORIES_ON,
        (
            "Cargo.lock",
            cargo_lock(&[("smallvec", "1.6.1")]).as_bytes(),
        ),
    ]);
    repo.put(
        "Cargo.lock",
        cargo_lock(&[("smallvec", "1.6.0")]).as_bytes(),
    );
    // An empty database: osv-scanner has none for crates.io to match against.
    let db = database(&repo, &[]);

    let report = report(&repo, None, &db);
    let conditions = failed_conditions(&report);
    assert_eq!(conditions.len(), 1, "{conditions:?}");
    assert!(
        conditions[0].starts_with("`osv-scanner` failed with exit status 127: "),
        "{conditions:?}"
    );

    // PATH holds only the stubs and git, so osv-scanner is not on it.
    let git = Command::new("sh")
        .args(["-c", "command -v git"])
        .output()
        .unwrap();
    let git = PathBuf::from(String::from_utf8(git.stdout).unwrap().trim_end());
    let bin = repo.stub("git", &format!("exec '{}' \"$@\"", git.display()));
    let done = repo
        .gate_command("HEAD")
        .arg("--out")
        .arg(repo.outside.join("quality.md"))
        .env("PATH", &bin)
        .output()
        .unwrap();
    assert_eq!(
        done.status.code(),
        Some(1),
        "{}",
        String::from_utf8_lossy(&done.stderr)
    );
    let report: serde_json::Value =
        serde_json::from_slice(&std::fs::read(repo.outside.join("quality.json")).unwrap()).unwrap();
    let conditions = failed_conditions(&report);
    assert!(
        conditions.contains(&"`osv-scanner` is not installed: it is not on PATH.".to_string()),
        "{conditions:?}"
    );
}
