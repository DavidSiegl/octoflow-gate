//! The `gate` binary run on a git repository of its own: the whole report it writes held to the golden files under
//! tests/golden/, and its exit statuses. The linters are stubs ([`Repo::stub_linters`]).

use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use common::Repo;
use gate::GATE_VERSION;

mod common;

/// A repository whose base holds rules for ruff, and f.py of three lines.
fn repo() -> Repo {
    Repo::with(&[("pyproject.toml", b"[tool.ruff]\n"), ("f.py", b"line1 = 1\nline2 = 2\nline3 = 3\n")])
}

/// Writes a pytest JUnit report, results.xml in the tree, of test_ok passing and `failing`, each a test and its
/// failure's message.
fn junit(repo: &Repo, failing: &[(&str, &str)]) {
    let case = |(name, message): &(&str, &str)| {
        let failure = format!("<failure message=\"{message}\">trace</failure>");
        format!("<testcase classname=\"tests.T\" name=\"{name}\">{failure}</testcase>")
    };
    let cases: String = failing.iter().map(case).collect();
    let report = format!(
        "<?xml version=\"1.0\"?><testsuites><testsuite name=\"pytest\">\
         <testcase classname=\"tests.T\" name=\"test_ok\"/>{cases}</testsuite></testsuites>"
    );
    repo.put("results.xml", report.as_bytes());
}

/// Writes a Cobertura report, coverage.xml in the tree, of f.py, with each of `hits` a line and how often it ran.
/// Gives back its path.
fn coverage(repo: &Repo, hits: &[(u32, u32)]) -> PathBuf {
    let lines: String = hits.iter().map(|(n, hits)| format!("<line number=\"{n}\" hits=\"{hits}\"/>")).collect();
    let report = format!(
        "<?xml version=\"1.0\" ?><coverage><sources><source>{}</source></sources><packages><package name=\".\">\
         <classes><class name=\"f.py\" filename=\"f.py\"><lines>{lines}</lines></class>\
         </classes></package></packages></coverage>",
        repo.repo.display()
    );
    repo.put("coverage.xml", report.as_bytes());
    repo.repo.join("coverage.xml")
}

/// Runs `gate --base base --tests results.xml --coverage coverage --out <outside>/quality.md --sarif
/// <outside>/quality.sarif` in `repo` with the linters' stubs, and a stub of uv that finds every lock file in step;
/// gives back the finished process and the quality file, quality.json and SARIF file it wrote.
fn golden_run(repo: &Repo, base: &str, coverage: &Path) -> (Output, [String; 3]) {
    // The failing change edits a uv.lock that is no lock file, to show the edit noted; what the real uv would say of
    // it depends on its version, which a golden report must not.
    repo.stub("uv", "exit 0");
    let out = repo.outside.join("quality.md");
    let mut gate = repo.gate_command(base);
    gate.args(["--python".as_ref(), common::python().as_os_str()]);
    gate.args(["--tests".as_ref(), "results.xml".as_ref(), "--coverage".as_ref(), coverage.as_os_str()]);
    let sarif = repo.outside.join("quality.sarif");
    gate.arg("--out").arg(&out).arg("--sarif").arg(&sarif);
    let done = gate.env("PATH", repo.stub_linters()).output().unwrap();
    let written = [out, repo.outside.join("quality.json"), sarif].map(|p| std::fs::read_to_string(p).unwrap());
    (done, written)
}

/// `json`, quality.json as the gate wrote it, with its timings, the last of its fields, as a report that was not timed
/// writes them, 0 seconds and no steps, since a run's differ each time; and the timings it had. What the timings hold
/// after the steps, the checks the gate skipped, is kept.
fn untimed(json: &str) -> (String, serde_json::Value) {
    let (kept, timings) = json.rsplit_once("  \"timings\": ").unwrap_or_else(|| panic!("{json}"));
    // The steps' own closing bracket: those of lists inside a step or after the steps are indented further.
    let after_steps = timings.split_once("\n    ]").unwrap_or_else(|| panic!("{json}")).1;
    let shown = format!("{kept}  \"timings\": {{\n    \"seconds\": 0.0,\n    \"steps\": []{after_steps}");
    let timings = timings.strip_suffix("\n}\n").unwrap_or_else(|| panic!("{json}"));
    (shown, serde_json::from_str(timings).unwrap())
}

/// Passes when `written`, the quality file, quality.json and the SARIF file, are tests/golden/<name>.txt, .json and
/// .sarif, with each sha of `shas` written as its name there, the gate's version as `<version>` and quality.json's
/// timings as [`untimed`] gives them.
fn assert_golden(name: &str, written: [String; 3], shas: &[(String, &str)]) {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/golden");
    let [file, json, sarif] = written;
    let sarif = common::unversioned_sarif(&sarif);
    for (text, ext) in [file, untimed(&json).0, sarif].into_iter().zip(["txt", "json", "sarif"]) {
        let version = format!("\"gate_version\": \"{GATE_VERSION}\"");
        let mut text = text.replace(&version, "\"gate_version\": \"<version>\"");
        for (sha, shown) in shas {
            text = text.replace(sha.as_str(), shown);
        }
        assert_eq!(text, std::fs::read_to_string(dir.join(format!("{name}.{ext}"))).unwrap(), "{name}.{ext}");
    }
}

