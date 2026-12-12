//! The licenses check, as the `gate` binary runs it over real git repositories, with an osv-scanner of the tests' own
//! that reports the licenses they give it, since the real one looks them up at deps.dev, over the network.

use std::path::PathBuf;

use common::Repo;

mod common;

/// A gate.toml that turns the Python linters off and the licenses check on, taking MIT and Apache-2.0.
const LICENSES_ON: (&str, &[u8]) = (
    "gate.toml",
    b"[linters]\nruff = []\nmypy = []\nruff-format = []\n\n[licenses]\nallow = [\"MIT\", \"Apache-2.0\"]\n",
);

const CRATES_IO: &str = "registry+https://github.com/rust-lang/crates.io-index";

fn cargo_lock(packages: &[(&str, &str)]) -> String {
    let mut out = String::from("version = 4\n");
    for (name, version) in packages {
        out += &format!("\n[[package]]\nname = \"{name}\"\nversion = \"{version}\"\nsource = \"{CRATES_IO}\"\n");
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

/// A package as the stub osv-scanner reports it: (lock file's path from the tree's top, name, version, the licenses
/// it reports off the list).
type Reported<'a> = (&'a str, &'a str, &'a str, &'a [&'a str]);

/// Puts in `repo`'s outside directory an osv-scanner that writes its argv, a line each, to `osv.argv` there, and
/// prints a report of `reported`, each file's path under the directory it runs in, then exits with `exit_status`; gives
/// back the directory it is in, to put ahead of PATH.
fn osv_scanner(repo: &Repo, reported: &[Reported], exit_status: u8) -> PathBuf {
    let mut by_file: Vec<(&str, Vec<serde_json::Value>)> = vec![];
    for (path, name, version, violations) in reported {
        let package = serde_json::json!({
            "package": {"name": name, "version": version, "ecosystem": "crates.io"},
            "licenses": violations,
            "license_violations": violations,
        });
        match by_file.iter_mut().find(|(p, _)| p == path) {
            Some((_, packages)) => packages.push(package),
            None => by_file.push((path, vec![package])),
        }
    }
    let results: Vec<serde_json::Value> = by_file
        .into_iter()
        .map(|(path, packages)| {
            serde_json::json!({"source": {"path": format!("@DIR@/{path}"), "type": "lockfile"}, "packages": packages})
        })
        .collect();
    let report = repo.outside.join("osv.json");
    std::fs::write(&report, serde_json::json!({"results": results}).to_string()).unwrap();
    let argv = repo.outside.join("osv.argv");
    let script = format!(
        "printf '%s\\n' \"$@\" > '{}'\nsed \"s|@DIR@|$(pwd -P)|g\" '{}'\n\
         echo 'osv-scanner says why' >&2\nexit {exit_status}",
        argv.display(),
        report.display()
    );
    repo.stub("osv-scanner", &script)
}

/// The gate's quality.json on the change from HEAD to the working tree of `repo`, every file in it tracked, with
/// `bin` ahead of PATH.
fn report(repo: &Repo, bin: &std::path::Path) -> serde_json::Value {
    repo.git(&["add", "-A"]);
    let path = format!("{}:{}", bin.display(), repo.stub_linters());
    let done = repo
        .gate_command("HEAD")
        .arg("--out")
        .arg(repo.outside.join("quality.md"))
        .env("PATH", path)
        .output()
        .unwrap();
    assert!(matches!(done.status.code(), Some(0 | 1)), "{}", String::from_utf8_lossy(&done.stderr));
    serde_json::from_slice(&std::fs::read(repo.outside.join("quality.json")).unwrap()).unwrap()
}

/// The (path, rule, message, fails) of each finding of the licenses check in `report`.
fn licenses(report: &serde_json::Value) -> Vec<(String, String, String, bool)> {
    let findings = report["findings"].as_array().unwrap().iter();
    findings
        .filter(|f| f["check"] == "licenses")
        .map(|f| {
            let text = |key: &str| f[key].as_str().unwrap().to_string();
            (text("path"), text("rule"), text("message"), f["fails"].as_bool().unwrap())
        })
        .collect()
}

