//! The misses-change check over real git repositories of Python, Go and Rust, each changed test run under its
//! language's coverage tool in a copy of the working tree, pytest-cov with the workspace's own Python
//! (common::python), go test and cargo-llvm-cov, through the `gate` binary and its quality.json. Where a tool has to
//! fail, a stub ahead of it on PATH does.

use std::path::Path;
use std::process::Command;

use common::{logging_python, python, Repo};

mod common;

/// A finding of the check: its path, line, own rule without the check's name, and message.
type Found = (Option<String>, Option<u32>, String, String);

/// What a run of the gate on a change gave: the check's findings, by path and line, and its quality.json.
struct Judged {
    found: Vec<Found>,
    report: serde_json::Value,
}

/// The gate's judgement of the change from HEAD to the working tree of `repo`, every file in it tracked, with `args`
/// after the gate's own and PATH `path` when given; surviving-mutants and passes-at-base get a second each.
fn judge(repo: &Repo, args: &[&std::ffi::OsStr], path: Option<&str>) -> Judged {
    repo.git(&["add", "-A"]);
    let json = repo.outside.join("quality.json");
    let mut command = repo.gate_command("HEAD");
    command.arg("--json").arg(&json).args(["--mutation-budget", "1", "--base-run-budget", "1"]).args(args);
    if let Some(path) = path {
        command.env("PATH", path);
    }
    let done = command.output().unwrap();
    assert!(matches!(done.status.code(), Some(0 | 1)), "{}", String::from_utf8_lossy(&done.stderr));
    let report: serde_json::Value = serde_json::from_slice(&std::fs::read(&json).unwrap()).unwrap();
    let mut found = vec![];
    for f in report["findings"].as_array().unwrap() {
        let Some(rule) = f["rule"].as_str().unwrap().strip_prefix("misses-change ") else { continue };
        assert_eq!(f["severity"], "warning", "{f}");
        let path = f["path"].as_str().map(String::from);
        let line = f["line"].as_u64().map(|n| u32::try_from(n).unwrap());
        found.push((path, line, rule.to_string(), f["message"].as_str().unwrap().to_string()));
    }
    Judged { found, report }
}

/// The finding of rule `misses-change` on the test `name` at `path` and `line`, which runs none of the changed code
/// of `files`, as the message names them.
fn misses(path: &str, line: u32, name: &str, files: &str) -> Found {
    let message = format!(
        "`{name}` runs none of the lines of code the change adds or edits in {files}, so it tests something the change \
         does not touch."
    );
    (Some(path.into()), Some(line), "misses-change".into(), message)
}

/// The budget the check spent, as quality.json's timings give the step of misses-change.
fn spent(report: &serde_json::Value) -> serde_json::Value {
    let steps = report["timings"]["steps"].as_array().unwrap();
    let step = steps.iter().find(|s| s["name"] == "misses-change").expect("a misses-change step");
    step["budget"].clone()
}

// Python.

/// calc.py, `sub` wrong at the base.
const CALC_PY: &str = "def add(a, b):\n    return a + b\n\n\ndef sub(a, b):\n    return a + b\n";

/// A test of `add` alone, its def on line 4, and one of `sub`, on line 8.
const TEST_CALC_PY: &str = "from calc import add, sub\n\n\ndef test_add():\n    assert add(1, 2) == 3\n\n\n\
                            def test_sub():\n    assert sub(3, 1) == 2\n";

/// A repository of Python whose base holds [`CALC_PY`], and runs neither ruff nor mypy.
fn python_repo() -> Repo {
    Repo::with(&[common::NO_PYTHON_LINTERS, ("pyproject.toml", b"[tool.ruff]\n"), ("calc.py", CALC_PY.as_bytes())])
}

/// Fixes `sub` in the working tree of a [`python_repo`] and adds [`TEST_CALC_PY`].
fn change_python(repo: &Repo) {
    repo.put("calc.py", CALC_PY.replace("return a + b\n", "return a - b\n").replacen("return a - b", "return a + b", 1).as_bytes());
    repo.put("test_calc.py", TEST_CALC_PY.as_bytes());
}