#[test]
fn the_file_of_a_passing_change_is_golden() {
    let repo = repo();
    let name = OsStr::from_bytes(b"m\xff.py");
    repo.put(name, b"m = 1\n");
    repo.git(&[OsStr::new("add"), name]);
    repo.put("f.py", b"line1 = 1\nline2 = 2\nline3 = 3\nnew4 = 4\n");
    junit(&repo, &[]);
    let (done, written) = golden_run(&repo, "HEAD", &coverage(&repo, &[(4, 1)]));
    assert_eq!(done.status.code(), Some(0), "{}", String::from_utf8_lossy(&done.stderr));
    assert_eq!(done.stdout, b"");
    let [out, json, sarif] = ["quality.md", "quality.json", "quality.sarif"].map(|name| repo.outside.join(name));
    let said = format!("GATE: OK, in {}, {} and {}\n", out.display(), json.display(), sarif.display());
    assert_eq!(String::from_utf8_lossy(&done.stderr), said);
    let head = repo.git(&["rev-parse", "HEAD"]).trim().to_string();
    assert_golden("gate_ok", written, &[(head, "<head>")]);
}

#[test]
fn the_file_of_a_failing_change_is_golden() {
    let repo = repo();
    let tests = "def test_one():\n    assert 1\n\n\ndef test_two():\n    assert 2\n";
    let settings = "[complexity]\nexempt = [\"tests/**\"]\n\n[[test]]\nname = \"unit\"\ncommand = [\"pytest\"]\n";
    let files =
        [("tests/test_f.py", tests.as_bytes()), ("uv.lock", b"version = 1\n"), ("gate.toml", settings.as_bytes())];
    repo.commit(&files, "tests");
    let base = repo.git(&["rev-parse", "HEAD"]).trim().to_string();
    repo.commit(&[("README.md", b"Read me.\n")], "head");
    let head = repo.git(&["rev-parse", "HEAD"]).trim().to_string();
    repo.put("tests/test_f.py", b"import pytest\n\n\n@pytest.mark.skip\ndef test_one():\n    assert 1\n");
    repo.put("uv.lock", b"version = 2\n");
    // Loosened: an exempt glob widened and the one `[[test]]` dropped, which `--tests` would replace anyway.
    repo.put("gate.toml", b"[complexity]\nexempt = [\"tests/**\", \"gen/**\"]\n");
    let new: String = (4..23).map(|k| format!("new{k} = {k}\n")).collect();
    repo.put("f.py", format!("line1 = 1\nline2 = 2\nline3 = 3\n{new}import os  # noqa: F401\n").as_bytes());
    junit(&repo, &[("test_limit", "AssertionError: 3 != 2")]);
    let hits: Vec<(u32, u32)> = (1..24).map(|n| (n, u32::from(n < 14))).collect();
    let found = "f.py:2:1: F401 `os` imported but unused\n\
                 f.py:4:7: B023 Function definition does not bind loop variable `x`\nFound 2 errors.\n";
    repo.says("ruff", found.as_bytes());
    let (done, written) = golden_run(&repo, &base, &coverage(&repo, &hits));
    assert_eq!(done.status.code(), Some(1), "{}", String::from_utf8_lossy(&done.stderr));
    assert_golden("gate_error", written, &[(base, "<base>"), (head, "<head>")]);
}

/// quality.json times each step the gate ran: here gate.toml's one `[[test]]` command, ruff, mypy and ruff's formatter
/// for f.py, gitleaks over the change, and every check but advisories, which gate.toml leaves off, never-ran too as the
/// command writes a JUnit report, the budgeted ones with the budget given, which f.py, untested, leaves unused.
#[test]
fn quality_json_times_each_step_the_gate_ran() {
    let repo = repo();
    repo.put("f.py", b"line1 = 1\nline2 = 2\nline3 = 3\nnew4 = 4\n");
    repo.put(
        "gate.toml",
        b"[[test]]\nname = \"unit\"\njunit = [\"results.xml\"]\n\
                            command = [\"sh\", \"-c\", \
                                       \"echo '<testsuite><testcase name=\\\"t\\\"/></testsuite>' > results.xml\"]\n",
    );
    let budgets = ["--mutation-budget", "60", "--base-run-budget", "60", "--test-reach-budget", "60"];
    let out = repo.outside.join("quality.md");
    let mut gate = repo.gate_command("HEAD");
    gate.args(budgets).arg("--out").arg(&out);
    let done = gate.env("PATH", repo.stub_linters()).output().unwrap();
    assert_eq!(done.status.code(), Some(0), "{}", String::from_utf8_lossy(&done.stderr));
    let (_, timings) = untimed(&std::fs::read_to_string(repo.outside.join("quality.json")).unwrap());
    let steps = timings["steps"].as_array().unwrap();
    let ran: Vec<String> = steps.iter().map(|s| format!("{} {}", s["kind"], s["name"]).replace('"', "")).collect();
    let checks = [
        "test-integrity",
        "test-sleeps",
        "cognitive-complexity",
        "dependency-cycles",
        "duplicated-blocks",
        "doc-references",
        "doc-names",
        "never-ran",
        "slow-tests",
        "flaky-tests",
        "surviving-mutants",
        "passes-at-base",
        "misses-change",
        "vague-names",
        "untested-edit",
        "generated-edit",
        "declared-dependencies",
    ];
    let tools = ["test unit", "linter ruff", "linter mypy", "linter gitleaks", "linter ruff-format"].map(String::from);
    let expected: Vec<String> = tools.into_iter().chain(checks.map(|c| format!("check {c}"))).collect();
    assert_eq!(ran, expected);
    assert_eq!(steps[0].get("findings"), None, "{}", steps[0]);
    for step in steps {
        assert!(step["seconds"].as_f64().unwrap() <= timings["seconds"].as_f64().unwrap(), "{step}");
    }
    // Each linter and check finds nothing but untested-edit, which finds f.py's added line, touched by no test.
    for step in &steps[1..] {
        assert_eq!(step["findings"], u64::from(step["name"] == "untested-edit"), "{step}");
    }
    let spent: Vec<&serde_json::Value> = steps.iter().filter_map(|s| s.get("budget")).collect();
    let none_run = serde_json::json!({"seconds": 60, "reached": false, "languages": {}});
    assert_eq!(spent, [&none_run, &none_run, &none_run]);
}