/// The failed conditions of `report`, but that of the lock-files check on a `uv.lock` without its `pyproject.toml`,
/// which `uv lock --check` cannot pass (tests/lock_files.rs judges that check).
fn failed_conditions(report: &serde_json::Value) -> Vec<String> {
    let conditions = report["failed_conditions"].as_array().unwrap().iter();
    conditions
        .map(|c| c.as_str().unwrap().to_string())
        .filter(|c| !c.contains("`uv lock --check`"))
        .collect()
}

/// Whether `report` times a step of the licenses check.
fn timed(report: &serde_json::Value) -> bool {
    let steps = report["timings"]["steps"].as_array().unwrap();
    steps.iter().any(|s| s["kind"] == "check" && s["name"] == "licenses")
}

#[test]
fn licenses_are_off_unless_gate_toml_turns_them_on() {
    let repo = Repo::with(&[common::NO_PYTHON_LINTERS, ("Cargo.lock", cargo_lock(&[]).as_bytes())]);
    repo.put("Cargo.lock", cargo_lock(&[("gpl", "1.0.0")]).as_bytes());
    // Run, it would report gpl and leave its argv.
    let bin = osv_scanner(&repo, &[("Cargo.lock", "gpl", "1.0.0", &["GPL-3.0"])], 1);

    let report = report(&repo, &bin);
    assert_eq!(failed_conditions(&report), Vec::<String>::new());
    assert_eq!(licenses(&report), []);
    assert!(!timed(&report));
    assert!(!repo.outside.join("osv.argv").exists());
}

#[test]
fn a_package_the_change_adds_or_moves_under_a_license_off_the_list_is_a_finding_to_weigh() {
    let repo = Repo::with(&[
        LICENSES_ON,
        ("Cargo.lock", cargo_lock(&[("kept", "1.0.0"), ("moved", "1.0.0")]).as_bytes()),
        ("py/uv.lock", uv_lock(&[]).as_bytes()),
        ("other/Cargo.lock", cargo_lock(&[("elsewhere", "1.0.0")]).as_bytes()),
    ]);
    repo.put(
        "Cargo.lock",
        cargo_lock(&[
            ("kept", "1.0.0"),
            ("moved", "2.0.0"),
            ("added", "1.0.0"),
            ("mit", "1.0.0"),
            ("nobody-knows", "0.1.0"),
        ])
        .as_bytes(),
    );
    repo.put("py/uv.lock", uv_lock(&[("pyqt5", "5.15.11")]).as_bytes());
    let bin = osv_scanner(
        &repo,
        &[
            // osv-scanner reports every package off the list; the change left `kept` at its version.
            ("Cargo.lock", "kept", "1.0.0", &["GPL-3.0"]),
            ("Cargo.lock", "moved", "2.0.0", &["GPL-2.0-only", "LGPL-2.1"]),
            ("Cargo.lock", "added", "1.0.0", &["GPL-3.0"]),
            ("Cargo.lock", "mit", "1.0.0", &[]),
            ("Cargo.lock", "nobody-knows", "0.1.0", &["UNKNOWN"]),
            ("py/uv.lock", "pyqt5", "5.15.11", &["GPL-3.0"]),
        ],
        1,
    );

    let report = report(&repo, &bin);
    assert_eq!(failed_conditions(&report), Vec::<String>::new());
    let finding = |path: &str, message: &str| {
        (path.to_string(), "licenses".to_string(), message.to_string(), false)
    };
    assert_eq!(
        licenses(&report),
        [
            finding("Cargo.lock", "`added` 1.0.0 is under `GPL-3.0`, which `licenses.allow` does not take"),
            finding(
                "Cargo.lock",
                "`moved` 2.0.0 is under `GPL-2.0-only` and `LGPL-2.1`, which `licenses.allow` does not take"
            ),
            finding(
                "Cargo.lock",
                "`nobody-knows` 0.1.0 is under a license deps.dev does not know, which `licenses.allow` does not take"
            ),
            finding("py/uv.lock", "`pyqt5` 5.15.11 is under `GPL-3.0`, which `licenses.allow` does not take"),
        ]
    );
    assert!(timed(&report));
    let argv = std::fs::read_to_string(repo.outside.join("osv.argv")).unwrap();
    let argv: Vec<&str> = argv.lines().collect();
    assert!(argv.contains(&"--licenses=MIT,Apache-2.0"), "{argv:?}");
    let lockfiles: Vec<&str> = argv.windows(2).filter(|w| w[0] == "--lockfile").map(|w| w[1]).collect();
    assert_eq!(lockfiles, ["Cargo.lock:Cargo.lock", "uv.lock:py/uv.lock"]);
}