/// Whether a line of `log`, logging_python's, ran the changed tests under pytest-cov's contexts.
fn ran_under_contexts(log: &Path) -> bool {
    std::fs::read_to_string(log).unwrap_or_default().lines().any(|line| line.contains("--cov-context=test"))
}

#[test]
fn a_python_test_that_calls_only_unchanged_code_misses_the_change_and_one_that_calls_the_changed_code_does_not() {
    let repo = python_repo();
    change_python(&repo);
    let (python, log) = logging_python(&repo);
    let judged = judge(&repo, &["--python".as_ref(), python.as_os_str()], None);
    assert_eq!(judged.found, [misses("test_calc.py", 4, "test_add", "`calc.py`")]);
    // One run of the changed tests under coverage, without --test-contexts.
    assert!(ran_under_contexts(&log));
    assert!(spent(&judged.report)["languages"]["python"].is_number(), "{}", judged.report["timings"]);
}

#[test]
fn a_change_to_python_tests_alone_misses_nothing_and_runs_nothing_under_coverage() {
    let repo = python_repo();
    repo.put("test_calc.py", TEST_CALC_PY.as_bytes());
    let (python, log) = logging_python(&repo);
    let judged = judge(&repo, &["--python".as_ref(), python.as_os_str()], None);
    assert_eq!(judged.found, []);
    assert!(!ran_under_contexts(&log));
}

#[test]
fn python_coverage_comes_from_test_contexts_when_given_without_running_pytest_again() {
    let repo = python_repo();
    change_python(&repo);
    // The tree's own test run, recording a context per test, outside the repository.
    let data = repo.outside.join("coverage-contexts");
    let ran = Command::new(python())
        .current_dir(&repo.repo)
        .args(["-m", "pytest", "-p", "no:cacheprovider", "-p", "no:randomly", "--cov=.", "--cov-context=test"])
        .arg("--cov-report=")
        .env("COVERAGE_FILE", &data)
        .env("COVERAGE_CORE", "ctrace")
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .output()
        .unwrap();
    assert!(ran.status.success(), "{}", String::from_utf8_lossy(&ran.stdout));
    let (python, log) = logging_python(&repo);
    let args = ["--python".as_ref(), python.as_os_str(), "--test-contexts".as_ref(), data.as_os_str()];
    let judged = judge(&repo, &args, None);
    assert_eq!(judged.found, [misses("test_calc.py", 4, "test_add", "`calc.py`")]);
    assert!(!ran_under_contexts(&log));
    assert_eq!(spent(&judged.report)["languages"], serde_json::json!({}));
}

#[test]
fn test_contexts_that_cannot_be_read_leave_the_python_tests_not_run_with_why() {
    let repo = python_repo();
    change_python(&repo);
    let data = repo.outside.join("not-coverage");
    std::fs::write(&data, "not a coverage.py data file\n").unwrap();
    let python = python();
    let args = ["--python".as_ref(), python.as_os_str(), "--test-contexts".as_ref(), data.as_os_str()];
    let found = judge(&repo, &args, None).found;
    let [(None, None, rule, message)] = found.as_slice() else { panic!("{found:?}") };
    assert_eq!(rule, "not-run");
    let why = "`--test-contexts` could not tell the changed Python tests' reach: coverage.py could not read `";
    assert!(message.starts_with(why), "{message}");
}

// Go.

/// calc.go, `Sub` wrong at the base.
const CALC_GO: &str = "package calc\n\n// Add is a+b.\nfunc Add(a, b int) int {\n\treturn a + b\n}\n\n\
                       // Sub is a-b.\nfunc Sub(a, b int) int {\n\treturn a + b\n}\n";

/// A test of `Add` alone, its func on line 5, and one of `Sub`, on line 11.
const CALC_TEST_GO: &str = "package calc\n\nimport \"testing\"\n\nfunc TestAdd(t *testing.T) {\n\
                            \tif Add(1, 2) != 3 {\n\t\tt.Fatal(\"wrong\")\n\t}\n}\n\n\
                            func TestSub(t *testing.T) {\n\tif Sub(3, 1) != 2 {\n\t\tt.Fatal(\"wrong\")\n\t}\n}\n";

