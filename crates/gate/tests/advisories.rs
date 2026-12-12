//! The advisories check, as the `gate` binary runs osv-scanner over real git repositories against a database of
//! made-up advisories the tests write, never the network.

use std::path::{Path, PathBuf};
use std::process::Command;

use common::Repo;

mod common;

/// A gate.toml that turns the Python and Go linters off and the advisories check on, against osv-scanner's local
/// database.
const ADVISORIES_ON: (&str, &[u8]) = (
    "gate.toml",
    b"[linters]\nruff = []\nmypy = []\ngolangci-lint = []\n\n[advisories]\ndatabase = \"local\"\n",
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
    report_with(repo, bin, db, &[])
}

/// As [`report`], with the variables `env` set besides.
fn report_with(repo: &Repo, bin: Option<&Path>, db: &Path, env: &[(&str, String)]) -> serde_json::Value {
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
        .envs(env.iter().map(|(k, v)| (k, v)))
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

/// The failed conditions of `report`, but those of the lock-files check: these lock files lock no project the tools
/// could resolve offline, a `uv.lock` without its `pyproject.toml` and a `go.mod` whose modules no proxy serves, so
/// `uv lock --check` and `go mod tidy -diff` cannot pass on them (tests/lock_files.rs judges that check).
fn failed_conditions(report: &serde_json::Value) -> Vec<String> {
    let conditions = report["failed_conditions"].as_array().unwrap().iter();
    let lock_step = |c: &str| c.contains("`uv lock --check`") || c.contains("`go mod tidy -diff`");
    conditions
        .map(|c| c.as_str().unwrap().to_string())
        .filter(|c| !lock_step(c))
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

    // PATH holds only the stubs, git and the tar that copies the base, so osv-scanner is not on it.
    let mut bin = PathBuf::new();
    for tool in ["git", "tar"] {
        let found = Command::new("sh")
            .args(["-c", &format!("command -v {tool}")])
            .output()
            .unwrap();
        let found = PathBuf::from(String::from_utf8(found.stdout).unwrap().trim_end());
        bin = repo.stub(tool, &format!("exec '{}' \"$@\"", found.display()));
    }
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

/// The Go environment of a module proxy in `repo`'s outside directory that serves the module `example.com/dep` at
/// v1.0.0, whose package `dep` has the functions `Used` and `Unused`, and of a module cache of its own there, which
/// lets go list the packages of a module that requires it, writing its go.sum, without the network.
fn dep_proxy(repo: &Repo) -> Vec<(&'static str, String)> {
    let at = repo.outside.join("goproxy/example.com/dep/@v");
    std::fs::create_dir_all(&at).unwrap();
    let go_mod = "module example.com/dep\n\ngo 1.22\n";
    std::fs::write(at.join("list"), "v1.0.0\n").unwrap();
    std::fs::write(at.join("v1.0.0.info"), r#"{"Version":"v1.0.0"}"#).unwrap();
    std::fs::write(at.join("v1.0.0.mod"), go_mod).unwrap();
    let zip = "import sys, zipfile\n\
               with zipfile.ZipFile(sys.argv[1], 'w') as z:\n\
               \x20   z.writestr('example.com/dep@v1.0.0/go.mod', sys.argv[2])\n\
               \x20   z.writestr('example.com/dep@v1.0.0/dep.go', sys.argv[3])\n";
    let done = Command::new("python3")
        .args(["-I", "-c", zip])
        .arg(at.join("v1.0.0.zip"))
        .args([go_mod, "package dep\n\nfunc Used() {}\n\nfunc Unused() {}\n"])
        .output()
        .unwrap();
    assert!(done.status.success(), "{}", String::from_utf8_lossy(&done.stderr));
    let outside = repo.outside.display();
    vec![
        ("GOPROXY", format!("file://{outside}/goproxy")),
        ("GOSUMDB", "off".into()),
        ("GOMODCACHE", format!("{outside}/gomodcache")),
        ("GOFLAGS", "-mod=mod -modcacherw".into()),
        ("GOTOOLCHAIN", "local".into()),
    ]
}

/// Adds to the Go database at `db` the advisory `id` of example.com/dep, in every version, in its function `symbol`.
fn dep_advisory(db: &Path, id: &str, symbol: &str) {
    let record = serde_json::json!({
        "schema_version": "1.6.0",
        "id": id,
        "modified": "2099-01-01T00:00:00Z",
        "summary": format!("{symbol} panics"),
        "affected": [{
            "package": {"ecosystem": "Go", "name": "example.com/dep"},
            "ranges": [{"type": "SEMVER", "events": [{"introduced": "0"}]}],
            "ecosystem_specific": {"imports": [{"path": "example.com/dep", "symbols": [symbol]}]},
        }],
    });
    let zip = db.join("osv-scalibr/Go/all.zip");
    std::fs::create_dir_all(zip.parent().unwrap()).unwrap();
    let add = "import sys, zipfile\n\
               with zipfile.ZipFile(sys.argv[1], 'a') as z: z.writestr(sys.argv[2] + '.json', sys.argv[3])\n";
    let done = Command::new("python3")
        .args(["-I", "-c", add])
        .arg(&zip)
        .args([id.to_string(), record.to_string()])
        .output()
        .unwrap();
    assert!(done.status.success(), "{}", String::from_utf8_lossy(&done.stderr));
}

#[test]
fn a_go_advisory_in_code_the_module_never_calls_is_not_brought_in() {
    let module = "module example.com/svc\n\ngo 1.22\n";
    let repo = Repo::with(&[ADVISORIES_ON, ("svc/go.mod", module.as_bytes())]);
    repo.put("svc/go.mod", format!("{module}\nrequire example.com/dep v1.0.0\n").as_bytes());
    repo.put("svc/main.go", b"package main\n\nimport \"example.com/dep\"\n\nfunc main() { dep.Used() }\n");
    let env = dep_proxy(&repo);
    let db = database(&repo, &[]);
    dep_advisory(&db, "GO-2099-0010", "Used");
    dep_advisory(&db, "GO-2099-0011", "Unused");

    let report = report_with(&repo, None, &db, &env);
    assert_eq!(failed_conditions(&report), Vec::<String>::new());
    let rules: Vec<String> = advisories(&report).into_iter().map(|(_, rule, _, _)| rule).collect();
    assert_eq!(rules, ["advisories GO-2099-0010"]);
}

#[test]
fn a_go_advisory_the_base_had_is_not_brought_in_when_call_analysis_cannot_run_on_the_working_tree() {
    let go_mod = "module example.com/svc\n\ngo 1.22\n\nrequire example.com/dep v1.0.0\n";
    let calls = |f: &str| format!("package main\n\nimport \"example.com/dep\"\n\nfunc main() {{ dep.{f}() }}\n");
    let repo = Repo::with(&[
        ADVISORIES_ON,
        ("svc/go.mod", go_mod.as_bytes()),
        ("svc/main.go", calls("Used").as_bytes()),
    ]);
    // The go.mod's edit makes it a lock file the check reads; the module no longer compiles, so go cannot analyse it,
    // and both advisories, one uncalled at the base, would count there.
    repo.put("svc/go.mod", format!("{go_mod}\n// edited\n").as_bytes());
    repo.put("svc/main.go", calls("Gone").as_bytes());
    let env = dep_proxy(&repo);
    let db = database(&repo, &[]);
    dep_advisory(&db, "GO-2099-0010", "Used");
    dep_advisory(&db, "GO-2099-0011", "Unused");

    let report = report_with(&repo, None, &db, &env);
    assert_eq!(failed_conditions(&report), Vec::<String>::new());
    assert_eq!(advisories(&report), []);
}

#[test]
fn a_renamed_lock_file_is_read_at_the_base_where_the_base_has_it() {
    let repo = Repo::with(&[ADVISORIES_ON, ("old/Cargo.lock", cargo_lock(&[("smallvec", "1.6.0")]).as_bytes())]);
    repo.git(&["mv", "old", "new"]);
    let db = database(&repo, &RECORDS);

    let report = report(&repo, None, &db);
    assert_eq!(failed_conditions(&report), Vec::<String>::new());
    assert_eq!(advisories(&report), []);
}

#[test]
fn a_lock_file_the_base_leaves_out_of_its_archives_is_read_at_the_base() {
    let repo = Repo::with(&[
        ADVISORIES_ON,
        (".gitattributes", b"Cargo.lock export-ignore\n"),
        ("Cargo.lock", cargo_lock(&[("smallvec", "1.6.0"), ("serde", "1.0.1")]).as_bytes()),
    ]);
    repo.put("Cargo.lock", cargo_lock(&[("smallvec", "1.6.0"), ("serde", "1.0.2")]).as_bytes());
    let db = database(&repo, &RECORDS);

    let report = report(&repo, None, &db);
    assert_eq!(failed_conditions(&report), Vec::<String>::new());
    assert_eq!(advisories(&report), []);
}

#[test]
fn a_go_advisory_on_a_module_only_the_base_s_go_sum_names_is_not_brought_in() {
    // Below go 1.17 osv-scanner reads the go.sum beside a go.mod too, and reports its modules as go.sum's, a file the
    // check does not ask for: they are left out on both sides, as go.mod files that old are rare.
    let module = |a: &str| format!("module example.com/svc\n\ngo 1.16\n\nrequire example.com/a {a}\n");
    let sum = "example.com/x v0.0.1 h1:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=\n";
    let repo = Repo::with(&[
        ADVISORIES_ON,
        ("svc/go.mod", module("v1.0.0").as_bytes()),
        ("svc/go.sum", sum.as_bytes()),
    ]);
    repo.put("svc/go.mod", module("v1.1.0").as_bytes());
    repo.put("svc/main.go", b"package main\n\nfunc main() { missing() }\n");
    let db = database(&repo, &[("Go", "GO-2099-0012", &[], "example.com/x", "0.1.0", "x panics")]);
    // A main.go that does not compile, and no module proxy, so call analysis cannot run in the working tree and leaves
    // every advisory in.
    let env = [("GOPROXY", "off".to_string()), ("GOFLAGS", "-mod=mod".to_string())];

    let report = report_with(&repo, None, &db, &env);
    assert_eq!(failed_conditions(&report), Vec::<String>::new());
    assert_eq!(advisories(&report), []);
}

#[test]
fn a_lock_file_a_test_command_rewrites_is_judged_as_the_change_left_it() {
    // The change moves smallvec from one fixed version to another; the test command, as a `cargo test` without
    // `--locked` may, relocks it into the version the advisory affects.
    let gate_toml = [ADVISORIES_ON.1, b"\n[[test]]\nname = \"relock\"\ncommand = [\"cp\", \"relocked\", \"Cargo.lock\"]\n"];
    let repo = Repo::with(&[
        ("gate.toml", &gate_toml.concat()),
        ("Cargo.lock", cargo_lock(&[("smallvec", "1.6.1")]).as_bytes()),
        ("relocked", cargo_lock(&[("smallvec", "1.6.0")]).as_bytes()),
    ]);
    repo.put("Cargo.lock", cargo_lock(&[("smallvec", "1.6.2")]).as_bytes());
    let db = database(&repo, &RECORDS);

    let report = report(&repo, None, &db);
    assert_eq!(failed_conditions(&report), Vec::<String>::new());
    assert_eq!(advisories(&report), []);
}

#[test]
fn a_read_only_lock_file_is_scanned() {
    // The copy of the working tree keeps the file's mode, and the side read before the tests is written over it.
    let repo = Repo::with(&[ADVISORIES_ON, ("Cargo.lock", cargo_lock(&[("smallvec", "1.6.1")]).as_bytes())]);
    repo.put("Cargo.lock", cargo_lock(&[("smallvec", "1.6.0")]).as_bytes());
    let lock = repo.repo.join("Cargo.lock");
    std::fs::set_permissions(&lock, std::os::unix::fs::PermissionsExt::from_mode(0o444)).unwrap();
    let db = database(&repo, &RECORDS);

    let report = report(&repo, None, &db);
    assert_eq!(failed_conditions(&report), Vec::<String>::new());
    assert_eq!(advisories(&report).len(), 1, "{report}");
}

/// An `osv-scanner.toml` that tells osv-scanner to ignore each advisory of `ids`.
fn ignoring(ids: &[&str]) -> String {
    ids.iter()
        .map(|id| format!("[[IgnoredVulns]]\nid = \"{id}\"\nreason = \"weighed\"\n\n"))
        .collect()
}

/// The rules of the advisories check's findings in `report`, with their paths.
fn rules(report: &serde_json::Value) -> Vec<(String, String)> {
    advisories(report)
        .into_iter()
        .map(|(path, rule, _, _)| (path, rule))
        .collect()
}

/// A repository whose base has `sub/Cargo.lock` lock a fixed smallvec, with `base_config` as `sub/osv-scanner.toml`
/// where given, and whose working tree moves it into the version RUSTSEC-2099-0001 affects, with `head_config` there
/// where given; and the database that holds that advisory alone.
fn smallvec_moved(base_config: Option<&str>, head_config: Option<&str>) -> (Repo, PathBuf) {
    let mut files = vec![ADVISORIES_ON];
    let lock = cargo_lock(&[("smallvec", "1.6.1")]);
    files.push(("sub/Cargo.lock", lock.as_bytes()));
    if let Some(config) = base_config {
        files.push(("sub/osv-scanner.toml", config.as_bytes()));
    }
    let repo = Repo::with(&files);
    repo.put(
        "sub/Cargo.lock",
        cargo_lock(&[("smallvec", "1.6.0")]).as_bytes(),
    );
    match head_config {
        Some(config) => repo.put("sub/osv-scanner.toml", config.as_bytes()),
        None if base_config.is_some() => {
            std::fs::remove_file(repo.repo.join("sub/osv-scanner.toml")).unwrap()
        }
        None => {}
    }
    let db = database(&repo, &RECORDS[..1]);
    (repo, db)
}

#[test]
fn an_advisory_the_base_s_osv_scanner_toml_ignores_is_not_brought_in() {
    let config = ignoring(&["RUSTSEC-2099-0001"]);
    let (repo, db) = smallvec_moved(Some(&config), Some(&config));

    let report = report(&repo, None, &db);
    assert_eq!(failed_conditions(&report), Vec::<String>::new());
    assert_eq!(advisories(&report), []);
}

#[test]
fn an_advisory_only_the_change_s_edit_to_osv_scanner_toml_ignores_is_brought_in() {
    let (repo, db) = smallvec_moved(
        Some(&ignoring(&["RUSTSEC-2000-0000"])),
        Some(&ignoring(&["RUSTSEC-2099-0001"])),
    );

    let report = report(&repo, None, &db);
    assert_eq!(failed_conditions(&report), Vec::<String>::new());
    assert_eq!(
        rules(&report),
        [(
            "sub/Cargo.lock".to_string(),
            "advisories RUSTSEC-2099-0001".to_string()
        )]
    );
}

#[test]
fn an_advisory_an_osv_scanner_toml_the_change_adds_ignores_is_brought_in() {
    let (repo, db) = smallvec_moved(None, Some(&ignoring(&["RUSTSEC-2099-0001"])));

    let report = report(&repo, None, &db);
    assert_eq!(failed_conditions(&report), Vec::<String>::new());
    assert_eq!(
        rules(&report),
        [(
            "sub/Cargo.lock".to_string(),
            "advisories RUSTSEC-2099-0001".to_string()
        )]
    );
}

#[test]
fn a_base_osv_scanner_toml_osv_scanner_would_not_read_ignores_nothing_and_says_why() {
    // TOML that does not parse, and a key osv-scanner does not know, each make it refuse the whole file, the ignore in
    // it too; each case its own repository, with what its note says osv-scanner said, which starts with that.
    let cases = [
        (
            "garbage[\n\n",
            "toml: line 1: expected '.' or '=', but got '[' instead",
        ),
        ("Unknown = 1\n\n", "unknown keys in config file: Unknown"),
    ];
    for (start, why) in cases {
        let config = format!("{start}{}", ignoring(&["RUSTSEC-2099-0001"]));
        let (repo, db) = smallvec_moved(Some(&config), Some(&config));

        let report = report(&repo, None, &db);
        assert_eq!(
            failed_conditions(&report),
            Vec::<String>::new(),
            "{start:?}"
        );
        let found = advisories(&report);
        assert_eq!(
            found
                .iter()
                .map(|(path, rule, _, _)| (path.as_str(), rule.as_str()))
                .collect::<Vec<_>>(),
            [
                ("sub/osv-scanner.toml", "advisories config-not-read"),
                ("sub/Cargo.lock", "advisories RUSTSEC-2099-0001")
            ],
            "{start:?}"
        );
        let said = "the base's file is not read, so no advisory it ignores is ignored: osv-scanner would not read it: ";
        assert_eq!(found[0].2, format!("{said}{why}"));
    }
}

#[test]
fn a_base_osv_scanner_toml_beside_a_lock_file_the_change_deletes_is_not_judged() {
    // Nothing the deleted file locked can be brought in, so what osv-scanner makes of the file beside it says nothing.
    let config = format!("Unknown = 1\n\n{}", ignoring(&["RUSTSEC-2099-0001"]));
    let repo = Repo::with(&[
        ADVISORIES_ON,
        (
            "sub/Cargo.lock",
            cargo_lock(&[("smallvec", "1.6.0")]).as_bytes(),
        ),
        ("sub/osv-scanner.toml", config.as_bytes()),
    ]);
    std::fs::remove_file(repo.repo.join("sub/Cargo.lock")).unwrap();
    let db = database(&repo, &RECORDS[..1]);

    let report = report(&repo, None, &db);
    assert_eq!(failed_conditions(&report), Vec::<String>::new());
    assert_eq!(advisories(&report), []);
}

#[test]
fn a_moved_lock_file_reads_the_base_s_osv_scanner_toml_beside_its_base_path() {
    let config = ignoring(&["RUSTSEC-2099-0001"]);
    let repo = Repo::with(&[
        ADVISORIES_ON,
        (
            "old/Cargo.lock",
            cargo_lock(&[("smallvec", "1.6.1")]).as_bytes(),
        ),
        ("old/osv-scanner.toml", config.as_bytes()),
    ]);
    repo.git(&["mv", "old", "new"]);
    repo.put(
        "new/Cargo.lock",
        cargo_lock(&[("smallvec", "1.6.0")]).as_bytes(),
    );
    let db = database(&repo, &RECORDS[..1]);

    let report = report(&repo, None, &db);
    assert_eq!(failed_conditions(&report), Vec::<String>::new());
    assert_eq!(advisories(&report), []);
}

#[test]
fn two_lock_files_moved_into_one_directory_with_different_base_files_read_none() {
    // Each base file ignores its own lock file's advisory, which neither side's version moves out of; in `both/`,
    // where they would meet, no file is read, the working tree's that ignores both included, so the base's scans,
    // which read them, did not see the advisories the working tree's do.
    let repo = Repo::with(&[
        ADVISORIES_ON,
        (
            "rust/Cargo.lock",
            cargo_lock(&[("smallvec", "1.6.0")]).as_bytes(),
        ),
        (
            "rust/osv-scanner.toml",
            ignoring(&["RUSTSEC-2099-0001"]).as_bytes(),
        ),
        ("py/uv.lock", uv_lock(&[("requests", "2.31.0")]).as_bytes()),
        (
            "py/osv-scanner.toml",
            ignoring(&["PYSEC-2099-1"]).as_bytes(),
        ),
    ]);
    std::fs::create_dir(repo.repo.join("both")).unwrap();
    repo.git(&["mv", "rust/Cargo.lock", "both/Cargo.lock"]);
    repo.git(&["mv", "py/uv.lock", "both/uv.lock"]);
    repo.put(
        "both/osv-scanner.toml",
        ignoring(&["RUSTSEC-2099-0001", "PYSEC-2099-1"]).as_bytes(),
    );
    let db = database(&repo, &RECORDS[..2]);

    let report = report(&repo, None, &db);
    assert_eq!(failed_conditions(&report), Vec::<String>::new());
    assert_eq!(
        rules(&report),
        [
            (
                "both/Cargo.lock".to_string(),
                "advisories RUSTSEC-2099-0001".to_string()
            ),
            ("both/uv.lock".into(), "advisories PYSEC-2099-1".into()),
        ]
    );
}
