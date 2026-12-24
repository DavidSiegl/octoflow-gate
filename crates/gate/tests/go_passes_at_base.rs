//! The passes-at-base check over a real git repository's Go module, its changed tests run with the real go test in a
//! copy of the base, through the `gate` binary and its quality.json. golangci-lint is off, which would build the module
//! once more.

use common::Repo;

mod common;

/// Abs, wrong at the base for a negative number.
const ABS: &str = "package calc\n\n// Abs is a's absolute value.\nfunc Abs(a int) int {\n\treturn a\n}\n";

/// Abs, right.
const FIXED: &str = "package calc\n\n// Abs is a's absolute value.\nfunc Abs(a int) int {\n\tif a < 0 {\n\
                     \t\treturn -a\n\t}\n\treturn a\n}\n";

/// A test of Abs that passes at the base, its func on line 5, and one that fails there, on line 11.
const ABS_TESTS: &str = "package calc\n\nimport \"testing\"\n\nfunc TestAbsPositive(t *testing.T) {\n\
                         \tif Abs(3) != 3 {\n\t\tt.Fatal(\"wrong\")\n\t}\n}\n\n\
                         func TestAbsNegative(t *testing.T) {\n\tif Abs(-3) != 3 {\n\t\tt.Fatal(\"wrong\")\n\t}\n}\n";

/// A repository whose base holds the module example.com/calc at the top, its package calc, with [`ABS`], in `dir`, a
/// directory with a slash or the top when empty.
fn repo(dir: &str) -> Repo {
    let files = [
        ("gate.toml".to_string(), "[linters]\ngolangci-lint = []\n".to_string()),
        ("go.mod".to_string(), "module example.com/calc\n\ngo 1.22\n".to_string()),
        (format!("{dir}calc.go"), ABS.to_string()),
    ];
    let files: Vec<(&str, &[u8])> = files.iter().map(|(p, t)| (p.as_str(), t.as_bytes())).collect();
    Repo::with(&files)
}

/// A finding of the check: its path, line, own rule without the check's name, and message.
type Found = (Option<String>, Option<u32>, String, String);

/// The check's findings on the change from HEAD to the working tree of `repo`, every file in it tracked, with
/// `--base-run-budget` `budget` seconds, the default when None.
fn findings_within(repo: &Repo, budget: Option<u64>) -> Vec<Found> {
    repo.git(&["add", "-A"]);
    let json = repo.outside.join("quality.json");
    let mut command = repo.every_check_command("HEAD");
    command.arg("--json").arg(&json);
    if let Some(budget) = budget {
        command.args(["--base-run-budget", &budget.to_string()]);
    }
    let done = command.output().unwrap();
    assert!(matches!(done.status.code(), Some(0 | 1)), "{}", String::from_utf8_lossy(&done.stderr));
    let report: serde_json::Value = serde_json::from_slice(&std::fs::read(&json).unwrap()).unwrap();
    let mut out = vec![];
    for f in report["findings"].as_array().unwrap() {
        let Some(rule) = f["rule"].as_str().unwrap().strip_prefix("passes-at-base ") else { continue };
        let path = f["path"].as_str().map(String::from);
        let line = f["line"].as_u64().map(|n| u32::try_from(n).unwrap());
        out.push((path, line, rule.to_string(), f["message"].as_str().unwrap().to_string()));
    }
    out
}

/// The check's findings on the change from HEAD to the working tree of `repo` with the default budget.
fn findings(repo: &Repo) -> Vec<Found> {
    findings_within(repo, None)
}

#[test]
fn a_go_test_that_passes_at_the_base_is_found_and_one_that_needs_the_change_is_not() {
    let repo = repo("sub/");
    repo.put("sub/calc.go", FIXED.as_bytes());
    repo.put("sub/calc_test.go", ABS_TESTS.as_bytes());
    let found = findings(&repo);
    let message = "`TestAbsPositive` passes without the change, so it does not test it.";
    assert_eq!(
        found,
        [(Some("sub/calc_test.go".into()), Some(5), "passes-at-base".into(), message.into())],
        "{found:?}"
    );
}

#[test]
fn go_tests_that_do_not_build_at_the_base_need_the_change() {
    let repo = repo("");
    let double = "\n// Double is twice a.\nfunc Double(a int) int {\n\treturn 2 * a\n}\n";
    repo.put("calc.go", format!("{ABS}{double}").as_bytes());
    let tests = "package calc\n\nimport \"testing\"\n\nfunc TestDouble(t *testing.T) {\n\tif Double(2) != 4 {\n\
                 \t\tt.Fatal(\"wrong\")\n\t}\n}\n\nfunc TestAbs(t *testing.T) {\n\tif Abs(3) != 3 {\n\
                 \t\tt.Fatal(\"wrong\")\n\t}\n}\n";
    repo.put("calc_test.go", tests.as_bytes());
    assert_eq!(findings(&repo), []);
}