/// The checks that fail nothing and may take minutes, which a gate that has failed already skips.
const SKIPPED_ONCE_FAILED: [&str; 4] = ["flaky-tests", "surviving-mutants", "passes-at-base", "misses-change"];

/// Runs the gate in `repo` with `args`, the linters' stubs and a Python that logs its runs; gives back its exit status,
/// the quality file, quality.json's timings, and whether it ran that Python, as flaky-tests does for a changed test.
fn logged_run(repo: &Repo, args: &[&str]) -> (Option<i32>, String, serde_json::Value, bool) {
    let (python, log) = common::logging_python(repo);
    let out = repo.outside.join("quality.md");
    let mut gate = repo.gate_command("HEAD");
    gate.arg("--python").arg(python).args(args).arg("--out").arg(&out).env("PATH", repo.stub_linters());
    let done = gate.output().unwrap();
    let file = std::fs::read_to_string(out).unwrap_or_else(|e| panic!("{e}: {done:?}"));
    let (_, timings) = untimed(&std::fs::read_to_string(repo.outside.join("quality.json")).unwrap());
    (done.status.code(), file, timings, log.exists())
}

/// A repository whose change adds a line of code and test_new, and whose results.xml lists that test, failed with
/// `failure` when it is given.
fn repo_with_a_changed_test(failure: Option<&str>) -> Repo {
    let repo = repo();
    repo.put("f.py", b"line1 = 1\nline2 = 2\nline3 = 3\nnew4 = 4\n");
    repo.put("tests/test_f.py", b"import f\n\n\ndef test_new():\n    assert f.new4 == 4\n");
    let failure = failure.map(|message| format!("<failure message=\"{message}\"/>")).unwrap_or_default();
    let case = format!("<testcase classname=\"tests.test_f\" name=\"test_new\">{failure}</testcase>");
    let report = format!("<testsuites><testsuite name=\"pytest\">{case}</testsuite></testsuites>");
    repo.put("results.xml", report.as_bytes());
    repo
}

/// Passes when the gate, run in `repo` with `args`, fails on a first condition that opens with `condition`, runs none
/// of [`SKIPPED_ONCE_FAILED`], and says in both files that it skipped them and why.
fn assert_skips(repo: &Repo, args: &[&str], condition: &str) {
    let (status, file, timings, ran_python) = logged_run(repo, args);
    assert_eq!(status, Some(1), "{file}");
    let first = file.lines().find(|line| line.starts_with("- ")).unwrap();
    assert!(first.starts_with(&format!("- {condition}")), "{file}");
    assert!(!ran_python, "a check ran the project's Python: {file}");
    let steps = timings["steps"].as_array().unwrap();
    assert!(!steps.iter().any(|s| SKIPPED_ONCE_FAILED.iter().any(|c| s["name"] == *c)), "{timings}");
    assert_eq!(timings["skipped"]["checks"], serde_json::json!(SKIPPED_ONCE_FAILED), "{timings}");
    let reason = timings["skipped"]["reason"].as_str().unwrap();
    assert!(reason.contains("already failed"), "{reason}");
    let said = "The gate skipped `flaky-tests`, `surviving-mutants`, `passes-at-base` and `misses-change`: ";
    assert!(file.contains(&format!("\n{said}{reason}\n")), "{file}");
    assert!(!SKIPPED_ONCE_FAILED.iter().any(|check| file.contains(&format!("warning {check}"))), "{file}");
}

#[test]
fn a_linter_s_finding_skips_the_checks_that_fail_nothing_and_take_minutes() {
    let repo = repo_with_a_changed_test(None);
    repo.says("ruff", b"f.py:4:1: B023 Function definition does not bind loop variable `x`\nFound 1 error.\n");
    assert_skips(&repo, &["--tests", "results.xml"], "1 findings on lines the change added");
}

#[test]
fn a_failing_test_skips_the_checks_that_fail_nothing_and_take_minutes() {
    let repo = repo_with_a_changed_test(Some("3 != 2"));
    assert_skips(&repo, &["--tests", "results.xml"], "1 tests fail");
}

#[test]
fn tests_that_could_not_be_judged_skip_the_checks_that_fail_nothing_and_take_minutes() {
    let repo = repo_with_a_changed_test(None);
    repo.put("gate.toml", b"[[test]]\nname = \"unit\"\njunit = [\"no.xml\"]\ncommand = [\"true\"]\n");
    assert_skips(&repo, &[], "The test command `unit` wrote no `no.xml`");
}

