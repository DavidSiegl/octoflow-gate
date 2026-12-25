//! The misses-change check over real git repositories of Python, Go and Rust, each changed test run under its
//! language's coverage tool in a copy of the working tree, pytest-cov with the workspace's own Python
//! (common::python), go test and cargo-llvm-cov, through the `gate` binary and its quality.json. Where a tool has to
//! fail, a stub ahead of it on PATH does.

use std::path::Path;
use std::process::Command;

use common::{logging_python, python, python_after, Repo};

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
    let mut command = repo.every_check_command("HEAD");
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

/// [`CALC_PY`] with `sub` fixed.
fn fixed_py() -> String {
    CALC_PY.replace("return a + b\n", "return a - b\n").replacen("return a - b", "return a + b", 1)
}

/// Fixes `sub` in the working tree of a [`python_repo`] and adds [`TEST_CALC_PY`].
fn change_python(repo: &Repo) {
    repo.put("calc.py", fixed_py().as_bytes());
    repo.put("test_calc.py", TEST_CALC_PY.as_bytes());
}

/// How many times `log`, logging_python's, has the changed tests run under pytest-cov's contexts.
fn runs_under_contexts(log: &Path) -> usize {
    std::fs::read_to_string(log).unwrap_or_default().lines().filter(|line| line.contains("--cov-context=test")).count()
}

/// The `not-run` finding on the test `name` at `path` and `line` whose reach `why` kept from being judged.
fn unjudged(path: &str, line: u32, name: &str, why: &str) -> Found {
    (Some(path.into()), Some(line), "not-run".into(), format!("{why}, so the reach of `{name}` was not judged."))
}

#[test]
fn a_python_test_that_calls_only_unchanged_code_misses_the_change_and_one_that_calls_the_changed_code_does_not() {
    let repo = python_repo();
    change_python(&repo);
    let (python, log) = logging_python(&repo);
    let judged = judge(&repo, &["--python".as_ref(), python.as_os_str()], None);
    assert_eq!(judged.found, [misses("test_calc.py", 4, "test_add", "`calc.py`")]);
    // One run of the changed tests under coverage, without --test-contexts.
    assert_eq!(runs_under_contexts(&log), 1);
    assert!(spent(&judged.report)["languages"]["python"].is_number(), "{}", judged.report["timings"]);
}

#[test]
fn a_change_to_python_tests_alone_misses_nothing_and_runs_nothing_under_coverage() {
    let repo = python_repo();
    repo.put("test_calc.py", TEST_CALC_PY.as_bytes());
    let (python, log) = logging_python(&repo);
    let judged = judge(&repo, &["--python".as_ref(), python.as_os_str()], None);
    assert_eq!(judged.found, []);
    assert_eq!(runs_under_contexts(&log), 0);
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
    assert_eq!(runs_under_contexts(&log), 0);
    assert_eq!(spent(&judged.report)["languages"], serde_json::json!({}));
}

#[test]
fn test_contexts_that_cannot_be_read_leave_each_python_test_not_run_with_why() {
    let repo = python_repo();
    change_python(&repo);
    let data = repo.outside.join("not-coverage");
    std::fs::write(&data, "not a coverage.py data file\n").unwrap();
    let python = python();
    let args = ["--python".as_ref(), python.as_os_str(), "--test-contexts".as_ref(), data.as_os_str()];
    let found = judge(&repo, &args, None).found;
    let [(Some(add_path), Some(4), add_rule, add), (Some(sub_path), Some(8), sub_rule, sub)] = found.as_slice() else {
        panic!("{found:?}")
    };
    assert_eq!((add_path.as_str(), add_rule.as_str()), ("test_calc.py", "not-run"));
    assert_eq!((sub_path.as_str(), sub_rule.as_str()), ("test_calc.py", "not-run"));
    let why = "`--test-contexts` could not tell its reach: coverage.py could not read `";
    assert!(add.starts_with(why) && add.ends_with(", so the reach of `test_add` was not judged."), "{add}");
    assert!(sub.starts_with(why) && sub.ends_with(", so the reach of `test_sub` was not judged."), "{sub}");
}