/// go before 1.24 marks a package whose tests do not build only in the package's output, with no `FailedBuild`: an
/// output event when they do not compile, and a plain line, outside the JSON, when an import cannot be found.
#[test]
fn go_tests_that_do_not_build_at_the_base_under_go_1_23_need_the_change() {
    let not_compiled = r#"printf '%s\n' '{"Action":"start","Package":"example.com/calc"}' \
        '{"Action":"output","Package":"example.com/calc","Output":"FAIL\texample.com/calc [build failed]\n"}' \
        '{"Action":"fail","Package":"example.com/calc","Elapsed":0}'
echo '# example.com/calc [example.com/calc.test]' >&2
exit 1"#;
    let not_found = r#"printf 'FAIL\texample.com/calc [setup failed]\n'
echo 'calc_test.go:3:8: package example.com/calc/helper is not in std' >&2
exit 1"#;
    for go_1_23 in [not_compiled, not_found] {
        let repo = repo("");
        repo.put("calc.go", FIXED.as_bytes());
        repo.put("calc_test.go", ABS_TESTS.as_bytes());
        let bin = repo.stub("go", go_1_23);
        repo.git(&["add", "-A"]);
        let json = repo.outside.join("quality.json");
        let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
        let done = repo.every_check_command("HEAD").env("PATH", path).arg("--json").arg(&json).output().unwrap();
        assert!(matches!(done.status.code(), Some(0 | 1)), "{}", String::from_utf8_lossy(&done.stderr));
        let report: serde_json::Value = serde_json::from_slice(&std::fs::read(&json).unwrap()).unwrap();
        let found: Vec<&serde_json::Value> = report["findings"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|f| f["rule"].as_str().unwrap().starts_with("passes-at-base "))
            .collect();
        assert_eq!(found, Vec::<&serde_json::Value>::new(), "{go_1_23}");
    }
}

#[test]
fn a_change_to_go_tests_alone_runs_nothing_at_the_base() {
    let repo = repo("");
    repo.put("calc_test.go", ABS_TESTS.as_bytes());
    assert_eq!(findings(&repo), []);
}

#[test]
fn a_python_file_under_testdata_is_the_working_tree_s_when_no_python_test_runs_at_the_base() {
    let repo = repo("");
    // Python, read as Python code under test elsewhere, but here an input of a Go test, and no Python test changes.
    let settings = "[linters]\ngolangci-lint = []\nruff = []\nmypy = []\n";
    repo.commit(&[("gate.toml", settings.as_bytes()), ("testdata/case.py", b"x = 1\n")], "a Python input");
    repo.put("calc.go", FIXED.as_bytes());
    repo.put("testdata/case.py", b"x = 2\n");
    let test = "package calc\n\nimport (\n\t\"os\"\n\t\"testing\"\n)\n\nfunc TestCase(t *testing.T) {\n\
                \tb, err := os.ReadFile(\"testdata/case.py\")\n\
                \tif err != nil || string(b) != \"x = 2\\n\" || Abs(3) != 3 {\n\t\tt.Fatal(\"wrong\")\n\t}\n}\n";
    repo.put("calc_test.go", test.as_bytes());
    let found = findings(&repo);
    let message = "`TestCase` passes without the change, so it does not test it.";
    assert_eq!(found, [(Some("calc_test.go".into()), Some(8), "passes-at-base".into(), message.into())], "{found:?}");
}

#[test]
fn go_code_that_goes_with_the_tests_is_the_working_tree_s_at_the_base() {
    let repo = repo("");
    // testutil is Go code, which `test-files.support` places with the tests, and the changed test needs its Three.
    let settings = "[linters]\ngolangci-lint = []\n\n[test-files]\nsupport = [\"testutil/**\"]\n";
    let helper = "package testutil\n\n// Two is 2.\nfunc Two() int {\n\treturn 2\n}\n";
    repo.commit(&[("gate.toml", settings.as_bytes()), ("testutil/util.go", helper.as_bytes())], "a test helper");
    repo.put("calc.go", FIXED.as_bytes());
    let three = "\n// Three is 3.\nfunc Three() int {\n\treturn 3\n}\n";
    repo.put("testutil/util.go", format!("{helper}{three}").as_bytes());
    let test = "package calc\n\nimport (\n\t\"testing\"\n\n\t\"example.com/calc/testutil\"\n)\n\n\
                func TestThree(t *testing.T) {\n\tif Abs(testutil.Three()) != 3 {\n\t\tt.Fatal(\"wrong\")\n\t}\n}\n";
    repo.put("calc_test.go", test.as_bytes());
    let found = findings(&repo);
    let message = "`TestThree` passes without the change, so it does not test it.";
    assert_eq!(found, [(Some("calc_test.go".into()), Some(9), "passes-at-base".into(), message.into())], "{found:?}");
}

/// The test sleeps at the base alone, where Abs(-1) is -1, so that flaky-tests' reruns of it in the working tree are
/// quick.
#[test]
fn a_go_test_run_the_budget_stops_is_a_finding_and_judges_nothing() {
    let repo = repo("");
    repo.put("calc.go", FIXED.as_bytes());
    let slow = "package calc\n\nimport (\n\t\"testing\"\n\t\"time\"\n)\n\nfunc TestAbsSlowly(t *testing.T) {\n\
                \tif Abs(-1) == -1 {\n\t\ttime.Sleep(120 * time.Second)\n\t}\n}\n";
    repo.put("calc_test.go", slow.as_bytes());
    // Readying Go's run takes from the budget: at a load average of 25 to 28 (2026-12-04) it took 1.45 seconds of a
    // 2-second one, leaving Go's run less than the 1 second asserted below. The test sleeps past the budget, so the
    // stop ends it.
    let found = findings_within(&repo, Some(20));
    let message = "go test was stopped at 20 seconds (`--base-run-budget`) while it ran the changed tests of the \
                   package at the top level, so none of them was judged.";
    assert_eq!(found, [(None, None, "budget-reached".into(), message.into())], "{found:?}");
    // quality.json's timings say the same: the budget given, reached, and Go's run timed.
    let report: serde_json::Value =
        serde_json::from_slice(&std::fs::read(repo.outside.join("quality.json")).unwrap()).unwrap();
    let steps = report["timings"]["steps"].as_array().unwrap();
    let step = steps.iter().find(|s| s["name"] == "passes-at-base").unwrap();
    assert_eq!((&step["budget"]["seconds"], &step["budget"]["reached"]), (&20.into(), &true.into()), "{step}");
    assert!(step["budget"]["languages"]["go"].as_f64().unwrap() >= 1.0, "{step}");
}