/// A repository whose base holds the module example.com/calc with [`CALC_GO`] in `dir`, a directory with a slash or
/// the top when empty, and the settings `settings` beside golangci-lint's being off.
fn go_repo(dir: &str, settings: &str) -> Repo {
    let files = [
        ("gate.toml".to_string(), format!("[linters]\ngolangci-lint = []\n{settings}")),
        ("go.mod".to_string(), "module example.com/calc\n\ngo 1.22\n".to_string()),
        (format!("{dir}calc.go"), CALC_GO.to_string()),
    ];
    let files: Vec<(&str, &[u8])> = files.iter().map(|(p, t)| (p.as_str(), t.as_bytes())).collect();
    Repo::with(&files)
}

/// [`CALC_GO`] with `Sub` fixed.
fn fixed_go() -> String {
    CALC_GO.replace("return a + b\n}\n", "return a - b\n}\n").replacen("return a - b", "return a + b", 1)
}

#[test]
fn a_go_test_that_calls_only_unchanged_code_misses_the_change_and_one_that_calls_the_changed_code_does_not() {
    let repo = go_repo("sub/", "");
    repo.put("sub/calc.go", fixed_go().as_bytes());
    repo.put("sub/calc_test.go", CALC_TEST_GO.as_bytes());
    let judged = judge(&repo, &[], None);
    assert_eq!(judged.found, [misses("sub/calc_test.go", 5, "TestAdd", "`sub/calc.go`")]);
}

#[test]
fn a_go_test_that_reaches_the_changed_code_in_another_package_of_its_module_does_not_miss_it() {
    let repo = go_repo("sub/", "");
    repo.put("sub/calc.go", fixed_go().as_bytes());
    let test = "package other\n\nimport (\n\t\"testing\"\n\n\t\"example.com/calc/sub\"\n)\n\n\
                func TestSubElsewhere(t *testing.T) {\n\tif calc.Sub(3, 1) != 2 {\n\t\tt.Fatal(\"wrong\")\n\t}\n}\n";
    repo.put("other/other_test.go", test.as_bytes());
    assert_eq!(judge(&repo, &[], None).found, []);
}

#[test]
fn a_change_to_go_tests_alone_misses_nothing() {
    let repo = go_repo("", "");
    repo.put("calc_test.go", CALC_TEST_GO.as_bytes());
    let judged = judge(&repo, &[], None);
    assert_eq!(judged.found, []);
    assert_eq!(spent(&judged.report)["languages"], serde_json::json!({}));
}

#[test]
fn a_budget_that_runs_out_leaves_the_remaining_go_tests_not_run_and_never_judged() {
    let repo = go_repo("", "");
    repo.put("calc.go", fixed_go().as_bytes());
    // A first test that outlives the budget whatever the build takes; flaky-tests reruns it five times.
    let slow = CALC_TEST_GO.replace("import \"testing\"", "import (\n\t\"testing\"\n\t\"time\"\n)")
        .replacen("\tif Add(1, 2) != 3 {", "\ttime.Sleep(3 * time.Second)\n\tif Add(1, 2) != 3 {", 1);
    repo.put("calc_test.go", slow.as_bytes());
    let judged = judge(&repo, &["--test-reach-budget".as_ref(), "1".as_ref()], None);
    let ours = judged.report["findings"].as_array().unwrap().iter().filter(|f| {
        f["rule"].as_str().unwrap().starts_with("misses-change ")
    });
    let ours: Vec<(&str, u64, &str)> = ours
        .map(|f| (f["rule"].as_str().unwrap(), f["line"].as_u64().unwrap(), f["message"].as_str().unwrap()))
        .collect();
    let [(stopped_rule, 8, stopped), ("misses-change not-run", 15, unrun)] = ours.as_slice() else {
        panic!("{ours:?}")
    };
    assert_eq!(*stopped_rule, "misses-change budget-reached");
    assert!(stopped.starts_with("go test was stopped at 1 seconds (`--test-reach-budget`) "), "{stopped}");
    assert!(stopped.ends_with(" `TestAdd`, so its reach was not judged."), "{stopped}");
    assert_eq!(
        *unrun,
        "the runs under coverage used their 1 seconds (`--test-reach-budget`) before they reached `TestSub`, so its \
         reach was not judged."
    );
    let budget = spent(&judged.report);
    assert_eq!((&budget["seconds"], &budget["reached"]), (&serde_json::json!(1), &serde_json::json!(true)));
    assert!(budget["languages"]["go"].is_number(), "{budget}");
}