#[test]
fn a_pytest_without_pytest_cov_leaves_each_python_test_not_run_with_why() {
    let repo = python_repo();
    change_python(&repo);
    // pytest as it is, without the plugin, so that it refuses pytest-cov's options.
    let python = python_after(&repo, "export PYTEST_ADDOPTS='-p no:cov'");
    let found = judge(&repo, &["--python".as_ref(), python.as_os_str()], None).found;
    let [(Some(_), Some(4), add_rule, add), (Some(_), Some(8), sub_rule, sub)] = found.as_slice() else {
        panic!("{found:?}")
    };
    assert_eq!((add_rule.as_str(), sub_rule.as_str()), ("not-run", "not-run"));
    let refused = "pytest, running the changed tests under coverage, exited with status 4: ERROR: usage:";
    assert!(add.starts_with(refused) && add.ends_with(" `test_add` was not judged."), "{add}");
    assert!(sub.ends_with(" `test_sub` was not judged."), "{sub}");
}

#[test]
fn changed_code_the_coverage_data_measures_none_of_leaves_the_python_tests_not_run() {
    let repo = Repo::with(&[
        common::NO_PYTHON_LINTERS,
        ("pyproject.toml", b"[tool.ruff]\n\n[tool.coverage.run]\nomit = [\"calc.py\"]\n"),
        ("calc.py", CALC_PY.as_bytes()),
    ]);
    change_python(&repo);
    let python = python();
    let found = judge(&repo, &["--python".as_ref(), python.as_os_str()], None).found;
    let why = "the coverage data measured none of `calc.py`";
    assert_eq!(found, [unjudged("test_calc.py", 4, "test_add", why), unjudged("test_calc.py", 8, "test_sub", why)]);
}