#[test]
fn a_failing_check_s_finding_skips_the_checks_that_fail_nothing_and_take_minutes() {
    let repo = repo_with_a_changed_test(None);
    let turned_off = b"import f\nimport pytest\n\n\n@pytest.mark.skip\ndef test_new():\n    assert f.new4 == 4\n";
    repo.put("tests/test_f.py", turned_off);
    assert_skips(&repo, &["--tests", "results.xml"], "1 findings of the `test-integrity` check");
}

/// Such a rule fails the gate by a condition of its own, without a finding.
#[test]
fn a_layers_rule_that_can_forbid_nothing_skips_the_checks_that_fail_nothing_and_take_minutes() {
    let repo = repo_with_a_changed_test(None);
    repo.put("gate.toml", b"[layers]\n\"f.py\" = [\"gone/**\"]\n");
    let condition = "The `[layers]` rule `\"f.py\" = [\"gone/**\"]` names `gone/**`, which matches no Python";
    assert_skips(&repo, &["--tests", "results.xml"], condition);
}

#[test]
fn new_code_covered_too_little_skips_the_checks_that_fail_nothing_and_take_minutes() {
    let repo = repo_with_a_changed_test(None);
    let lines: String = (1..=24).map(|k| format!("line{k} = {k}\n")).collect();
    repo.put("f.py", format!("{lines}new4 = 4\n").as_bytes());
    coverage(&repo, &(1..=25).map(|n| (n, 0)).collect::<Vec<_>>());
    assert_skips(&repo, &["--tests", "results.xml", "--coverage", "coverage.xml"], "Coverage of new code is 0.0%");
}

#[test]
fn a_gate_heading_for_ok_runs_every_check_and_says_nothing_of_skipping() {
    let repo = repo_with_a_changed_test(None);
    let (status, file, timings, ran_python) = logged_run(&repo, &["--tests", "results.xml"]);
    assert_eq!(status, Some(0), "{file}");
    assert!(ran_python, "flaky-tests did not run the project's Python");
    let steps = timings["steps"].as_array().unwrap();
    for check in SKIPPED_ONCE_FAILED {
        assert!(steps.iter().any(|s| s["name"] == check), "{check}: {timings}");
    }
    assert_eq!(timings.get("skipped"), None);
    assert!(!file.contains("skipped"), "{file}");
}

#[test]
fn a_finding_on_an_added_line_fails_the_gate_and_the_report_goes_to_standard_output() {
    let repo = repo();
    // A shell script shellcheck reads, run as a stub that finds something on the line the change adds and the one
    // before it, which only the first counts against.
    let bin = repo.stub(
        "shellcheck",
        "echo 'run.sh:1:1: warning: Old. [SC1000]'\n\
                                       echo 'run.sh:2:1: warning: New. [SC2000]'\nexit 1",
    );
    repo.put("run.sh", b"#!/bin/sh\n");
    repo.git(&["add", "run.sh"]);
    repo.git(&["commit", "--quiet", "-m", "script"]);
    repo.put("run.sh", b"#!/bin/sh\necho new\n");
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
    let done = repo.gate_command("HEAD").env("PATH", path).output().unwrap();
    assert_eq!(done.status.code(), Some(1), "{}", String::from_utf8_lossy(&done.stderr));
    let out = String::from_utf8(done.stdout).unwrap();
    assert!(out.starts_with("GATE: ERROR\n"), "{out}");
    assert!(out.contains("- 1 findings on lines the change added; each is listed below.\n"), "{out}");
    assert!(out.contains("1. `run.sh:2` warning shellcheck SC2000: New.\n"), "{out}");
    assert!(!out.contains("SC1000"), "{out}");
    assert!(
        out.contains(
            "\n1 other open issues in the project are not on lines this change added, so they are not \
                          listed.\n"
        ),
        "{out}"
    );
    assert_eq!(done.stderr, b"");
}

#[test]
fn an_untracked_file_is_judged_as_an_added_one_an_ignored_one_is_not_and_the_index_stays_as_it_was() {
    let repo = repo();
    let bin = repo.stub(
        "shellcheck",
        "echo 'new.sh:2:1: warning: New. [SC2000]'\n\
                                       echo 'ignored.sh:2:1: warning: Ignored. [SC2001]'\nexit 1",
    );
    repo.commit(&[(".gitignore", b"ignored.sh\n")], "ignore");
    repo.put("new.sh", b"#!/bin/sh\necho new\n");
    repo.put("ignored.sh", b"#!/bin/sh\necho ignored\n");
    let porcelain_before = repo.git(&["status", "--porcelain", "--untracked-files=all"]);
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
    let done = repo.gate_command("HEAD").env("PATH", path).output().unwrap();
    assert_eq!(done.status.code(), Some(1), "{}", String::from_utf8_lossy(&done.stderr));
    let out = String::from_utf8(done.stdout).unwrap();
    assert!(out.contains("1. `new.sh:2` warning shellcheck SC2000: New.\n"), "{out}");
    assert!(!out.contains("SC2001"), "{out}");
    assert_eq!(repo.git(&["status", "--porcelain", "--untracked-files=all"]), porcelain_before);
}