#[test]
fn gate_toml_sets_the_budget_and_the_flag_replaces_it() {
    let repo = go_repo("", "\n[budgets]\ntest-reach = 7\n");
    repo.put("calc_test.go", CALC_TEST_GO.as_bytes());
    assert_eq!(spent(&judge(&repo, &[], None).report)["seconds"], 7);
    assert_eq!(spent(&judge(&repo, &["--test-reach-budget".as_ref(), "9".as_ref()], None).report)["seconds"], 9);
}

// Rust.

/// src/lib.rs, `sub` wrong at the base.
const LIB_RS: &str = "pub fn add(a: i32, b: i32) -> i32 {\n    a + b\n}\n\npub fn sub(a: i32, b: i32) -> i32 {\n    a + b\n}\n";

/// A test of `add` alone, its fn on line 2, and one of `sub`, on line 7.
const CALC_RS: &str = "#[test]\nfn adds() {\n    assert_eq!(calc::add(1, 2), 3);\n}\n\n#[test]\nfn subtracts() {\n    \
                       assert_eq!(calc::sub(3, 1), 2);\n}\n";

/// [`LIB_RS`] with `sub` fixed.
fn fixed_rs() -> String {
    LIB_RS.replace("    a + b\n}\n", "    a - b\n}\n").replacen("    a - b", "    a + b", 1)
}

#[test]
fn a_rust_test_that_calls_only_unchanged_code_misses_the_change_and_one_that_calls_the_changed_code_does_not() {
    let repo = Repo::calc_package(&[("src/lib.rs", LIB_RS)], &[("src/lib.rs", &fixed_rs()), ("tests/calc.rs", CALC_RS)]);
    let judged = judge(&repo, &[], None);
    assert_eq!(judged.found, [misses("tests/calc.rs", 2, "adds", "`src/lib.rs`")]);
    assert!(spent(&judged.report)["languages"]["rust"].is_number(), "{}", judged.report["timings"]);
}

#[test]
fn a_change_to_rust_tests_alone_misses_nothing() {
    let repo = Repo::calc_package(&[("src/lib.rs", LIB_RS)], &[("tests/calc.rs", CALC_RS)]);
    assert_eq!(judge(&repo, &[], None).found, []);
}

#[test]
fn a_cargo_llvm_cov_that_fails_leaves_each_rust_test_not_run_with_its_reason() {
    let repo = Repo::calc_package(&[("src/lib.rs", LIB_RS)], &[("src/lib.rs", &fixed_rs()), ("tests/calc.rs", CALC_RS)]);
    // cargo as it is, but for `cargo llvm-cov`, which fails; the stub's directory is first on PATH.
    let bin = repo.stub(
        "cargo",
        "if [ \"$1\" = llvm-cov ]; then echo 'error: failed to find llvm-tools-preview' >&2; exit 1; fi\n\
         PATH=${PATH#*:} exec cargo \"$@\"",
    );
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
    let failed = |line: u32, name: &str| -> Found {
        let message = format!(
            "cargo llvm-cov, running it in `--test calc` of the package at the top level, exited with status 1: error: \
             failed to find llvm-tools-preview, so the reach of `{name}` was not judged."
        );
        (Some("tests/calc.rs".into()), Some(line), "not-run".into(), message)
    };
    assert_eq!(judge(&repo, &[], Some(&path)).found, [failed(2, "adds"), failed(7, "subtracts")]);
}