#[test]
fn a_src_layout_s_code_is_imported_from_the_copy_under_coverage() {
    let repo = Repo::with(&[
        common::NO_PYTHON_LINTERS,
        ("pyproject.toml", b"[tool.ruff]\n"),
        ("src/calc.py", CALC_PY.as_bytes()),
    ]);
    repo.put("src/calc.py", fixed_py().as_bytes());
    repo.put("tests/test_calc.py", TEST_CALC_PY.as_bytes());
    let python = python();
    let found = judge(&repo, &["--python".as_ref(), python.as_os_str()], None).found;
    assert_eq!(found, [misses("tests/test_calc.py", 4, "test_add", "`src/calc.py`")]);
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
fn a_go_test_whose_coverage_cannot_be_collected_is_not_run_with_why() {
    let repo = go_repo("sub/", "");
    repo.put("sub/calc.go", fixed_go().as_bytes());
    repo.put("sub/calc_test.go", CALC_TEST_GO.as_bytes());
    // go as it is, but for a run with a coverage profile, which fails; the stub's directory is first on PATH.
    let bin = repo.stub(
        "go",
        "case \" $* \" in *\" -coverprofile=\"*) echo 'go: no coverage today' >&2; exit 1;; esac\n\
         PATH=${PATH#*:} exec go \"$@\"",
    );
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
    let found = judge(&repo, &[], Some(&path)).found;
    let [(Some(add_path), Some(5), add_rule, add), (Some(_), Some(11), sub_rule, sub)] = found.as_slice() else {
        panic!("{found:?}")
    };
    assert_eq!((add_path.as_str(), add_rule.as_str(), sub_rule.as_str()), ("sub/calc_test.go", "not-run", "not-run"));
    assert!(add.contains("go: no coverage today") && add.ends_with(" `TestAdd` was not judged."), "{add}");
    assert!(sub.ends_with(" `TestSub` was not judged."), "{sub}");
}

#[test]
fn changed_code_in_another_go_module_counts_as_run_by_none_of_the_tests() {
    let repo = go_repo("", "");
    let mul = "package other\n\n// Mul is a*b.\nfunc Mul(a, b int) int {\n\treturn a + b\n}\n";
    repo.put("other/go.mod", b"module example.com/other\n\ngo 1.22\n");
    repo.put("other/mul.go", mul.as_bytes());
    repo.git(&["add", "-A"]);
    repo.git(&["commit", "-q", "-m", "other"]);
    repo.put("other/mul.go", mul.replace("a + b", "a * b").as_bytes());
    repo.put("calc.go", fixed_go().as_bytes());
    repo.put("calc_test.go", CALC_TEST_GO.as_bytes());
    // The profile of a test of the top module lists none of other/'s files, which its program does not hold.
    let judged = judge(&repo, &[], None);
    assert_eq!(judged.found, [misses("calc_test.go", 5, "TestAdd", "`calc.go` and `other/mul.go`")]);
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
    let slow = CALC_TEST_GO.replace("import \"testing\"", "import (\n\t\"testing\"\n\t\"time\"\n)").replacen(
        "\tif Add(1, 2) != 3 {",
        "\ttime.Sleep(3 * time.Second)\n\tif Add(1, 2) != 3 {",
        1,
    );
    repo.put("calc_test.go", slow.as_bytes());
    let judged = judge(&repo, &["--test-reach-budget".as_ref(), "1".as_ref()], None);
    let ours = judged.report["findings"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|f| f["rule"].as_str().unwrap().starts_with("misses-change "));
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
const LIB_RS: &str =
    "pub fn add(a: i32, b: i32) -> i32 {\n    a + b\n}\n\npub fn sub(a: i32, b: i32) -> i32 {\n    a + b\n}\n";

/// A test of `add` alone, its fn on line 2, and one of `sub`, on line 7.
const CALC_RS: &str = "#[test]\nfn adds() {\n    assert_eq!(calc::add(1, 2), 3);\n}\n\n#[test]\nfn subtracts() {\n    \
                       assert_eq!(calc::sub(3, 1), 2);\n}\n";

/// [`LIB_RS`] with `sub` fixed.
fn fixed_rs() -> String {
    LIB_RS.replace("    a + b\n}\n", "    a - b\n}\n").replacen("    a - b", "    a + b", 1)
}

#[test]
fn a_rust_test_that_calls_only_unchanged_code_misses_the_change_and_one_that_calls_the_changed_code_does_not() {
    let fixed = fixed_rs();
    let repo = Repo::calc_package(&[("src/lib.rs", LIB_RS)], &[("src/lib.rs", &fixed), ("tests/calc.rs", CALC_RS)]);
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
    let fixed = fixed_rs();
    let repo = Repo::calc_package(&[("src/lib.rs", LIB_RS)], &[("src/lib.rs", &fixed), ("tests/calc.rs", CALC_RS)]);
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

#[test]
fn a_python_test_pytest_does_not_collect_keeps_no_other_from_being_judged() {
    let repo = python_repo();
    change_python(&repo);
    let helper = "\n\nclass Client:\n    def test_connection(self):\n        return True\n";
    repo.put("test_calc.py", format!("{TEST_CALC_PY}{helper}").as_bytes());
    let judged = judge(&repo, &["--python".as_ref(), python().as_os_str()], None);
    let uncollected = unjudged("test_calc.py", 13, "Client.test_connection", "pytest does not collect it");
    assert_eq!(judged.found, [misses("test_calc.py", 4, "test_add", "`calc.py`"), uncollected]);
}

#[test]
fn a_rust_test_is_not_credited_with_what_a_module_of_its_name_runs() {
    let tests = "#[test]\nfn parse() {\n    assert_eq!(calc::add(1, 2), 3);\n}\n\nmod parse {\n    #[test]\n    \
                 fn other() {\n        assert_eq!(calc::sub(3, 1), 2);\n    }\n}\n";
    // An attribute that may be a macro's, which would make the test's parameter sets, and a module a cfg marks.
    let marked = format!("#[rustfmt::skip]\n{}", tests.replace("mod parse", "#[cfg(unix)]\nmod parse"));
    let fixed = fixed_rs();
    for (tests, line) in [(tests, 2), (&marked, 3)] {
        let repo = Repo::calc_package(&[("src/lib.rs", LIB_RS)], &[("src/lib.rs", &fixed), ("tests/calc.rs", tests)]);
        assert_eq!(judge(&repo, &[], None).found, [misses("tests/calc.rs", line, "parse", "`src/lib.rs`")]);
    }
}

#[test]
fn a_rust_test_is_not_credited_with_what_a_macro_s_tests_in_a_module_of_its_name_run() {
    let tests = "#[rustfmt::skip]\n#[test]\nfn parse() {\n    assert_eq!(calc::add(1, 2), 3);\n}\n\n\
                 macro_rules! items { ($($t:tt)*) => { $($t)* } }\n\nmod parse {\n    items! {\n        #[test]\n        \
                 fn other() {\n            assert_eq!(calc::sub(3, 1), 2);\n        }\n    }\n}\n";
    let fixed = fixed_rs();
    let repo = Repo::calc_package(&[("src/lib.rs", LIB_RS)], &[("src/lib.rs", &fixed), ("tests/calc.rs", tests)]);
    assert_eq!(judge(&repo, &[], None).found, [misses("tests/calc.rs", 3, "parse", "`src/lib.rs`")]);
}

#[test]
fn a_rust_test_beside_a_module_of_its_name_reaches_the_changed_procedural_macro_that_writes_it() {
    // The macro runs while the test is compiled, which the listing of the built tests does first.
    let manifest = "[package]\nname = \"calc\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[lib]\nproc-macro = true\n";
    let one = "use proc_macro::TokenStream;\n\n#[proc_macro_attribute]\n\
               pub fn one(_: TokenStream, _: TokenStream) -> TokenStream {\n    \
               \"mod adds { #[test] fn case_1() { assert_eq!(1 + 1, 2); } }\".parse().unwrap()\n}\n";
    let tests = "#[calc::one]\n#[test]\nfn adds() {}\n\n#[cfg(windows)]\nmod adds {}\n";
    let changed = one.replace("1 + 1, 2", "1 + 2, 3");
    let repo = Repo::calc_package(
        &[("Cargo.toml", manifest), ("src/lib.rs", one)],
        &[("src/lib.rs", &changed), ("tests/calc.rs", tests)],
    );
    assert_eq!(judge(&repo, &[], None).found, []);
}

/// A repository of a package calc whose code calls a package `dep` outside the repository, and whose working tree has [`CALC_RS`]'s two tests of that code, `sub` fixed. `dep`'s build script adds a line to the file
/// `dep-builds` outside the repository, whose path is given too, each time a cargo-llvm-cov builds `dep` anew, and none
/// when another cargo does, as passes-at-base's.
fn package_with_a_dependency() -> (Repo, std::path::PathBuf) {
    let repo = Repo::calc_package(&[("src/lib.rs", LIB_RS)], &[]);
    let (dep, log) = (repo.outside.join("dep"), repo.outside.join("dep-builds"));
    let build = format!(
        "use std::io::Write;\nfn main() {{\n    println!(\"cargo:rerun-if-changed=build.rs\");\n    \
         if std::env::var_os(\"CARGO_LLVM_COV\").is_none() {{\n        return;\n    }}\n    \
         let mut log = std::fs::File::options().create(true).append(true).open({log:?}).unwrap();\n    \
         writeln!(log, \"built\").unwrap();\n}}\n"
    );
    let manifest = "[package]\nname = \"dep\"\nversion = \"0.1.0\"\nedition = \"2021\"\n";
    repo.put(dep.join("Cargo.toml"), manifest.as_bytes());
    repo.put(dep.join("build.rs"), build.as_bytes());
    repo.put(dep.join("src/lib.rs"), b"pub fn one() -> i32 {\n    1\n}\n");
    let calc = std::fs::read_to_string(repo.repo.join("Cargo.toml")).unwrap();
    repo.put("Cargo.toml", format!("{calc}\n[dependencies]\ndep = {{ path = {dep:?} }}\n").as_bytes());
    repo.put(".gitignore", b"/target/\n");
    let lib = |text: &str| text.replacen("    a + b", "    a + b * dep::one()", 1);
    repo.commit(&[("src/lib.rs", lib(LIB_RS).as_bytes())], "dep");
    repo.put("src/lib.rs", lib(&fixed_rs()).as_bytes());
    repo.put("tests/calc.rs", CALC_RS.as_bytes());
    (repo, log)
}

/// Runs the tests of `repo`'s working tree under cargo-llvm-cov, as a project's test command does, leaving its
/// instrumented build in target/llvm-cov-target.
fn build_instrumented(repo: &Repo) {
    let mut command = Command::new("cargo");
    command.current_dir(&repo.repo).args(["llvm-cov", "nextest", "--workspace", "--ignore-run-fail", "--lcov"]);
    command.arg("--output-path").arg(repo.outside.join("tree.lcov"));
    // What a cargo-llvm-cov and a nextest that run this test set for it is not the scratch project's.
    for (name, _) in std::env::vars_os() {
        let shown = name.to_string_lossy();
        if shown.contains("LLVM_COV") || shown.starts_with("NEXTEST") || shown == "LLVM_PROFILE_FILE" {
            command.env_remove(&name);
        }
    }
    if std::env::var_os("__CARGO_LLVM_COV_RUSTC_WRAPPER").is_some() {
        command.env_remove("RUSTC_WRAPPER");
    }
    let done = command.output().unwrap();
    assert!(done.status.success(), "{}", String::from_utf8_lossy(&done.stderr));
}

/// Every file and directory below `dir`, by path, with its size and the time it was last modified.
fn listing(dir: &Path) -> std::collections::BTreeMap<std::path::PathBuf, (u64, std::time::SystemTime)> {
    let mut out = std::collections::BTreeMap::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        let meta = path.symlink_metadata().unwrap();
        out.insert(path.clone(), (meta.len(), meta.modified().unwrap()));
        if meta.is_dir() {
            out.extend(listing(&path));
        }
    }
    out
}

#[test]
fn the_rust_runs_take_the_dependencies_from_the_tree_s_instrumented_build_and_leave_it_as_it_was() {
    let (repo, log) = package_with_a_dependency();
    let builds = || std::fs::read_to_string(&log).unwrap_or_default().lines().count();
    let without = judge(&repo, &[], None).found;
    assert_eq!(without, [misses("tests/calc.rs", 2, "adds", "`src/lib.rs`")]);
    assert_eq!(builds(), 1);
    build_instrumented(&repo);
    assert_eq!(builds(), 2);
    let before = listing(&repo.repo.join("target"));
    assert_eq!(judge(&repo, &[], None).found, without);
    assert_eq!(builds(), 2, "the dependency was compiled again");
    assert_eq!(listing(&repo.repo.join("target")), before);
}

#[test]
fn a_rust_test_is_not_credited_with_what_it_ran_in_the_tree_s_older_build() {
    let (repo, _) = package_with_a_dependency();
    // The build's `adds` runs the changed line, and the working tree's no longer does.
    repo.put("tests/calc.rs", CALC_RS.replace("calc::add(1, 2)", "calc::sub(5, 2)").as_bytes());
    build_instrumented(&repo);
    repo.put("tests/calc.rs", CALC_RS.as_bytes());
    assert_eq!(judge(&repo, &[], None).found, [misses("tests/calc.rs", 2, "adds", "`src/lib.rs`")]);
}

#[test]
fn a_rust_test_is_not_credited_with_what_another_package_s_test_of_its_name_runs() {
    let member = |name: &str| format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n");
    let (calc, other) =
        (member("calc"), format!("{}\n[dependencies]\ncalc = {{ path = \"../calc\" }}\n", member("other")));
    let repo = Repo::with(&[
        ("gate.toml", b"[linters]\nclippy = []\n"),
        ("Cargo.toml", b"[workspace]\nmembers = [\"calc\", \"other\"]\nresolver = \"2\"\n"),
        ("calc/Cargo.toml", calc.as_bytes()),
        ("calc/src/lib.rs", LIB_RS.as_bytes()),
        ("other/Cargo.toml", other.as_bytes()),
        ("other/src/lib.rs", b""),
        ("other/tests/calc.rs", CALC_RS.replace("calc::add(1, 2)", "calc::sub(5, 2)").as_bytes()),
    ]);
    repo.put("calc/src/lib.rs", fixed_rs().as_bytes());
    repo.put("calc/tests/calc.rs", CALC_RS.as_bytes());
    assert_eq!(judge(&repo, &[], None).found, [misses("calc/tests/calc.rs", 2, "adds", "`calc/src/lib.rs`")]);
}

/// Asserts that a changed unit test and a changed integration test of the package `a`, each calling the function `f`
/// the change edits, which `a` has only without its feature `x`, off by default, are both judged and found to run the
/// change, in a workspace whose other member is `b`, with `b_manifest` after the head of its Cargo.toml, `b_lib` as its
/// library and a tests/t.rs, as `a` has.
fn assert_b_changes_nothing_for_a(b_manifest: &str, b_lib: &str) {
    let head = |name: &str| format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n");
    let lib = |by: u32| {
        format!(
            "#[cfg(not(feature = \"x\"))]\npub fn f() -> u32 {{\n    {by}\n}}\n#[cfg(feature = \"x\")]\npub fn f() -> u32 \
             {{\n    2\n}}\n"
        )
    };
    let repo = Repo::with(&[
        ("gate.toml", b"[linters]\nclippy = []\n"),
        ("Cargo.toml", b"[workspace]\nmembers = [\"a\", \"b\"]\nresolver = \"2\"\n"),
        ("a/Cargo.toml", format!("{}\n[features]\nx = []\n", head("a")).as_bytes()),
        ("a/src/lib.rs", lib(1).as_bytes()),
        ("b/Cargo.toml", format!("{}{b_manifest}", head("b")).as_bytes()),
        ("b/src/lib.rs", b_lib.as_bytes()),
        ("b/tests/t.rs", b""),
    ]);
    let unit =
        "\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn unit() {\n        assert_eq!(super::f(), 2);\n    }\n}\n";
    repo.put("a/src/lib.rs", format!("{}{unit}", lib(2)).as_bytes());
    repo.put("a/tests/t.rs", b"#[test]\nfn whole() {\n    assert_eq!(a::f(), 2);\n}\n");
    assert_eq!(judge(&repo, &[], None).found, []);
}

#[test]
fn a_rust_test_runs_without_the_features_another_member_asks_of_its_package() {
    assert_b_changes_nothing_for_a("\n[dependencies]\na = { path = \"../a\", features = [\"x\"] }\n", "");
}

#[test]
fn a_rust_test_is_judged_beside_a_member_whose_target_of_its_name_cargo_would_not_build() {
    assert_b_changes_nothing_for_a("\n[features]\nx = []\n\n[[test]]\nname = \"t\"\nrequired-features = [\"x\"]\n", "");
}

#[test]
fn a_rust_test_is_judged_beside_a_member_that_does_not_compile() {
    assert_b_changes_nothing_for_a("", "compile_error!(\"not on this host\");\n");
}