#[test]
fn a_file_the_test_commands_write_is_not_judged() {
    let repo = repo();
    let args = repo.outside.join("shellcheck-args");
    let bin = repo.stub("shellcheck", &format!("printf '%s\\n' \"$@\" > '{}'", args.display()));
    repo.put("before.sh", b"#!/bin/sh\n");
    repo.put(
        "gate.toml",
        b"[[test]]\nname = \"writes\"\n\
                           command = [\"sh\", \"-c\", \"echo '#!/bin/sh' > written.sh\"]\n",
    );
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
    let done = repo.gate_command("HEAD").env("PATH", path).output().unwrap();
    assert!(repo.repo.join("written.sh").exists(), "{}", String::from_utf8_lossy(&done.stdout));
    let given = std::fs::read_to_string(&args).unwrap();
    assert!(given.lines().any(|a| a == "before.sh"), "{given}");
    assert!(!given.lines().any(|a| a == "written.sh"), "{given}");
}

/// The reason a run that could not judge the change gave on standard error, after `error: ` on its first line.
fn reason_said(done: &Output) -> String {
    let err = String::from_utf8_lossy(&done.stderr);
    let first = err.lines().next().unwrap_or_default();
    first.strip_prefix("error: ").unwrap_or_else(|| panic!("no `error: ` line first: {err}")).to_string()
}

/// Passes when `json`, a quality.json, is the unjudged report of `reason`: schema_version 2, gate UNJUDGED, this
/// gate's version and the reason, and nothing else.
fn assert_unjudged_json(json: &str, reason: &str) {
    let found: serde_json::Value = serde_json::from_str(json).unwrap_or_else(|e| panic!("{e}: {json}"));
    let expected = serde_json::json!({
        "schema_version": 2, "gate": "UNJUDGED", "gate_version": GATE_VERSION, "reason": reason,
    });
    assert_eq!(found, expected);
}

#[test]
fn a_change_it_cannot_judge_gets_an_unjudged_report_and_exits_2() {
    let repo = repo();
    let (out, json) = (repo.outside.join("quality.md"), repo.outside.join("quality.json"));
    // A pyproject.toml that is there, beside the settings, but is no file to read rules from.
    std::os::unix::fs::symlink("nowhere.toml", repo.outside.join("pyproject.toml")).unwrap();
    std::fs::write(repo.outside.join("gate.toml"), "").unwrap();
    let unruled = repo.outside.join("gate.toml");
    // A directory in no git checkout: git looks no higher than `outside` for one.
    let untracked = repo.outside.join("plain");
    std::fs::create_dir(&untracked).unwrap();
    let to_files = ["--out", out.to_str().unwrap(), "--json", json.to_str().unwrap()];
    for (args, cwd, said) in [
        (&["--config", "missing/gate.toml"][..], &repo.repo, "cannot read the gate's settings"),
        (&["--config", unruled.to_str().unwrap()][..], &repo.repo, "pyproject.toml is not a file"),
        (&["--base", "no-such-rev"][..], &repo.repo, "no-such-rev names no commit in"),
        (&["--coverage", "missing.xml"][..], &repo.repo, "missing.xml"),
        (&[][..], &untracked, "is not in a git work tree"),
    ] {
        let mut gate = repo.gate_command("HEAD");
        gate.args(args).args(to_files).current_dir(cwd).env("GIT_CEILING_DIRECTORIES", &repo.outside);
        let done = gate.output().unwrap();
        assert_eq!(done.status.code(), Some(2), "{said}");
        let reason = reason_said(&done);
        assert!(reason.contains(said), "{reason}");
        assert_eq!(done.stdout, b"");
        let written = std::fs::read_to_string(&out).unwrap();
        assert_eq!(written, format!("GATE: UNJUDGED\n\n{}\n", gate::one_line(&reason)));
        let report = gate::UnjudgedReport { reason: reason.clone() };
        assert_eq!(written, report.markdown());
        // UnjudgedReport::json is held to tests/golden/quality_report_unjudged.json, which follows the schema.
        let written_json = std::fs::read_to_string(&json).unwrap();
        assert_eq!(written_json, report.json());
        assert_unjudged_json(&written_json, &reason);
        std::fs::remove_file(&out).unwrap();
        std::fs::remove_file(&json).unwrap();
    }
}

#[test]
fn the_help_and_the_docs_name_the_sarif_flag() {
    let help = Command::new(env!("CARGO_BIN_EXE_gate")).arg("--help").output().unwrap();
    assert!(String::from_utf8(help.stdout).unwrap().contains("\n  --sarif FILE  "));
    for doc in ["docs/usage.md", "docs/quality-gate.md"] {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").join(doc);
        assert!(std::fs::read_to_string(path).unwrap().contains("--sarif FILE"), "{doc}");
    }
}

/// --sarif adds its file and changes neither of the others; without it no SARIF file is written.
#[test]
fn a_sarif_file_is_written_only_when_asked_for_and_changes_no_other() {
    let repo = repo();
    repo.put("f.py", b"line1 = 1\nline2 = 2\nline3 = 3\nnew4 = 4\n");
    let out = repo.outside.join("q.md");
    let run = |args: &[&OsStr]| {
        let done = repo.gate("HEAD", &[&[OsStr::new("--out"), out.as_os_str()][..], args].concat());
        assert!(matches!(done.status.code(), Some(0 | 1)), "{}", String::from_utf8_lossy(&done.stderr));
        let json = std::fs::read_to_string(repo.outside.join("q.json")).unwrap();
        (std::fs::read_to_string(&out).unwrap(), untimed(&json).0)
    };
    let sarif = repo.outside.join("q.sarif");
    let without = run(&[]);
    assert!(!sarif.exists());
    assert_eq!(run(&[OsStr::new("--sarif"), sarif.as_os_str()]), without);
    assert!(sarif.exists());
}

