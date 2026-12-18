//! The findings a change causes off its own lines, through the `gate` binary with the real ruff and mypy on PATH: each
//! fails the gate when the same linter, run over the base, did not have it (src/linters_at_base.rs).

use serde_json::Value;

use common::Repo;

mod common;

/// gate.toml turning off every linter but ruff and mypy that a repository of Python files would start.
const RUFF_AND_MYPY: (&str, &[u8]) = ("gate.toml", b"[linters]\nruff-format = []\ngitleaks = []\n");

/// The repository whose base holds `files`, beside a gate.toml that runs ruff and mypy alone.
fn repo(files: &[(&str, &str)]) -> Repo {
    let mut all = vec![RUFF_AND_MYPY];
    all.extend(files.iter().map(|(path, text)| (*path, text.as_bytes())));
    Repo::with(&all)
}

/// The exit status of `gate --base HEAD` in `repo`, and the quality.json it wrote.
fn gate(repo: &Repo) -> (i32, Value) {
    let json = repo.outside.join("quality.json");
    let mut command = repo.gate_command("HEAD");
    command.arg("--json").arg(&json).args(["--mutation-budget", "1", "--base-run-budget", "1"]);
    let done = command.output().unwrap();
    let code = done.status.code().unwrap();
    assert!(matches!(code, 0 | 1), "{}", String::from_utf8_lossy(&done.stderr));
    (code, serde_json::from_slice(&std::fs::read(&json).unwrap()).unwrap())
}

/// quality.json's findings whose rule starts with `rule`: each one's path, line, message and whether it fails.
fn findings<'a>(quality: &'a Value, rule: &str) -> Vec<(&'a str, Option<u64>, &'a str, bool)> {
    let all = quality["findings"].as_array().unwrap();
    all.iter()
        .filter(|f| f["rule"].as_str().unwrap().starts_with(rule))
        .map(|f| {
            let path = f["path"].as_str().unwrap_or("");
            (path, f["line"].as_u64(), f["message"].as_str().unwrap(), f["fails"].as_bool().unwrap())
        })
        .collect()
}

/// quality.json's timings step of the base runs, if it has one.
fn base_step(quality: &Value) -> Option<&Value> {
    quality["timings"]["steps"].as_array().unwrap().iter().find(|s| s["name"] == "linters-at-base")
}

#[test]
fn a_changed_signature_fails_on_the_untouched_caller_in_another_file() {
    let repo = repo(&[
        ("lib.py", "def area(w: int) -> int:\n    return w * w\n"),
        ("main.py", "from lib import area\n\nprint(area(2))\n"),
    ]);
    repo.put("lib.py", b"def area(w: int, h: int) -> int:\n    return w * h\n");
    let (code, quality) = gate(&repo);
    assert_eq!(code, 1, "{quality:#}");
    let message = "Missing positional argument \"h\" in call to \"area\"";
    assert_eq!(findings(&quality, "mypy"), [("main.py", Some(3), message, true)], "{quality:#}");
    let condition =
        "1 findings off the lines the change added, which the base did not have as many of; each is listed below.";
    assert!(quality["failed_conditions"].as_array().unwrap().contains(&condition.into()), "{quality:#}");
}

#[test]
fn removing_an_import_s_last_use_fails_on_the_kept_import_line() {
    let repo = repo(&[("f.py", "import os\n\nprint(os.sep)\n")]);
    repo.put("f.py", b"import os\n\nprint(\"/\")\n");
    let (code, quality) = gate(&repo);
    assert_eq!(code, 1, "{quality:#}");
    assert_eq!(findings(&quality, "ruff F401"), [("f.py", Some(1), "`os` imported but unused", true)]);
    // The base runs are a check step of their own, which raised the one finding.
    let step = base_step(&quality).expect("a step of the base runs");
    assert_eq!((&step["kind"], &step["findings"]), (&"check".into(), &1.into()), "{step}");
    assert!(step["seconds"].as_f64().is_some(), "{step}");
}

#[test]
fn a_finding_the_base_had_on_another_line_is_only_counted() {
    let repo = repo(&[("f.py", "import os\nx = 1\n")]);
    repo.put("f.py", b"y = 2\nimport os\nx = 1\n");
    let (code, quality) = gate(&repo);
    assert_eq!(code, 0, "{quality:#}");
    assert_eq!(findings(&quality, "ruff F401"), [], "{quality:#}");
    assert!(base_step(&quality).is_some(), "{quality:#}");
}

#[test]
fn a_finding_the_base_had_in_a_file_the_change_renames_is_only_counted() {
    let repo = repo(&[("old.py", "import os\nx = 1\ny = 2\nz = 3\n")]);
    repo.git(&["mv", "old.py", "new.py"]);
    repo.put("new.py", b"import os\nx = 1\ny = 2\nz = 3\nw = 4\n");
    let (code, quality) = gate(&repo);
    assert_eq!(code, 0, "{quality:#}");
    assert_eq!(findings(&quality, "ruff F401"), [], "{quality:#}");
}

#[test]
fn every_finding_of_a_fingerprint_the_change_has_more_of_fails_saying_how_many_the_base_had() {
    let repo = repo(&[("f.py", "def f():\n    n = 1\n")]);
    repo.put("f.py", b"def f():\n    n = 1\ndef g():\n    n = 2\n");
    let (code, quality) = gate(&repo);
    assert_eq!(code, 1, "{quality:#}");
    let message = "Local variable `n` is assigned to but never used";
    let had = format!("{message} (the base had 1 findings like this one)");
    assert_eq!(
        findings(&quality, "ruff F841"),
        [("f.py", Some(2), had.as_str(), true), ("f.py", Some(4), message, true)],
        "{quality:#}"
    );
}

#[test]
fn a_base_the_linter_fails_on_is_a_warning_and_its_findings_are_counted() {
    // mypy refuses two modules of one name, which the change's rename leaves one of.
    let repo = repo(&[("a/x.py", "X = 1\n"), ("b/x.py", "X = 1\n"), ("c.py", "n: int = \"s\"\n")]);
    repo.git(&["mv", "b/x.py", "b/z.py"]);
    let (code, quality) = gate(&repo);
    assert_eq!(code, 0, "{quality:#}");
    assert_eq!(findings(&quality, "mypy").len(), 0, "{quality:#}");
    let warnings = findings(&quality, "linters-at-base not-run");
    assert_eq!(warnings.len(), 1, "{quality:#}");
    let (_, _, message, fails) = warnings[0];
    assert!(!fails, "{message}");
    assert!(message.starts_with("the run of `mypy` over the base could not be made, so its findings off"), "{message}");
}

#[test]
fn a_change_with_no_finding_off_its_lines_starts_no_base_run() {
    let repo = repo(&[("f.py", "x = 1\n")]);
    repo.put("f.py", b"x = 1\ny = 2\n");
    let (code, quality) = gate(&repo);
    assert_eq!(code, 0, "{quality:#}");
    assert!(base_step(&quality).is_none(), "{quality:#}");
}