#[test]
fn a_module_the_change_adds_to_go_mod_is_judged_by_the_module_that_replaces_it() {
    let go_mod = |require: &str| format!("module example.com/svc\n\ngo 1.22\n{require}");
    let repo = Repo::with(&[LICENSES_ON, ("svc/go.mod", go_mod("").as_bytes())]);
    let added = "\nrequire example.com/lib v1.0.0\n\nreplace example.com/lib => example.com/gpl-fork v1.3.0\n";
    repo.put("svc/go.mod", go_mod(added).as_bytes());
    // osv-scanner reports the module that replaces it, at its own version.
    let bin = osv_scanner(&repo, &[("svc/go.mod", "example.com/gpl-fork", "1.3.0", &["GPL-3.0"])], 1);

    let report = report(&repo, &bin);
    let message = "`example.com/lib` v1.0.0 (=> example.com/gpl-fork v1.3.0) is under `GPL-3.0`, which \
                   `licenses.allow` does not take";
    assert_eq!(licenses(&report), [("svc/go.mod".to_string(), "licenses".to_string(), message.to_string(), false)]);
}

#[test]
fn a_replace_the_change_adds_alone_is_judged_by_the_module_that_replaces() {
    let go_mod =
        |replace: &str| format!("module example.com/svc\n\ngo 1.22\n\nrequire example.com/lib v1.0.0\n{replace}");
    let repo = Repo::with(&[LICENSES_ON, ("svc/go.mod", go_mod("").as_bytes())]);
    repo.put("svc/go.mod", go_mod("\nreplace example.com/lib => example.com/gpl-fork v1.3.0\n").as_bytes());
    let bin = osv_scanner(&repo, &[("svc/go.mod", "example.com/gpl-fork", "1.3.0", &["GPL-3.0"])], 1);

    let report = report(&repo, &bin);
    let message = "`example.com/lib` v1.0.0 (=> example.com/gpl-fork v1.3.0) is under `GPL-3.0`, which \
                   `licenses.allow` does not take";
    assert_eq!(licenses(&report), [("svc/go.mod".to_string(), "licenses".to_string(), message.to_string(), false)]);
}

#[test]
fn osv_scanner_is_not_run_for_a_change_that_adds_no_version() {
    let repo = Repo::with(&[LICENSES_ON, ("Cargo.lock", cargo_lock(&[("gone", "1.0.0")]).as_bytes())]);
    repo.put("Cargo.lock", cargo_lock(&[]).as_bytes());
    let bin = osv_scanner(&repo, &[], 3);

    let report = report(&repo, &bin);
    assert_eq!(failed_conditions(&report), Vec::<String>::new());
    assert_eq!(licenses(&report), []);
    assert!(!repo.outside.join("osv.argv").exists());
}

#[test]
fn osv_scanner_failing_is_a_failed_condition() {
    let repo = Repo::with(&[LICENSES_ON, ("Cargo.lock", cargo_lock(&[]).as_bytes())]);
    repo.put("Cargo.lock", cargo_lock(&[("added", "1.0.0")]).as_bytes());
    // As it fails without the network.
    let bin = osv_scanner(&repo, &[], 127);

    let report = report(&repo, &bin);
    assert_eq!(
        failed_conditions(&report),
        ["`osv-scanner` failed with exit status 127: osv-scanner says why"]
    );
    assert_eq!(licenses(&report), []);
}