/// Without --out the unjudged quality file goes to standard output, as a judged one does, and quality.json and the
/// SARIF file only where --json and --sarif name them.
#[test]
fn an_unjudged_report_goes_where_a_judged_one_would() {
    let repo = repo();
    let done = repo.gate("no-such-rev", &[]);
    assert_eq!(done.status.code(), Some(2));
    let reason = reason_said(&done);
    assert_eq!(String::from_utf8_lossy(&done.stdout), format!("GATE: UNJUDGED\n\n{reason}\n"));
    let sarif = repo.outside.join("only.sarif");
    let done = repo.gate("no-such-rev", &[OsStr::new("--sarif"), sarif.as_os_str()]);
    assert_eq!(done.status.code(), Some(2));
    assert_eq!(String::from_utf8_lossy(&done.stdout), format!("GATE: UNJUDGED\n\n{reason}\n"));
    let report = gate::UnjudgedReport { reason: reason.clone() };
    assert_eq!(std::fs::read_to_string(&sarif).unwrap(), report.sarif());
    std::fs::remove_file(&sarif).unwrap();
    let json = repo.outside.join("only.json");
    let done = repo.gate("no-such-rev", &[OsStr::new("--json"), json.as_os_str()]);
    assert_eq!(done.status.code(), Some(2));
    assert_eq!(String::from_utf8_lossy(&done.stdout), format!("GATE: UNJUDGED\n\n{reason}\n"));
    assert_unjudged_json(&std::fs::read_to_string(&json).unwrap(), &reason);
    assert_eq!(std::fs::read_dir(&repo.outside).unwrap().count(), 1, "only.json alone is written");
}

/// A gate.toml whose test command names a platform the gate does not know is refused, by the key's name.
#[test]
fn a_test_command_s_unknown_platform_is_refused_and_exits_2() {
    let repo = repo();
    let gate_toml = "[[test]]\nname = \"go\"\ncommand = [\"true\"]\nplatform = \"linux/x86\"\n";
    repo.put("gate.toml", gate_toml.as_bytes());
    let done = repo.gate("HEAD", &[]);
    assert_eq!(done.status.code(), Some(2));
    let err = String::from_utf8_lossy(&done.stderr);
    assert!(err.contains("`test[0].platform` must be a GOOS and a GOARCH the gate knows"), "{err}");
}

/// Bad arguments, and a report that cannot be written, judged or unjudged, leave no report: neither file, nothing
/// on standard output.
#[test]
fn bad_arguments_and_a_report_it_cannot_write_leave_nothing_and_exit_2() {
    let repo = repo();
    let (out, json) = (repo.outside.join("q.md"), repo.outside.join("q.json"));
    let to_files = [OsStr::new("--out"), out.as_os_str(), OsStr::new("--json"), json.as_os_str()];
    let done = repo.gate("HEAD", &[&[OsStr::new("--bogus")][..], &to_files].concat());
    assert_eq!(done.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&done.stderr).contains("gate: error: unrecognized arguments: --bogus"));
    let done = repo.gate("HEAD", &[OsStr::new("--config"), OsStr::new("pyproject.toml")]);
    assert_eq!(done.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&done.stderr).contains("gate: error: argument --config: names the gate's settings"));
    assert_eq!(done.stdout, b"");
    let nowhere = repo.outside.join("nodir/q.json");
    for base in ["HEAD", "no-such-rev"] {
        let done = repo.gate(base, &[OsStr::new("--out"), out.as_os_str(), OsStr::new("--json"), nowhere.as_os_str()]);
        assert_eq!(done.status.code(), Some(2), "{base}");
        let err = String::from_utf8_lossy(&done.stderr);
        assert!(err.contains("error: cannot write ") && err.contains("nodir/q.json"), "{base}: {err}");
        assert_eq!(done.stdout, b"", "{base}");
    }
    assert_eq!(std::fs::read_dir(&repo.outside).unwrap().count(), 0, "nothing is written");
}

/// A quality file that cannot go to standard output, here /dev/full, leaves quality.json unwritten too, for a judged
/// change and an unjudged one: the report is written whole or not at all (cross-review 121 R1-1).
#[test]
fn a_standard_output_it_cannot_write_leaves_quality_json_unwritten() {
    let repo = repo();
    let json = repo.outside.join("q.json");
    for base in ["HEAD", "no-such-rev"] {
        let full = std::fs::OpenOptions::new().write(true).open("/dev/full").unwrap();
        let done = repo.gate_command(base).arg("--json").arg(&json).stdout(full).output().unwrap();
        assert_eq!(done.status.code(), Some(2), "{base}");
        let err = String::from_utf8_lossy(&done.stderr);
        assert!(err.contains("error: cannot write the quality file to standard output"), "{base}: {err}");
        assert!(!json.exists(), "{base}: {err}");
    }
    assert_eq!(std::fs::read_dir(&repo.outside).unwrap().count(), 0, "nothing is written");
}

#[test]
fn sigterm_stops_what_the_gate_started_writes_nothing_and_exits_130() {
    let repo = repo();
    repo.put(
        "gate.toml",
        b"[[test]]\nname = \"slow\"\n\
                           command = [\"sh\", \"-c\", \"echo $$ > pid; mv pid started; exec sleep 30\"]\n\
                           junit = [\"results.xml\"]\n",
    );
    let out = repo.outside.join("quality.md");
    let mut gate = Command::new(env!("CARGO_BIN_EXE_gate"))
        .current_dir(&repo.repo)
        .args(["--base", "HEAD", "--out"])
        .arg(&out)
        .spawn()
        .unwrap();
    let start = std::time::Instant::now();
    while !repo.repo.join("started").exists() {
        assert!(start.elapsed() < std::time::Duration::from_secs(30), "the test command never started");
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let tool = std::fs::read_to_string(repo.repo.join("started")).unwrap().trim().to_string();
    let sent = Command::new("kill").args(["-TERM", &gate.id().to_string()]).status().unwrap();
    assert!(sent.success());
    let done = gate.wait().unwrap();
    assert_eq!(done.code(), Some(130));
    assert!(start.elapsed() < std::time::Duration::from_secs(20), "{:?}", start.elapsed());
    assert!(!out.exists() && !repo.outside.join("quality.json").exists());
    // The tool's session is its own process group, whose leader the gate started: none of it is left.
    let left = Command::new("kill")
        .args(["-0", "--", &format!("-{tool}")])
        .stderr(std::process::Stdio::null())
        .status()
        .unwrap();
    assert!(!left.success(), "a process of the tool's session {tool} is still running");
}

#[test]
fn sigterm_or_sighup_while_a_tool_runs_in_a_scratch_directory_leaves_none() {
    for signal in ["TERM", "HUP"] {
        let repo = repo();
        let tmp = repo.outside.join("tmp");
        std::fs::create_dir(&tmp).unwrap();
        let started = repo.outside.join("started");
        // pymarkdown runs in a scratch directory of the gate's.
        let path = repo.stub_linters();
        repo.stub("pymarkdown", &format!("pwd > '{0}.part'; mv '{0}.part' '{0}'; exec sleep 30", started.display()));
        repo.put("notes.md", b"# Notes\n");
        repo.git(&["add", "notes.md"]);
        let mut gate = repo.gate_command("HEAD").env("PATH", path).env("TMPDIR", &tmp).spawn().unwrap();
        let start = std::time::Instant::now();
        while !started.exists() {
            assert!(start.elapsed() < std::time::Duration::from_secs(30), "pymarkdown never started");
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        let scratch = std::fs::read_to_string(&started).unwrap();
        assert!(Path::new(scratch.trim()).starts_with(&tmp), "{scratch}");
        let sent = Command::new("kill").args([&format!("-{signal}"), &gate.id().to_string()]).status().unwrap();
        assert!(sent.success());
        let done = gate.wait().unwrap();
        assert_eq!(done.code(), Some(130), "SIG{signal}");
        let left: Vec<_> = std::fs::read_dir(&tmp).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert!(left.is_empty(), "SIG{signal} left {left:?}");
    }
}

/// A terminal's hangup leaves the gate's standard error failing every write, as a pipe that no one reads does here.
#[test]
fn sighup_with_standard_error_gone_still_exits_130() {
    let repo = repo();
    repo.put(
        "gate.toml",
        b"[[test]]\nname = \"slow\"\ncommand = [\"sh\", \"-c\", \"touch started; sleep 30\"]\n\
                           junit = [\"results.xml\"]\n",
    );
    let mut gate = Command::new(env!("CARGO_BIN_EXE_gate"))
        .current_dir(&repo.repo)
        .args(["--base", "HEAD", "--out"])
        .arg(repo.outside.join("quality.md"))
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    drop(gate.stderr.take());
    let start = std::time::Instant::now();
    while !repo.repo.join("started").exists() {
        assert!(start.elapsed() < std::time::Duration::from_secs(30), "the test command never started");
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let sent = Command::new("kill").args(["-HUP", &gate.id().to_string()]).status().unwrap();
    assert!(sent.success());
    assert_eq!(gate.wait().unwrap().code(), Some(130));
}

#[test]
fn ctrl_c_writes_nothing_and_exits_130() {
    let repo = repo();
    repo.put(
        "gate.toml",
        b"[[test]]\nname = \"slow\"\ncommand = [\"sh\", \"-c\", \"touch started; sleep 30\"]\n\
                           junit = [\"results.xml\"]\n",
    );
    let out = repo.outside.join("quality.md");
    // The gate leaves SIGINT ignored when it starts with it ignored, as a test run under Jenkins does; GNU env's
    // --default-signal gives it the default for this run whatever the test runner had.
    let mut gate = Command::new("env")
        .current_dir(&repo.repo)
        .args(["--default-signal=INT", env!("CARGO_BIN_EXE_gate"), "--base", "HEAD", "--out"])
        .arg(&out)
        .spawn()
        .unwrap();
    let start = std::time::Instant::now();
    while !repo.repo.join("started").exists() {
        assert!(start.elapsed() < std::time::Duration::from_secs(30), "the test command never started");
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let sent = Command::new("kill").args(["-INT", &gate.id().to_string()]).status().unwrap();
    assert!(sent.success());
    let done = gate.wait().unwrap();
    assert_eq!(done.code(), Some(130));
    assert!(start.elapsed() < std::time::Duration::from_secs(20), "{:?}", start.elapsed());
    assert!(!out.exists() && !repo.outside.join("quality.json").exists());
}

#[test]
fn the_base_files_of_a_change_are_read_by_one_git_process() {
    let repo = Repo::with(&[
        ("notes.md", b"notes\n"),
        ("run", b"#!/bin/sh\necho run\n"),
        ("tool", b"#!/usr/bin/env python3\nprint(1)\n"),
        ("lib.rs", b"pub fn one() -> u32 {\n    1\n}\n"),
    ]);
    // lib.rs, Rust outside a Cargo package, is read by the parser checks and starts no cargo.
    let edits = [
        ("notes.md", "more notes\n"),
        ("run", "#!/bin/sh\necho ran\n"),
        ("tool", "print(2)\n"),
        ("lib.rs", "pub fn one() -> u32 {\n    2\n}\n"),
    ];
    for (path, contents) in edits {
        repo.put(path, contents.as_bytes());
    }
    let log = repo.outside.join("git.log");
    let found = Command::new("sh").args(["-c", "command -v git"]).output().unwrap();
    let git = String::from_utf8(found.stdout).unwrap();
    let bin = repo.stub("git", &format!("echo \"$*\" >> '{}'\nexec '{}' \"$@\"", log.display(), git.trim()));
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
    let done =
        repo.gate_command("HEAD").arg("--out").arg(repo.outside.join("quality.md")).env("PATH", path).output().unwrap();
    assert!(matches!(done.status.code(), Some(0 | 1)), "{}", String::from_utf8_lossy(&done.stderr));
    let logged = std::fs::read_to_string(&log).unwrap();
    let reads: Vec<&str> = logged.lines().filter(|line| line.contains(" cat-file ")).collect();
    assert_eq!(reads.len(), 1, "{reads:?}");
    assert!(reads[0].ends_with(" cat-file --batch"), "{reads:?}");
}

#[test]
fn version_prints_the_gates_version_and_judges_nothing() {
    let done = Command::new(env!("CARGO_BIN_EXE_gate")).arg("--version").output().unwrap();
    assert_eq!(done.status.code(), Some(0), "{}", String::from_utf8_lossy(&done.stderr));
    assert_eq!(String::from_utf8(done.stdout).unwrap(), format!("gate {GATE_VERSION}\n"));
}

/// SIGTERM while the quality file is still going to standard output, held there by a pipe nobody reads, leaves
/// quality.json unwritten and exits 130 (cross-review 121 R2-1). A reason of over 64 KiB, the REV's own name, makes the
/// quality file outgrow the pipe's buffer.
#[test]
fn sigterm_while_standard_output_blocks_writes_nothing_and_exits_130() {
    use std::io::Read;
    let repo = repo();
    let json = repo.outside.join("q.json");
    let rev = "r".repeat(100_000);
    let mut gate =
        repo.gate_command(&rev).arg("--json").arg(&json).stdout(std::process::Stdio::piped()).spawn().unwrap();
    // quality.json is written aside, beside its path, before standard output is written.
    let start = std::time::Instant::now();
    while std::fs::read_dir(&repo.outside).unwrap().count() == 0 {
        assert!(start.elapsed() < std::time::Duration::from_secs(30), "quality.json was never written aside");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    std::thread::sleep(std::time::Duration::from_millis(200));
    let sent = Command::new("kill").args(["-TERM", &gate.id().to_string()]).status().unwrap();
    assert!(sent.success());
    let mut said = vec![];
    gate.stdout.take().unwrap().read_to_end(&mut said).unwrap();
    let done = gate.wait().unwrap();
    assert_eq!(done.code(), Some(130));
    assert!(!json.exists());
    assert_eq!(std::fs::read_dir(&repo.outside).unwrap().count(), 0, "nothing is left written aside");
}

#[test]
fn sigterm_ends_a_gate_whose_json_pipe_has_no_reader() {
    let repo = repo();
    let (out, pipe) = (repo.outside.join("quality.md"), repo.outside.join("pipe"));
    assert!(Command::new("mkfifo").arg(&pipe).status().unwrap().success());
    let mut gate = Command::new(env!("CARGO_BIN_EXE_gate"))
        .current_dir(&repo.repo)
        .args(["--base", "HEAD", "--json"])
        .arg(&pipe)
        .arg("--out")
        .arg(&out)
        .spawn()
        .unwrap();
    // The quality file is written aside just before the pipe is written.
    let start = std::time::Instant::now();
    let written_aside = || {
        std::fs::read_dir(&repo.outside)
            .unwrap()
            .any(|e| e.unwrap().file_name().to_string_lossy().starts_with("quality.md.tmp."))
    };
    while !written_aside() {
        assert!(start.elapsed() < std::time::Duration::from_secs(30), "the gate wrote nothing aside");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert!(gate.try_wait().unwrap().is_none(), "the gate did not wait for a reader");
    assert!(Command::new("kill").args(["-TERM", &gate.id().to_string()]).status().unwrap().success());
    let sent = std::time::Instant::now();
    let done = loop {
        match gate.try_wait().unwrap() {
            Some(done) => break Some(done),
            None if sent.elapsed() > std::time::Duration::from_secs(10) => break None,
            None => std::thread::sleep(std::time::Duration::from_millis(20)),
        }
    };
    if done.is_none() {
        gate.kill().unwrap();
        gate.wait().unwrap();
    }
    assert_eq!(done.and_then(|done| done.code()), Some(130));
    assert!(!out.exists() && !written_aside(), "the quality file was left");
}
