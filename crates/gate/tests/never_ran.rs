//! The never-ran check over real git repositories whose tests a gate.toml `[[test]]` command runs with the real
//! runner, pytest (common::python), cargo-nextest and gotestsum, through the `gate` binary and its quality.json.

use common::Repo;

mod common;

/// A finding of the check: its path ("" for none), line (0 for none), own rule without the check's name, and severity.
type Found = (String, u32, String, String);

/// The check's findings on the change from HEAD to the working tree of `repo`, every file in it tracked, in the
/// order quality.json lists them, and their messages joined, for a failed assertion to show.
fn findings(repo: &Repo) -> (Vec<Found>, String) {
    findings_given(repo, &[])
}

/// [`findings`], the gate given `args` too.
fn findings_given(repo: &Repo, args: &[&str]) -> (Vec<Found>, String) {
    findings_in(&report_given(repo, args))
}

/// The gate's quality.json on the change from HEAD to the working tree of `repo`, every file in it tracked, the gate
/// given `args` too.
fn report_given(repo: &Repo, args: &[&str]) -> serde_json::Value {
    repo.git(&["add", "-A"]);
    let json = repo.outside.join("quality.json");
    let mut command = repo.gate_command("HEAD");
    command.arg("--json").arg(&json).args(["--mutation-budget", "1", "--base-run-budget", "1"]).args(args);
    // cargo-nextest gives the tests it runs a library path that a gate started elsewhere does not have.
    command.env("CARGO_NET_OFFLINE", "true").env_remove("LD_LIBRARY_PATH");
    let done = command.output().unwrap();
    assert!(matches!(done.status.code(), Some(0 | 1)), "{}", String::from_utf8_lossy(&done.stderr));
    serde_json::from_slice(&std::fs::read(&json).unwrap()).unwrap()
}

/// The check's findings in `report`, a quality.json, as [`findings`] gives them.
fn findings_in(report: &serde_json::Value) -> (Vec<Found>, String) {
    let (mut out, mut said) = (vec![], String::new());
    for f in report["findings"].as_array().unwrap() {
        let Some(rule) = f["rule"].as_str().unwrap().strip_prefix("never-ran ") else { continue };
        let line = u32::try_from(f["line"].as_u64().unwrap_or(0)).unwrap();
        out.push((f["path"].as_str().unwrap_or("").into(), line, rule.into(), f["severity"].as_str().unwrap().into()));
        said.push_str(&format!("{}\n", f["message"].as_str().unwrap()));
    }
    (out, said)
}

/// A finding as [`findings`] gives it.
fn at(path: &str, line: u32, rule: &str, severity: &str) -> Found {
    (path.into(), line, rule.into(), severity.into())
}

/// The line of the first line of the working tree's `path` that opens with `start`, indentation aside.
fn line_of(repo: &Repo, path: &str, start: &str) -> u32 {
    let text = std::fs::read_to_string(repo.repo.join(path)).unwrap();
    let n = text.lines().position(|l| l.trim_start().starts_with(start)).unwrap();
    u32::try_from(n + 1).unwrap()
}

#[test]
fn python_tests_that_pytest_skips_or_never_collects_are_found() {
    let python = common::python();
    let gate_toml = format!(
        "[linters]\nruff = []\nmypy = []\n\n[[test]]\nname = \"pytest\"\ncommand = [\"{}\", \"-m\", \"pytest\", \
         \"-p\", \"no:randomly\", \"-p\", \"no:cacheprovider\", \"--junitxml=junit.xml\"]\njunit = [\"junit.xml\"]\n\
         pytest = true\n",
        python.display()
    );
    let repo = Repo::with(&[
        ("gate.toml", gate_toml.as_bytes()),
        (".gitignore", b"junit.xml\n__pycache__/\n"),
        ("pytest.ini", b"[pytest]\npythonpath = .\n"),
        ("calc.py", b"def add(a, b):\n    return a + b\n"),
        ("tests/test_calc.py", b"from calc import add\n\n\ndef test_add():\n    assert add(1, 2) == 3\n"),
    ]);
    let tests = "import pytest\n\nfrom calc import add\n\n\ndef test_add():\n    assert add(1, 2) == 3\n\n\n\
                 def test_runs():\n    assert add(2, 2) == 4\n\n\n\
                 def test_skips_at_runtime():\n    pytest.skip(\"needs a network\")\n\n\n\
                 @pytest.mark.skip(reason=\"later\")\ndef test_marked():\n    assert add(0, 0) == 0\n\n\n\
                 @pytest.mark.parametrize(\"n\", [1, pytest.param(2, marks=pytest.mark.skip)])\n\
                 def test_some_cases_run(n):\n    assert add(n, 0) == n\n\n\n\
                 class TestGroup:\n    def test_in_class(self):\n        assert add(1, 1) == 2\n";
    repo.put("tests/test_calc.py", tests.as_bytes());
    // pytest collects test_*.py and *_test.py, so not this file, which gate.toml's test files take in.
    repo.put("tests/check_calc.py", b"from calc import add\n\n\ndef test_unseen():\n    assert add(1, 2) == 3\n");
    // A skip in a helper turns off only the tests that call it, so not the file's.
    let helper = "import pytest\n\n\ndef needs_network():\n    pytest.skip(\"no network\")\n\n\n\
                  def test_offline():\n    assert True\n";
    repo.put("tests/check_net.py", helper.as_bytes());
    let (found, said) = findings(&repo);
    let calc = "tests/test_calc.py";
    assert_eq!(
        found,
        [
            at("tests/check_calc.py", 4, "unreported", "error"),
            at("tests/check_net.py", line_of(&repo, "tests/check_net.py", "def test_offline"), "unreported", "error"),
            at(calc, line_of(&repo, calc, "def test_skips_at_runtime"), "skipped", "warning"),
            at(calc, line_of(&repo, calc, "def test_marked"), "skipped", "warning"),
        ],
        "{said}"
    );
    assert!(said.contains("`test_skips_at_runtime` ran skipped (needs a network), so it judged nothing."), "{said}");
    assert!(said.contains("No JUnit report the gate read lists `test_unseen`, so it never ran"), "{said}");
}

#[test]
fn rust_tests_of_undeclared_modules_and_unbuilt_targets_are_found() {
    let nextest = b"[profile.default.junit]\npath = \"junit.xml\"\n";
    let gate_toml = b"[[test]]\nname = \"nextest\"\ncommand = [\"cargo\", \"nextest\", \"run\", \"--no-fail-fast\"]\n\
                      junit = [\"target/nextest/default/junit.xml\"]\n";
    let manifest = "[package]\nname = \"calc\"\nversion = \"0.1.0\"\nedition = \"2021\"\nautotests = false\n\n\
                    [[test]]\nname = \"built\"\npath = \"tests/built.rs\"\n";
    let lib = "pub fn add(a: i32, b: i32) -> i32 {\n    a + b\n}\n";
    let repo = Repo::with(&[
        ("gate.toml", gate_toml),
        (".config/nextest.toml", nextest),
        (".gitignore", b"target/\n"),
        ("Cargo.toml", manifest.as_bytes()),
        ("src/lib.rs", lib.as_bytes()),
        ("tests/built.rs", b"#[test]\nfn adds() {\n    assert_eq!(calc::add(1, 2), 3);\n}\n"),
    ]);
    let tests = "\n#[cfg(test)]\nmod tests {\n    use super::*;\n\n    #[test]\n    fn runs() {\n        \
                 assert_eq!(add(2, 2), 4);\n    }\n\n    #[test]\n    #[ignore]\n    fn ignored() {\n        \
                 assert_eq!(add(0, 0), 0);\n    }\n}\n";
    repo.put("src/lib.rs", format!("{lib}{tests}").as_bytes());
    repo.put(
        "tests/built.rs",
        b"#[test]\nfn adds() {\n    assert_eq!(calc::add(1, 2), 3);\n}\n\n#[test]\nfn adds_more() {\n    \
          assert_eq!(calc::add(2, 2), 4);\n}\n",
    );
    // No [[test]] builds this file, and no `mod` takes in the next.
    repo.put("tests/unbuilt.rs", b"#[test]\nfn never() {\n    assert_eq!(calc::add(1, 2), 3);\n}\n");
    repo.put(
        "src/orphan.rs",
        b"#[cfg(test)]\nmod tests {\n    #[test]\n    fn lost() {\n        assert!(1 < 2);\n    }\n}\n",
    );
    let (found, said) = findings(&repo);
    assert_eq!(
        found,
        [
            at("src/orphan.rs", 4, "unreported", "error"),
            at("tests/unbuilt.rs", 2, "unreported", "error"),
            at("src/lib.rs", line_of(&repo, "src/lib.rs", "fn ignored"), "skipped", "warning"),
        ],
        "{said}"
    );
    let ignore = line_of(&repo, "src/lib.rs", "#[ignore]");
    let message = format!("No JUnit report lists `tests::ignored`, which the skip on line {ignore} turns off");
    assert!(said.contains(&message), "{said}");
}

#[test]
fn go_tests_that_skip_never_build_or_are_not_tests_are_found() {
    let gate_toml = b"[linters]\ngolangci-lint = []\n\n[[test]]\nname = \"go\"\n\
                      command = [\"gotestsum\", \"--junitfile\", \"junit.xml\", \"--\", \"./...\"]\n\
                      junit = [\"junit.xml\"]\n";
    let calc = "package calc\n\n// Add adds.\nfunc Add(a, b int) int {\n\treturn a + b\n}\n";
    let test = "package calc\n\nimport \"testing\"\n\nfunc TestAdd(t *testing.T) {\n\tif Add(1, 2) != 3 {\n\
                \t\tt.Fatal(\"1 + 2 is not 3\")\n\t}\n}\n";
    let repo = Repo::with(&[
        ("gate.toml", gate_toml),
        (".gitignore", b"junit.xml\n"),
        ("go.mod", b"module example.com/calc\n\ngo 1.22\n"),
        ("sub/calc.go", calc.as_bytes()),
        ("sub/calc_test.go", test.as_bytes()),
    ]);
    let more = "\nfunc TestRuns(t *testing.T) {\n\tif Add(2, 2) != 4 {\n\t\tt.Fatal(\"2 + 2 is not 4\")\n\t}\n}\n\n\
                func TestSkips(t *testing.T) {\n\tt.Skip(\"later\")\n}\n\n\
                func TestSubtests(t *testing.T) {\n\tt.Run(\"one\", func(t *testing.T) {\n\t\tif Add(1, 0) != 1 {\n\
                \t\t\tt.Fatal(\"1 + 0 is not 1\")\n\t\t}\n\t})\n\tt.Run(\"two\", func(t *testing.T) {\n\
                \t\tt.Skip(\"later\")\n\t})\n}\n";
    repo.put("sub/calc_test.go", format!("{test}{more}").as_bytes());
    let windows = "package calc\n\nimport \"testing\"\n\nfunc TestOnWindows(t *testing.T) {\n\tif Add(1, 1) != 2 {\n\
                   \t\tt.Fatal(\"1 + 1 is not 2\")\n\t}\n}\n";
    repo.put("sub/calc_windows_test.go", windows.as_bytes());
    // go test runs TestMain as the package's entry point, not as a test.
    let main = "package calc\n\nimport (\n\t\"os\"\n\t\"testing\"\n)\n\n\
                func TestMain(m *testing.M) {\n\tos.Exit(m.Run())\n}\n";
    repo.put("sub/main_test.go", main.as_bytes());
    // In a package of its own: go vet, which go test runs, fails the build of a package that holds it.
    let not_a_test = "package other\n\nimport \"testing\"\n\nfunc TestNotATest(t testing.T) {\n\t_ = t\n}\n";
    repo.put("other/other_test.go", not_a_test.as_bytes());
    let (found, said) = findings(&repo);
    let path = "sub/calc_test.go";
    assert_eq!(
        found,
        [
            at("other/other_test.go", 5, "unreported", "error"),
            at(path, line_of(&repo, path, "func TestSkips"), "skipped", "warning"),
            at("sub/calc_windows_test.go", 5, "skipped", "warning"),
        ],
        "{said}"
    );
    assert!(said.contains("`TestSkips` ran skipped (calc_test.go:"), "{said}");
    assert!(said.contains("which its name's `_windows_test.go` turns off"), "{said}");
}

/// A repository of a Python module and a Go module with a module nested in it, changed by a test file pytest does
/// not collect and a Go test, and a JUnit report `junit.xml` outside it that holds `cases`, one `classname.name` per
/// line.
fn mixed_repo(cases: &str) -> Repo {
    let repo = Repo::with(&[
        ("gate.toml", b"[linters]\nruff = []\nmypy = []\ngolangci-lint = []\n"),
        ("calc.py", b"def add(a, b):\n    return a + b\n"),
        ("tests/test_calc.py", b"def test_add():\n    assert True\n"),
        ("go.mod", b"module example.com/calc\n\ngo 1.22\n"),
        ("sub/calc.go", b"package calc\n"),
        ("tools/x.y/go.mod", b"module example.com/calc/tools/x.y\n\ngo 1.22\n"),
        ("tools/x.y/tool.go", b"package tool\n"),
    ]);
    repo.put("tests/check_calc.py", b"from calc import add\n\n\ndef test_unseen():\n    assert add(1, 2) == 3\n");
    repo.put(
        "sub/calc_test.go",
        b"package calc\n\nimport \"testing\"\n\nfunc TestUnseen(t *testing.T) {\n\tt.Log(1)\n}\n",
    );
    write_report(&repo, cases.lines());
    repo
}

/// Writes the JUnit report `junit.xml` outside `repo`, holding `cases`, `classname.name` each, and returns its path.
fn write_report<'c>(repo: &Repo, cases: impl Iterator<Item = &'c str>) -> std::path::PathBuf {
    let cases: String = cases
        .map(|case| {
            let (class, name) = case.rsplit_once('.').unwrap();
            format!("<testcase classname=\"{class}\" name=\"{name}\"/>")
        })
        .collect();
    let report = repo.outside.join("junit.xml");
    std::fs::write(&report, format!("<testsuites><testsuite>{cases}</testsuite></testsuites>")).unwrap();
    report
}

/// The findings on the change of `Repo::calc_package(files, changed)`, judged by a JUnit report of `cases`,
/// cargo-nextest's `binary.path` each.
fn rust_findings(files: &[(&str, &str)], changed: &[(&str, &str)], cases: &[&str]) -> (Vec<Found>, String) {
    let repo = Repo::calc_package(files, changed);
    let report = write_report(&repo, cases.iter().copied());
    findings_given(&repo, &["--tests", report.to_str().unwrap()])
}

#[test]
fn a_rust_test_whose_namesake_in_another_target_ran_is_unreported() {
    let adds = "#[test]\nfn adds() {\n    assert_eq!(1 + 1, 2);\n}\n";
    let lib = "pub fn add(a: i32, b: i32) -> i32 {\n    a + b\n}\n";
    let changed = [("tests/a.rs", "#[test]\nfn adds() {\n    assert_eq!(2 + 2, 4);\n}\n")];
    // As `cargo nextest run --test b` reports it.
    let files = [("src/lib.rs", lib), ("tests/a.rs", adds), ("tests/b.rs", adds)];
    let (found, said) = rust_findings(&files, &changed, &["calc::b.adds"]);
    assert_eq!(found, [at("tests/a.rs", 2, "unreported", "error")], "{said}");
}

#[test]
fn a_rust_test_in_a_file_a_macro_declares_counts_as_run_by_its_path() {
    // The module tree reads no `mod` inside a macro's arguments, so it places src/unix.rs in no target.
    let lib = "macro_rules! items {\n    ($($i:item)*) => { $($i)* };\n}\n\nitems! {\n    mod unix;\n}\n";
    let test =
        |body: &str| format!("#[cfg(test)]\nmod tests {{\n    #[test]\n    fn adds() {{\n        {body}\n    }}\n}}\n");
    let (before, after) = (test("assert!(true);"), test("assert!(1 < 2);"));
    let files = [("src/lib.rs", lib), ("src/unix.rs", before.as_str())];
    let (found, said) = rust_findings(&files, &[("src/unix.rs", after.as_str())], &["calc.unix::tests::adds"]);
    assert_eq!(found, [], "{said}");
}

#[test]
fn a_rust_test_in_a_file_a_macro_declares_ran_though_its_path_repeats_itself() {
    let lib = "on_unix! {\n    mod parse;\n}\n";
    let before = "#[cfg(test)]\nmod parse {\n    #[test]\n    fn parse() {\n        assert_eq!(1 + 1, 2);\n    }\n}\n";
    let after = before.replace("1 + 1", "2");
    let files = [("src/lib.rs", lib), ("src/parse.rs", before)];
    let (found, said) = rust_findings(&files, &[("src/parse.rs", &after)], &["calc.parse::parse::parse"]);
    assert_eq!(found, [], "{said}");
}

#[test]
fn a_rust_test_in_a_test_file_cargo_does_not_build_is_unreported() {
    let adds = "#[test]\nfn adds() {\n    assert_eq!(1 + 1, 2);\n}\n";
    let manifest = "[package]\nname = \"calc\"\nversion = \"0.1.0\"\nedition = \"2021\"\nautotests = false\n\n\
                    [[test]]\nname = \"b\"\n";
    let changed = [("tests/a.rs", "#[test]\nfn adds() {\n    assert_eq!(2 + 2, 4);\n}\n")];
    let files = [("Cargo.toml", manifest), ("src/lib.rs", ""), ("tests/a.rs", adds), ("tests/b.rs", adds)];
    // tests/a.rs is its own crate root, and no target is built from it: b's case is a namesake's.
    let (found, said) = rust_findings(&files, &changed, &["calc::b.adds"]);
    assert_eq!(found, [at("tests/a.rs", 2, "unreported", "error")], "{said}");
}

#[test]
fn a_test_file_another_declares_as_a_module_is_its_own_target_too() {
    let common = |body: &str| format!("#[test]\nfn adds() {{\n    {body}\n}}\n");
    let (before, after) = (common("assert!(true);"), common("assert!(1 < 2);"));
    let files = [("src/lib.rs", ""), ("tests/a.rs", "mod common;\n"), ("tests/common.rs", before.as_str())];
    // As `cargo nextest run --test common` reports it.
    let (found, said) = rust_findings(&files, &[("tests/common.rs", after.as_str())], &["calc::common.adds"]);
    assert_eq!(found, [], "{said}");
}

#[test]
fn a_rust_test_is_run_by_the_case_of_its_whole_path_in_its_target() {
    let test = |body: &str| {
        format!("\n#[cfg(test)]\nmod tests {{\n    #[test]\n    fn adds() {{\n        {body}\n    }}\n}}\n")
    };
    let (before, after) = (test("assert!(true);"), test("assert!(1 < 2);"));
    let (lib_before, lib_after) = (format!("mod calc;\n{before}"), format!("mod calc;\n{after}"));
    let files = [("src/lib.rs", lib_before.as_str()), ("src/calc.rs", before.as_str())];
    let changed = [("src/lib.rs", lib_after.as_str()), ("src/calc.rs", after.as_str())];
    // src/lib.rs's `tests::adds` ends src/calc.rs's `calc::tests::adds`, which did not run.
    let (found, said) = rust_findings(&files, &changed, &["calc.tests::adds"]);
    assert_eq!(found, [at("src/calc.rs", 5, "unreported", "error")], "{said}");
    let (found, said) = rust_findings(&files, &changed, &["calc.tests::adds", "calc.calc::tests::adds"]);
    assert_eq!(found, [], "{said}");
}

#[test]
fn cases_of_another_runner_or_of_a_nested_go_module_do_not_make_a_test_unreported() {
    // cargo-nextest's case of a library's top-level test, and a case of the Go module in tools/x.y/. A helper under
    // tests/, which test-files.python names by default but pytest does not collect, shares the library's name.
    let repo = mixed_repo("calc.adds\nexample.com/calc/tools/x.y.TestTool");
    repo.put("tests/calc.py", b"def helper():\n    return 1\n");
    let report = repo.outside.join("junit.xml");
    let (found, said) = findings_given(&repo, &["--tests", report.to_str().unwrap()]);
    assert_eq!(found, [], "{said}");
    // Cases their own runners give of the same projects make them unreported.
    let repo = mixed_repo("tests.test_calc.test_add\nexample.com/calc/other.TestOther");
    let report = repo.outside.join("junit.xml");
    let (found, said) = findings_given(&repo, &["--tests", report.to_str().unwrap()]);
    let unreported =
        [at("sub/calc_test.go", 5, "unreported", "error"), at("tests/check_calc.py", 4, "unreported", "error")];
    assert_eq!(found, unreported, "{said}");
}

#[test]
fn a_go_package_that_did_not_build_or_load_leaves_its_tests_unjudged() {
    let repo = Repo::with(&[
        ("gate.toml", b"[linters]\ngolangci-lint = []\n"),
        ("go.mod", b"module example.com/calc\n\ngo 1.22\n"),
        ("sub/calc.go", b"package calc\n"),
        ("setup/setup.go", b"package setup\n"),
        ("third/third.go", b"package third\n"),
    ]);
    let test = |package: &str, name: &str| {
        format!("package {package}\n\nimport \"testing\"\n\nfunc {name}(t *testing.T) {{\n\tt.Log(1)\n}}\n")
    };
    repo.put("sub/calc_test.go", test("calc", "TestUnbuilt").as_bytes());
    repo.put("setup/setup_test.go", test("setup", "TestUnloaded").as_bytes());
    repo.put("third/third_test.go", test("third", "TestUnseen").as_bytes());
    // gotestsum's cases of a package that did not build, of one an import of which could not be found (go 1.24 and
    // later), and of a package that ran, so that the module's tests are judged.
    let unbuilt = |package: &str, stage: &str| {
        format!(
            "<testcase classname=\"\" name=\"TestMain\"><failure message=\"Failed\" type=\"\">\
             FAIL&#x9;{package} [{stage} failed]&#xA;</failure></testcase>"
        )
    };
    let report = format!(
        "<testsuites><testsuite>{}{}<testcase classname=\"example.com/calc/other\" name=\"TestOther\"/>\
         </testsuite></testsuites>",
        unbuilt("example.com/calc/sub", "build"),
        unbuilt("example.com/calc/setup", "setup"),
    );
    let path = repo.outside.join("junit.xml");
    std::fs::write(&path, report).unwrap();
    let (found, said) = findings_given(&repo, &["--tests", path.to_str().unwrap()]);
    assert_eq!(found, [at("third/third_test.go", 5, "unreported", "error")], "{said}");
    // A second report, as of a command that builds `sub` with other build tags, ran another of its tests: the changed
    // one went unrun there.
    let ran = "<testsuites><testsuite><testcase classname=\"example.com/calc/sub\" name=\"TestOther\"/>\
               </testsuite></testsuites>";
    let other = repo.outside.join("other.xml");
    std::fs::write(&other, ran).unwrap();
    let (found, said) = findings_given(&repo, &["--tests", path.to_str().unwrap(), "--tests", other.to_str().unwrap()]);
    let unreported =
        [at("sub/calc_test.go", 5, "unreported", "error"), at("third/third_test.go", 5, "unreported", "error")];
    assert_eq!(found, unreported, "{said}");
}

#[test]
fn another_runner_s_case_does_not_count_as_a_run_of_an_unbuilt_go_package() {
    // Go takes a module path without a dot, whose root package's import path is then `calc`, as is the binary id
    // that opens cargo-nextest's case `calc.tests::add`.
    let repo = Repo::with(&[
        ("gate.toml", b"[linters]\ngolangci-lint = []\n"),
        ("go.mod", b"module calc\n\ngo 1.22\n"),
        ("calc.go", b"package calc\n"),
    ]);
    repo.put("calc_test.go", b"package calc\n\nimport \"testing\"\n\nfunc TestAdd(t *testing.T) {\n\tt.Log(1)\n}\n");
    let report = "<testsuites><testsuite>\
                  <testcase classname=\"\" name=\"TestMain\"><failure message=\"Failed\" type=\"\">\
                  FAIL&#x9;calc [build failed]&#xA;</failure></testcase>\
                  <testcase classname=\"calc\" name=\"tests::add\"/></testsuite></testsuites>";
    let path = repo.outside.join("junit.xml");
    std::fs::write(&path, report).unwrap();
    let (found, said) = findings_given(&repo, &["--tests", path.to_str().unwrap()]);
    assert_eq!(found, [], "{said}");
}

#[test]
fn a_command_whose_tests_were_not_judged_leaves_the_check_out() {
    let linters = "[linters]\nruff = []\nmypy = []\ngolangci-lint = []\n";
    let one = r#"[[test]]
name = "one"
command = ["sh", "-c", "printf '<testsuites><testsuite><testcase classname=\"tests.test_calc\" name=\"test_add\"/></testsuite></testsuites>' > junit.xml"]
junit = ["junit.xml"]
pytest = true
"#;
    let repo = mixed_repo("");
    repo.put(".gitignore", b"junit.xml\n");
    repo.put("gate.toml", format!("{linters}\n{one}").as_bytes());
    let (found, said) = findings(&repo);
    assert_eq!(found, [at("tests/check_calc.py", 4, "unreported", "error")], "{said}");
    // A second command that writes no report: its cases, which could be the test's, are not there to judge it by.
    let two = "[[test]]\nname = \"two\"\ncommand = [\"true\"]\njunit = [\"other.xml\"]\n";
    repo.put("gate.toml", format!("{linters}\n{one}\n{two}").as_bytes());
    let (found, said) = findings(&repo);
    assert_eq!(found, [], "{said}");
}

#[test]
fn a_skip_on_a_class_turns_off_its_own_tests_only() {
    let repo = mixed_repo("tests.test_calc.test_add");
    let tests =
        "import pytest\n\n\n@pytest.mark.skip\nclass TestOld:\n    def test_old(self):\n        assert True\n\n\n\
                 def test_new():\n    assert True\n";
    repo.put("tests/check_calc.py", tests.as_bytes());
    let report = repo.outside.join("junit.xml");
    let (found, said) = findings_given(&repo, &["--tests", report.to_str().unwrap()]);
    let path = "tests/check_calc.py";
    // The report holds no Go case, so the Go test is not judged.
    let expected = [
        at(path, line_of(&repo, path, "def test_new"), "unreported", "error"),
        at(path, line_of(&repo, path, "def test_old"), "skipped", "warning"),
    ];
    assert_eq!(found, expected, "{said}");
    let skip = line_of(&repo, path, "@pytest.mark.skip");
    assert!(said.contains(&format!("`TestOld.test_old`, which the skip on line {skip} turns off")), "{said}");
}

#[test]
fn an_xfail_or_expected_failure_turns_off_no_test_a_skip_does() {
    let repo = mixed_repo("tests.test_calc.test_add");
    let tests = "import unittest\n\nimport pytest\n\n\n@pytest.mark.xfail(reason=\"bug 12\")\ndef test_xfail():\n    \
                 assert False\n\n\n@pytest.mark.skip\ndef test_skip():\n    assert True\n\n\n\
                 @pytest.mark.xfail(raises=unittest.SkipTest)\ndef test_raises():\n    assert False\n\n\n\
                 class TestOld(unittest.TestCase):\n    @unittest.expectedFailure\n    def test_expected(self):\n        \
                 assert False\n";
    repo.put("tests/check_calc.py", tests.as_bytes());
    let report = repo.outside.join("junit.xml");
    let (found, said) = findings_given(&repo, &["--tests", report.to_str().unwrap()]);
    let path = "tests/check_calc.py";
    let expected = [
        at(path, line_of(&repo, path, "def test_xfail"), "unreported", "error"),
        at(path, line_of(&repo, path, "def test_raises"), "unreported", "error"),
        at(path, line_of(&repo, path, "def test_expected"), "unreported", "error"),
        at(path, line_of(&repo, path, "def test_skip"), "skipped", "warning"),
    ];
    assert_eq!(found, expected, "{said}");
}

#[test]
fn a_skip_on_a_class_that_holds_no_test_turns_off_no_test() {
    let repo = mixed_repo("tests.test_calc.test_add");
    let tests =
        "import pytest\n\n\n@pytest.mark.skipif(True, reason=\"db\")\nclass DbCase:\n    def connect(self):\n        \
                 return None\n\n\ndef test_new():\n    assert True\n";
    repo.put("tests/check_calc.py", tests.as_bytes());
    let report = repo.outside.join("junit.xml");
    let (found, said) = findings_given(&repo, &["--tests", report.to_str().unwrap()]);
    let path = "tests/check_calc.py";
    let expected = [at(path, line_of(&repo, path, "def test_new"), "unreported", "error")];
    assert_eq!(found, expected, "{said}");
}

#[test]
fn a_cargo_toml_that_cannot_be_parsed_leaves_its_package_unjudged() {
    let repo = mixed_repo("tests.test_calc.test_add");
    repo.put("crates/x/Cargo.toml", b"[package\n");
    repo.put("crates/x/tests/a.rs", b"#[test]\nfn adds() {\n    assert_eq!(1 + 1, 2);\n}\n");
    let report = repo.outside.join("junit.xml");
    let (found, said) = findings_given(&repo, &["--tests", report.to_str().unwrap()]);
    assert!(
        found.contains(&("crates/x/Cargo.toml".into(), 0, "not-run".into(), "warning".into())),
        "{found:?}\n{said}"
    );
    assert!(said.contains("cannot parse crates/x/Cargo.toml: "), "{said}");
}

#[test]
fn a_pytest_command_s_cases_judge_python_tests_whatever_its_files_are_named() {
    let python = common::python();
    // pytest runs only the unchanged file, so the changed one, which its python_files collects, never ran.
    let gate_toml = format!(
        "[linters]\nruff = []\nmypy = []\n\n[[test]]\nname = \"pytest\"\ncommand = [\"{}\", \"-m\", \"pytest\", \
         \"-p\", \"no:randomly\", \"-p\", \"no:cacheprovider\", \"--junitxml=junit.xml\", \"tests/check_old.py\"]\n\
         junit = [\"junit.xml\"]\npytest = true\n",
        python.display()
    );
    let repo = Repo::with(&[
        ("gate.toml", gate_toml.as_bytes()),
        (".gitignore", b"junit.xml\n__pycache__/\n"),
        ("pytest.ini", b"[pytest]\npython_files = check_*.py\n"),
        ("tests/check_old.py", b"def test_old():\n    assert True\n"),
    ]);
    repo.put("tests/check_new.py", b"def test_new():\n    assert True\n");
    let (found, said) = findings(&repo);
    assert_eq!(found, [at("tests/check_new.py", 1, "unreported", "error")], "{said}");
}

/// A repository whose gate.toml runs no linter and has one `[[test]]` command, `keys` its last lines, that writes a
/// JUnit report `junit.xml` of `cases`, `<testcase>` elements; and a `tests/calc.py` of one helper.
fn one_command_repo(cases: &str, keys: &str) -> Repo {
    let report = format!("<testsuites><testsuite>{cases}</testsuite></testsuites>").replace('"', "\\\"");
    let gate_toml = format!(
        "[linters]\nruff = []\nmypy = []\nruff-format = []\ngitleaks = []\n\n[[test]]\nname = \"tests\"\n\
         command = [\"sh\", \"-c\", \"printf '{report}' > junit.xml\"]\njunit = [\"junit.xml\"]\n{keys}"
    );
    Repo::with(&[
        ("gate.toml", gate_toml.as_bytes()),
        (".gitignore", b"junit.xml\n"),
        ("tests/calc.py", b"def helper():\n    return 1\n"),
    ])
}

/// `tests/calc.py` of [`one_command_repo`] with a test added.
const TESTED_HELPER: &[u8] = b"def helper():\n    return 1\n\n\ndef test_helper():\n    assert helper() == 1\n";

/// A report's case of the library calc's test `adds`, as nextest names it, which could be of a `calc.py` too.
const NEXTEST_CASE: &str = r#"<testcase classname="calc" name="adds"/>"#;

#[test]
fn python_tests_changed_where_no_command_is_marked_pytest_s_are_a_warning_that_names_the_key() {
    // The command's cases judge no Python test, whatever they are named; nor does a report without a case.
    for cases in [NEXTEST_CASE, ""] {
        let repo = one_command_repo(cases, "");
        repo.put("tests/calc.py", TESTED_HELPER);
        let report = report_given(&repo, &[]);
        let (found, said) = findings_in(&report);
        assert_eq!(found, [at("", 0, "not-run", "warning")], "{said}");
        assert!(said.contains("Add the key") && said.contains("`tests/calc.py`"), "{said}");
        // It is to weigh: the gate passes.
        assert_eq!(report["gate"], "OK", "{report}");
    }
}

#[test]
fn a_command_marked_pytest_s_that_names_no_junit_report_is_a_warning_that_asks_for_one() {
    // The first command's report has never-ran judge the change; the marked one writes none that could.
    let marked = "\n[[test]]\nname = \"unit\"\ncommand = [\"true\"]\npytest = true\n";
    let repo = one_command_repo(NEXTEST_CASE, marked);
    repo.put("tests/calc.py", TESTED_HELPER);
    let (found, said) = findings(&repo);
    assert_eq!(found, [at("", 0, "not-run", "warning")], "{said}");
    assert!(said.contains("`unit`") && said.contains("`junit`") && !said.contains("Add the key"), "{said}");
}

#[test]
fn no_warning_names_the_pytest_key_where_it_would_change_nothing() {
    // One command is marked, though its report holds no case.
    let marked = one_command_repo("", "pytest = true\n");
    marked.put("tests/calc.py", TESTED_HELPER);
    assert_eq!(findings(&marked).0, []);
    // The change touches a test file, but no test in it.
    let untested = one_command_repo(NEXTEST_CASE, "");
    untested.put("tests/calc.py", b"def helper():\n    return 2\n");
    assert_eq!(findings(&untested).0, []);
    // The reports `--tests` names replace the commands, and the key says nothing of them.
    let given = one_command_repo(NEXTEST_CASE, "");
    given.put("tests/calc.py", TESTED_HELPER);
    let args = one_case_report(&given, "other.thing", "adds");
    assert_eq!(findings_given(&given, &[&args[0], &args[1]]).0, []);
}

#[test]
fn a_pytest_command_s_cases_of_a_rust_or_go_path_are_not_pytest_s() {
    // A script marked pytest's writes nextest's and gotestsum's cases too, and no pytest case: the Python test is not
    // judged, as no case of pytest's says the tree's Python tests ran.
    let cases = "<testcase classname=\\\"calc::cli\\\" name=\\\"adds\\\"/>\
                 <testcase classname=\\\"example.com/calc\\\" name=\\\"TestAdd\\\"/>";
    let gate_toml = format!(
        "[linters]\nruff = []\nmypy = []\n\n[[test]]\nname = \"all\"\n\
         command = [\"sh\", \"-c\", \"printf '<testsuites><testsuite>{cases}</testsuite></testsuites>' > junit.xml\"]\n\
         junit = [\"junit.xml\"]\npytest = true\n"
    );
    let repo = Repo::with(&[("gate.toml", gate_toml.as_bytes()), (".gitignore", b"junit.xml\n")]);
    repo.put("tests/check_calc.py", b"def test_unseen():\n    assert True\n");
    let (found, said) = findings(&repo);
    assert_eq!(found, [], "{said}");
}

/// The findings on the change of a repository of `files` that adds `changed` (path, text), judged by two reports:
/// pytest's, of the case `pytest_case`, and one of `own_case`, a `<testcase>` or "", of the project's own runner. First
/// as two `[[test]]` commands write them, pytest's marked `pytest = true`, then as `--tests` names them, pytest's by its
/// suite's name.
fn findings_beside_pytest(
    files: &[(&str, &str)],
    changed: (&str, &str),
    pytest_case: &str,
    own_case: &str,
) -> [(Vec<Found>, String); 2] {
    let linters = "[linters]\nclippy = []\ngolangci-lint = []\n";
    let command = |name: &str, cases: &str| {
        let report = format!("<testsuites><testsuite>{cases}</testsuite></testsuites>").replace('"', "\\\"");
        format!(
            "\n[[test]]\nname = \"{name}\"\ncommand = [\"sh\", \"-c\", \"printf '{report}' > {name}.xml\"]\n\
             junit = [\"{name}.xml\"]\n"
        )
    };
    let repo_with = |gate_toml: String| {
        let mut all = vec![("gate.toml", gate_toml.as_bytes()), (".gitignore", &b"*.xml\ntarget/\n"[..])];
        all.extend(files.iter().map(|(path, text)| (*path, text.as_bytes())));
        let repo = Repo::with(&all);
        repo.put(changed.0, changed.1.as_bytes());
        repo
    };
    let by_commands =
        repo_with(format!("{linters}{}pytest = true\n{}", command("unit", pytest_case), command("own", own_case)));
    let by_tests = repo_with(linters.into());
    let [pytest_report, own_report] = [("pytest", pytest_case), ("calc", own_case)].map(|(suite, cases)| {
        let report = by_tests.outside.join(format!("{suite}.xml"));
        let suites = format!("<testsuites><testsuite name=\"{suite}\">{cases}</testsuite></testsuites>");
        std::fs::write(&report, suites).unwrap();
        report.to_str().unwrap().to_string()
    });
    [findings(&by_commands), findings_given(&by_tests, &["--tests", &pytest_report, "--tests", &own_report])]
}

#[test]
fn a_pytest_case_named_as_a_go_test_neither_runs_it_nor_has_its_module_judged() {
    let files = [("go.mod", "module calc\n\ngo 1.22\n"), ("calc.go", "package calc\n")];
    let test = "package calc\n\nimport \"testing\"\n\nfunc TestAdd(t *testing.T) {\n\tt.Log(1)\n}\n";
    let unreported = [at("calc_test.go", 5, "unreported", "error")];
    let same_name = r#"<testcase classname="calc" name="TestAdd"/>"#;
    let in_module = r#"<testcase classname="calc.test_x" name="test_y"/>"#;
    // Of a class of a calc.py, which opens as a Go test of the package `calc` does.
    let in_class = r#"<testcase classname="calc.TestAdd" name="test_y"/>"#;
    let other = r#"<testcase classname="calc" name="TestOther"/>"#;
    let unbuilt = "<testcase classname=\"\" name=\"TestMain\"><failure message=\"Failed\">\
                   FAIL&#x9;calc [build failed]</failure></testcase>";
    for (pytest_case, own_case, expected) in [
        (same_name, other, &unreported[..]),
        // The module's own runner ran the test.
        (in_module, same_name, &[]),
        // No case is of the module's own, so its tests are not judged.
        (in_module, "", &[]),
        (in_class, unbuilt, &[]),
    ] {
        for (found, said) in findings_beside_pytest(&files, ("calc_test.go", test), pytest_case, own_case) {
            assert_eq!(found, expected, "{pytest_case} beside {own_case}: {said}");
        }
    }
}

#[test]
fn a_go_module_named_pytest_has_its_tests_judged_by_gotestsum_s_report() {
    let repo = Repo::with(&[
        ("gate.toml", b"[linters]\ngolangci-lint = []\n"),
        (".gitignore", b"junit.xml\n"),
        ("go.mod", b"module pytest\n\ngo 1.22\n"),
        ("calc.go", b"package calc\n"),
    ]);
    let test = |name: &str| format!("func {name}(t *testing.T) {{\n\tt.Log(1)\n}}\n");
    let ran = format!("package calc\n\nimport \"testing\"\n\n{}", test("TestAdd"));
    repo.put("calc_test.go", ran.as_bytes());
    // gotestsum names the suite of the root package after it, `pytest`.
    let [flag, report] = report_of(&repo, "gotestsum".as_ref(), &["--junitfile=junit.xml", "./..."], "junit.xml");
    let (found, said) = findings_given(&repo, &[&flag, &report]);
    assert_eq!(found, [], "{said}");
    // Added after the run, so no case is the test.
    repo.put("calc_test.go", format!("{ran}\n{}", test("TestLost")).as_bytes());
    let (found, said) = findings_given(&repo, &[&flag, &report]);
    assert_eq!(found, [at("calc_test.go", 9, "unreported", "error")], "{said}");
}

#[test]
fn a_go_module_named_pytest_has_its_tests_judged_by_go_junit_report_s_report() {
    let repo = Repo::with(&[
        ("gate.toml", b"[linters]\ngolangci-lint = []\n"),
        ("go.mod", b"module pytest\n\ngo 1.22\n"),
        ("calc.go", b"package calc\n"),
    ]);
    let test = |name: &str| format!("func {name}(t *testing.T) {{\n\tt.Log(1)\n}}\n");
    let tests = format!("package calc\n\nimport \"testing\"\n\n{}\n{}", test("TestAdd"), test("TestLost"));
    repo.put("calc_test.go", tests.as_bytes());
    // go-junit-report names the host on its suites, as pytest does, and gives them no `go.version`.
    let suite = |package: &str, cases: &str| {
        format!("<testsuite name=\"{package}\" id=\"0\" hostname=\"ci\">{cases}</testsuite>")
    };
    let skipped = "<testcase name=\"TestOff\" classname=\"pytest\"><skipped message=\"off\"/></testcase>";
    let sub = suite("pytest/sub", "<testcase name=\"TestSub\" classname=\"pytest/sub\"/>");
    let report = repo.outside.join("junit.xml");
    // A test that failed ran too.
    for outcome in ["", "<failure message=\"Failed\"/>"] {
        let ran = format!("<testcase name=\"TestAdd\" classname=\"pytest\">{outcome}</testcase>");
        let root = suite("pytest", &format!("{skipped}{ran}"));
        std::fs::write(&report, format!("<testsuites>{root}{sub}</testsuites>")).unwrap();
        let (found, said) = findings_given(&repo, &["--tests", report.to_str().unwrap()]);
        assert_eq!(found, [at("calc_test.go", 9, "unreported", "error")], "{outcome}: {said}");
    }
}

#[test]
fn a_pytest_case_named_as_a_rust_test_does_not_run_it() {
    let manifest = "[package]\nname = \"calc\"\nversion = \"0.1.0\"\nedition = \"2021\"\n";
    let files = [("Cargo.toml", manifest), ("src/lib.rs", "")];
    let test = "#[cfg(test)]\n#[test]\nfn test_add() {\n    assert_eq!(1 + 2, 3);\n}\n";
    let unreported = [at("src/lib.rs", 3, "unreported", "error")];
    let same_name = r#"<testcase classname="calc" name="test_add"/>"#;
    let other = r#"<testcase classname="calc" name="other"/>"#;
    // The second is of the crate's own runner having run the test.
    for (pytest_case, own_case, expected) in [(same_name, other, &unreported[..]), (other, same_name, &[])] {
        for (found, said) in findings_beside_pytest(&files, ("src/lib.rs", test), pytest_case, own_case) {
            assert_eq!(found, expected, "{pytest_case} beside {own_case}: {said}");
        }
    }
}

/// The gate's own `GOOS`, as go names the platform the gate was built for.
fn host_goos() -> &'static str {
    match std::env::consts::OS {
        "macos" => "darwin",
        os => os,
    }
}

#[test]
fn a_go_test_is_not_judged_by_the_platform_of_a_crate_of_its_module_s_name() {
    let go_case = r#"<testcase classname="calc/other" name="TestOther"/>"#;
    let crate_cases = r#"<testcase classname="calc" name="tests::adds"/><testcase classname="calc" name="adds"/>"#;
    let commands = [(go_case, "platform = \"linux/386\""), (crate_cases, "platform = \"linux/amd64\"")];
    let repo = go_repo(&commands, &[("sub/calc_amd64_test.go", "", "TestArch")]);
    repo.put("go.mod", b"module calc\n\ngo 1.22\n");
    assert_eq!(only_rule(&repo), "skipped");
}

#[test]
fn a_crate_s_cases_named_as_go_tests_have_it_judged_where_no_go_case_could_be_so_named() {
    let test = |name: &str| format!("#[test]\nfn {name}() {{\n    assert_eq!(1 + 1, 2);\n}}\n");
    let changed = [("tests/more.rs", &test("fresh")[..])];
    let repo = Repo::calc_package(&[("src/lib.rs", ""), ("tests/it.rs", &test("TestOther"))], &changed);
    let expected = [at("tests/more.rs", 2, "unreported", "error")];
    // The binary id of a target but the library is no import path; the library's is one, but for nextest's suites.
    for (suites, class) in [("", "calc::it"), (" name=\"nextest-run\"", "calc")] {
        let case = format!("<testcase classname=\"{class}\" name=\"TestOther\"/>");
        let report = repo.outside.join("junit.xml");
        std::fs::write(&report, format!("<testsuites{suites}><testsuite>{case}</testsuite></testsuites>")).unwrap();
        let (found, said) = findings_given(&repo, &["--tests", report.to_str().unwrap()]);
        assert_eq!(found, expected, "{class}{suites}: {said}");
    }
}

#[test]
fn a_go_benchmark_s_case_has_its_module_judged() {
    let benchmark = r#"<testcase classname="example.com/calc" name="BenchmarkAdd"/>"#;
    let repo = go_repo(&[(benchmark, "")], &[("sub/calc_test.go", "", "TestNew")]);
    assert_eq!(only_rule(&repo), "unreported");
}

/// The gate's own `GOARCH`; None on an arch these tests do not map, where the gate may know no platform of its own.
fn host_goarch() -> Option<&'static str> {
    match std::env::consts::ARCH {
        "x86_64" => Some("amd64"),
        "aarch64" => Some("arm64"),
        _ => None,
    }
}

/// The case of a test of the package `other` of [`go_repo`]'s module, by which the module's other tests are judged.
const OTHER_GO_CASE: &str = r#"<testcase classname="example.com/calc/other" name="TestOther"/>"#;

/// A Go module `example.com/calc` changed by the test files `tests`, each its path, the lines above its `package`
/// clause and the name of the one test it holds. Each of `commands`, the cases of the report it writes and its further
/// gate.toml lines, is a `[[test]]` command.
fn go_repo(commands: &[(&str, &str)], tests: &[(&str, &str, &str)]) -> Repo {
    let mut gate_toml = "[linters]\ngolangci-lint = []\nclippy = []\nrustfmt = []\n".to_string();
    for (k, (cases, keys)) in commands.iter().enumerate() {
        let report = format!("<testsuites><testsuite>{cases}</testsuite></testsuites>").replace('"', "\\\"");
        gate_toml.push_str(&format!(
            "\n[[test]]\nname = \"go{k}\"\ncommand = [\"sh\", \"-c\", \"printf '{report}' > junit{k}.xml\"]\n\
             junit = [\"junit{k}.xml\"]\n{keys}\n"
        ));
    }
    let repo = Repo::with(&[
        ("gate.toml", gate_toml.as_bytes()),
        (".gitignore", b"junit*.xml\n"),
        ("go.mod", b"module example.com/calc\n\ngo 1.22\n"),
        ("sub/calc.go", b"package calc\n"),
        ("other/other.go", b"package other\n"),
    ]);
    for (path, header, name) in tests {
        let body = "(t *testing.T) {\n\tt.Log(1)\n}\n";
        repo.put(path, format!("{header}package calc\n\nimport \"testing\"\n\nfunc {name}{body}").as_bytes());
    }
    repo
}

/// [`go_repo`] of one command without further keys, whose report has [`OTHER_GO_CASE`] alone, changed by four tests of
/// `sub/` that never ran: one in a file named for the gate's own `GOOS`, one in a file named for windows, and one in a
/// file of each of them by a `//go:build` line. Returns the repository and those files, in that order.
fn go_repo_of_platform_tests() -> (Repo, [String; 4]) {
    let host = host_goos();
    let (named_here, tag_here) = (format!("sub/calc_{host}_test.go"), format!("//go:build {host}\n\n"));
    let files = [
        (&named_here[..], "", "TestHere"),
        ("sub/calc_windows_test.go", "", "TestThere"),
        ("sub/tagged_here_test.go", &tag_here[..], "TestTaggedHere"),
        ("sub/tagged_there_test.go", "//go:build windows\n\n", "TestTaggedThere"),
    ];
    (go_repo(&[(OTHER_GO_CASE, "")], &files), files.map(|(path, _, _)| path.to_string()))
}

/// The rule of the check's one finding on the change of `repo`, a [`go_repo`].
fn only_rule(repo: &Repo) -> String {
    let (found, said) = findings(repo);
    let [(_, _, rule, _)] = &found[..] else { panic!("{found:?}: {said}") };
    rule.clone()
}

#[test]
fn a_command_s_platform_key_replaces_the_gate_s_platform_for_a_go_constraint() {
    let Some(arch) = host_goarch() else { return };
    let named = format!("sub/calc_{arch}_test.go");
    let tagged = format!("//go:build {arch}\n\n");
    let own = format!("platform = \"{}/{arch}\"", host_goos());
    for test in [(&named[..], "", "TestArch"), ("sub/tagged_test.go", &tagged[..], "TestArch")] {
        for (keys, rule) in [("", "unreported"), ("platform = \"linux/386\"", "skipped"), (&own[..], "unreported")] {
            assert_eq!(only_rule(&go_repo(&[(OTHER_GO_CASE, keys)], &[test])), rule, "{test:?} under {keys:?}");
        }
    }
}

#[test]
fn a_go_test_is_turned_off_only_where_no_command_of_its_module_has_a_platform_it_is_kept_on() {
    let (on_386, on_amd64) = ("platform = \"linux/386\"", "platform = \"linux/amd64\"");
    let on_darwin = "platform = \"darwin/amd64\"";
    let nextest_case = r#"<testcase classname="calc" name="tests::adds"/>"#;
    let amd64 = ("sub/calc_amd64_test.go", "", "TestArch");
    // Its name leaves it out on darwin and its constraint on 386: no one platform keeps it on.
    let linux_amd64 = ("sub/calc_linux_test.go", "//go:build amd64\n\n", "TestArch");
    for (commands, test, rule) in [
        ([(OTHER_GO_CASE, on_386), (OTHER_GO_CASE, on_amd64)], amd64, "unreported"),
        ([(OTHER_GO_CASE, on_386), (nextest_case, on_amd64)], amd64, "skipped"),
        ([(OTHER_GO_CASE, on_386), (OTHER_GO_CASE, on_darwin)], linux_amd64, "skipped"),
        ([(OTHER_GO_CASE, on_386), (OTHER_GO_CASE, on_amd64)], linux_amd64, "unreported"),
    ] {
        assert_eq!(only_rule(&go_repo(&commands, &[test])), rule, "{test:?} under {commands:?}");
    }
}

#[test]
fn a_go_platform_constraint_the_gate_s_platform_meets_turns_off_no_test_its_own_commands_run() {
    // Where the gate knows no platform of its own, no constraint is met.
    if host_goarch().is_none() {
        return;
    }
    let (repo, [name_here, name_there, tag_here, tag_there]) = go_repo_of_platform_tests();
    let (mut found, said) = findings(&repo);
    found.sort();
    let line = |path: &str| line_of(&repo, path, "func Test");
    let mut expected = vec![
        at(&name_here, line(&name_here), "unreported", "error"),
        at(&name_there, line(&name_there), "skipped", "warning"),
        at(&tag_here, line(&tag_here), "unreported", "error"),
        at(&tag_there, line(&tag_there), "skipped", "warning"),
    ];
    expected.sort();
    assert_eq!(found, expected, "{said}");
    assert!(said.contains("which its name's `_windows_test.go` turns off"), "{said}");
    assert!(said.contains("which the platform-only cfg or build constraint on line 1 turns off"), "{said}");
}

#[test]
fn under_tests_any_go_platform_constraint_turns_a_test_off() {
    let (repo, files) = go_repo_of_platform_tests();
    let report = format!("<testsuites><testsuite>{OTHER_GO_CASE}</testsuite></testsuites>");
    let path = repo.outside.join("junit.xml");
    std::fs::write(&path, report).unwrap();
    let (found, said) = findings_given(&repo, &["--tests", path.to_str().unwrap()]);
    let mut expected: Vec<Found> =
        files.iter().map(|f| at(f, line_of(&repo, f, "func Test"), "skipped", "warning")).collect();
    expected.sort();
    assert_eq!(found, expected, "{said}");
}

#[test]
fn a_rust_platform_cfg_the_gate_s_platform_meets_turns_off_no_test_its_own_commands_run_and_under_tests_any_does() {
    let host = std::env::consts::OS;
    let other = if host == "windows" { "linux" } else { "windows" };
    // A nextest-shaped report of the library calc's test `adds`, so that calc's other tests are judged.
    let report = r#"<testsuites><testsuite><testcase classname="calc" name="adds"/></testsuite></testsuites>"#;
    let gate_toml = format!(
        "[linters]\nclippy = []\nrustfmt = []\n\n[[test]]\nname = \"nextest\"\n\
         command = [\"sh\", \"-c\", \"printf '{}' > junit.xml\"]\njunit = [\"junit.xml\"]\n",
        report.replace('"', "\\\"")
    );
    let repo = Repo::with(&[
        ("gate.toml", gate_toml.as_bytes()),
        (".gitignore", b"junit.xml\ntarget/\n"),
        ("Cargo.toml", b"[package]\nname = \"calc\"\nversion = \"0.1.0\"\nedition = \"2021\"\n"),
        ("src/lib.rs", b"pub fn add(a: i32, b: i32) -> i32 {\n    a + b\n}\n"),
    ]);
    // Each test built by a closure, so that no line of this file opens with the fixture's `#[cfg`, which a judge that
    // reads attributes off the lines, as 0.10.0 does, would take for one of this test's own.
    let test = |os: &str, name: &str, a: i32| {
        let sum = a + 2;
        let body = format!("{{\n    assert_eq!(calc::add({a}, 2), {sum});\n}}\n");
        format!("#[cfg(target_os = \"{os}\")]\n#[test]\nfn {name}() {body}")
    };
    let tests = format!("{}\n{}", test(host, "here", 1), test(other, "there", 2));
    let path = "tests/platform.rs";
    repo.put(path, tests.as_bytes());
    let (here, there) = (line_of(&repo, path, "fn here"), line_of(&repo, path, "fn there"));
    let (found, said) = findings(&repo);
    assert_eq!(found, [at(path, here, "unreported", "error"), at(path, there, "skipped", "warning")], "{said}");
    let given = repo.outside.join("junit.xml");
    std::fs::write(&given, report).unwrap();
    let (found, said) = findings_given(&repo, &["--tests", given.to_str().unwrap()]);
    assert_eq!(found, [at(path, here, "skipped", "warning"), at(path, there, "skipped", "warning")], "{said}");
}

#[test]
fn a_command_s_platform_key_replaces_the_gate_s_platform_for_a_rust_cfg() {
    let report = r#"<testsuites><testsuite><testcase classname="calc" name="adds"/></testsuite></testsuites>"#;
    // Of a Go module of the crate's name, whose platform is none of the crate's.
    let go_report = concat!(
        r#"<testsuites><testsuite><testcase classname="calc" name="TestAdd"/>"#,
        r#"<testcase classname="calc" name="BenchmarkAdd"/></testsuite></testsuites>"#
    );
    let gate_toml = |goos: &str| {
        format!(
            "[linters]\nclippy = []\nrustfmt = []\n\n[[test]]\nname = \"nextest\"\n\
             command = [\"sh\", \"-c\", \"printf '{}' > junit.xml\"]\njunit = [\"junit.xml\"]\n\
             platform = \"{goos}/amd64\"\n\n[[test]]\nname = \"go\"\n\
             command = [\"sh\", \"-c\", \"printf '{}' > junit-go.xml\"]\njunit = [\"junit-go.xml\"]\n\
             platform = \"freebsd/amd64\"\n",
            report.replace('"', "\\\""),
            go_report.replace('"', "\\\"")
        )
    };
    let repo = Repo::with(&[
        (".gitignore", b"junit*.xml\ntarget/\n"),
        ("Cargo.toml", b"[package]\nname = \"calc\"\nversion = \"0.1.0\"\nedition = \"2021\"\n"),
        ("src/lib.rs", b"pub fn add(a: i32, b: i32) -> i32 {\n    a + b\n}\n"),
    ]);
    let path = "tests/platform.rs";
    let oses = ["freebsd", "linux", "macos", "windows"];
    let tests = oses.map(|os| {
        format!("#[cfg(target_os = \"{os}\")]\n#[test]\nfn on_{os}() {{\n    assert_eq!(calc::add(1, 2), 3);\n}}\n")
    });
    repo.put(path, tests.join("\n").as_bytes());
    // GOOS values, each with the target_os of the one test it keeps on.
    for (goos, kept) in [("linux", "linux"), ("darwin", "macos"), ("windows", "windows")] {
        repo.put("gate.toml", gate_toml(goos).as_bytes());
        let (mut found, said) = findings(&repo);
        found.sort();
        let expected = oses.map(|os| {
            let (rule, severity) = if os == kept { ("unreported", "error") } else { ("skipped", "warning") };
            at(path, line_of(&repo, path, &format!("fn on_{os}")), rule, severity)
        });
        assert_eq!(found, expected, "{goos}: {said}");
    }
}

#[test]
fn a_rust_test_reported_once_per_parameter_set_ran() {
    let manifest = b"[package]\nname = \"calc\"\nversion = \"0.1.0\"\nedition = \"2021\"\n";
    let repo = Repo::with(&[("gate.toml", b"[linters]\nclippy = []\n"), ("Cargo.toml", manifest), ("src/lib.rs", b"")]);
    let tests = "#[cfg(test)]\nmod tests {\n    #[rstest::rstest]\n    #[case(1)]\n    #[tokio::test]\n    \
                 async fn adds(#[case] n: i32) {\n        assert_eq!(n + 1, 2);\n    }\n\n    #[test]\n    \
                 fn lost() {\n        assert_eq!(1 + 1, 2);\n    }\n}\n";
    repo.put("src/lib.rs", tests.as_bytes());
    let report = repo.outside.join("junit.xml");
    let cases =
        "<testsuites><testsuite><testcase classname=\"calc\" name=\"tests::adds::case_1\"/></testsuite></testsuites>";
    std::fs::write(&report, cases).unwrap();
    let (found, said) = findings_given(&repo, &["--tests", report.to_str().unwrap()]);
    assert_eq!(found, [at("src/lib.rs", line_of(&repo, "src/lib.rs", "fn lost"), "unreported", "error")], "{said}");
}

#[test]
fn a_python_test_that_runs_only_in_the_classes_that_inherit_it_ran() {
    let repo = Repo::with(&[("gate.toml", b"[linters]\nruff = []\nmypy = []\n"), ("calc.py", b"")]);
    let contract = "class TestContract:\n    def test_put(self):\n        assert self.put(1)\n\n    \
                    def test_get(self):\n        assert self.get()\n";
    repo.put("tests/contract.py", contract.as_bytes());
    let memory = b"from tests import contract\n\n\nclass TestBase(contract.TestContract):\n    pass\n\n\n\
                   class TestMemory(TestBase):\n    pass\n";
    repo.put("tests/test_memory.py", memory);
    let report = repo.outside.join("junit.xml");
    let cases = "<testsuites><testsuite><testcase classname=\"tests.test_memory.TestMemory\" name=\"test_put\"/>\
                 </testsuite></testsuites>";
    std::fs::write(&report, cases).unwrap();
    let (found, said) = findings_given(&repo, &["--tests", report.to_str().unwrap()]);
    assert_eq!(found, [at("tests/contract.py", 5, "unreported", "error")], "{said}");
}

/// A report of one passed case of `classname` and `name`, outside `repo`, and the `--tests` that names it.
fn one_case_report(repo: &Repo, classname: &str, name: &str) -> [String; 2] {
    cases_report(repo, classname, &[name])
}

/// As [`one_case_report`], of a passed case of `classname` for each of `names`.
fn cases_report(repo: &Repo, classname: &str, names: &[&str]) -> [String; 2] {
    let report = repo.outside.join("junit.xml");
    let case = |name: &&str| format!("<testcase classname=\"{classname}\" name=\"{name}\"/>");
    let cases: String = names.iter().map(case).collect();
    std::fs::write(&report, format!("<testsuites><testsuite>{cases}</testsuite></testsuites>")).unwrap();
    ["--tests".into(), report.to_str().unwrap().into()]
}

#[test]
fn a_python_test_a_subclass_overrides_did_not_run_there_or_below() {
    let repo = Repo::with(&[("gate.toml", b"[linters]\nruff = []\nmypy = []\n"), ("calc.py", b"")]);
    repo.put("tests/contract.py", b"class TestContract:\n    def test_get(self):\n        assert self.get()\n");
    let memory = b"from tests.contract import TestContract\n\n\nclass TestMemory(TestContract):\n    \
                   def test_get(self):\n        assert 1 < 2\n\n\nclass TestCache(TestMemory):\n    pass\n";
    repo.put("tests/test_memory.py", memory);
    for class in ["TestMemory", "TestCache"] {
        let [flag, report] = one_case_report(&repo, &format!("tests.test_memory.{class}"), "test_get");
        let (found, said) = findings_given(&repo, &[&flag, &report]);
        assert!(found.contains(&at("tests/contract.py", 2, "unreported", "error")), "{class}: {found:?} {said}");
    }
}

#[test]
fn a_python_test_ran_in_a_class_that_may_inherit_it() {
    let inherits = "class TestMemory(TestContract):\n    pass\n";
    let hands_on = "class TestMemory(TestContract):\n    def test_get(self):\n        super().test_get()\n";
    let names_base = "class TestMemory(TestContract):\n    def test_get(self):\n        TestContract.test_get(self)\n";
    let undecodable = format!("# -*- coding: cp1252 -*-\nEURO = '\u{80}'\n\n\n{inherits}");
    // Another class of the subclass's name, with a test of its own, says nothing of the subclass.
    let namesake = "class TestMemory:\n    def test_get(self):\n        assert 1 < 2\n";
    for (subclass, other) in [(inherits, namesake), (hands_on, ""), (names_base, ""), (&undecodable, "")] {
        let repo = Repo::with(&[("gate.toml", b"[linters]\nruff = []\nmypy = []\n"), ("calc.py", b"")]);
        repo.put("tests/a/test_x.py", other.as_bytes());
        // One byte a character, as cp1252 has it.
        repo.put("tests/b/test_y.py", &subclass.chars().map(|c| c as u8).collect::<Vec<u8>>());
        repo.put("tests/contract.py", b"class TestContract:\n    def test_get(self):\n        assert self.get()\n");
        let [flag, report] = one_case_report(&repo, "tests.b.test_y.TestMemory", "test_get");
        let (found, said) = findings_given(&repo, &[&flag, &report]);
        assert!(!found.contains(&at("tests/contract.py", 2, "unreported", "error")), "{subclass}: {found:?} {said}");
    }
}

/// The findings on a change that adds tests/other.py, whose `TestOther` has a `test_get` at line 2, and `files`, when
/// the one case reported is `test_get` of the `TestMemory` in tests/test_memory.py.
fn found_when_only_test_memory_ran(files: &[(&str, &str)]) -> (Vec<Found>, String) {
    let repo = Repo::with(&[("gate.toml", b"[linters]\nruff = []\nmypy = []\n"), ("calc.py", b"")]);
    repo.put("tests/other.py", b"class TestOther:\n    def test_get(self):\n        assert self.get()\n");
    for (path, source) in files {
        repo.put(path, source.as_bytes());
    }
    let [flag, report] = one_case_report(&repo, "tests.test_memory.TestMemory", "test_get");
    findings_given(&repo, &[&flag, &report])
}

#[test]
fn a_python_test_ran_in_a_class_that_names_its_base_by_another_name() {
    for (binding, base) in [
        ("from tests.other import TestOther as Base", "Base"),
        ("from .other import TestOther as Base", "Base"),
        ("import tests.other as o", "o.TestOther"),
        ("from tests import other as o\n\nBase = o.TestOther", "Base"),
        // pytest puts the directory of a test file with no package around it on sys.path.
        ("from other import TestOther as Base", "Base"),
    ] {
        let memory = format!("{binding}\n\n\nclass TestMemory({base}):\n    pass\n");
        let (found, said) = found_when_only_test_memory_ran(&[("tests/test_memory.py", &memory)]);
        assert_eq!(found, [], "{binding}: {said}");
    }
}

/// Asserts that tests/other.py's test ran for each of `trees`, (a name for the case, files), where the case of
/// [`found_when_only_test_memory_ran`] is its run or may be.
fn assert_ran_in_test_memory(trees: &[(&str, &[(&str, &str)])]) {
    for (shape, files) in trees {
        let (found, said) = found_when_only_test_memory_ran(files);
        assert!(!found.contains(&at("tests/other.py", 2, "unreported", "error")), "{shape}: {found:?} {said}");
    }
}

#[test]
fn a_python_test_ran_in_a_class_whose_base_is_computed() {
    assert_ran_in_test_memory(&[
        (
            "a method of the base called",
            &[(
                "tests/test_memory.py",
                "from tests.other import TestOther\n\n\nclass TestMemory(TestOther.configured('m')):\n    pass\n",
            )],
        ),
        (
            "a star import bound again",
            &[(
                "tests/test_memory.py",
                "from tests.other import *\n\nTestOther = deco(TestOther)\n\n\nclass TestMemory(TestOther):\n    pass\n",
            )],
        ),
        (
            "a factory's",
            &[(
                "tests/test_memory.py",
                "TestOther = make_base()\n\n\nclass TestMemory(TestOther):\n    pass\n",
            )],
        ),
    ]);
}

#[test]
fn a_python_test_ran_in_a_class_whose_base_is_bound_nearer_than_the_module() {
    let plain = ("tests/plain.py", "class TestOther:\n    pass\n");
    assert_ran_in_test_memory(&[
        (
            "an alias in the function",
            &[(
                "tests/test_memory.py",
                "def made():\n    from tests.other import TestOther as Base\n\n    class TestMemory(Base):\n        \
                 pass\n\n    return TestMemory\n\n\nTestMemory = made()\n",
            )],
        ),
        (
            "an import in the function over the module's",
            &[
                plain,
                (
                    "tests/test_memory.py",
                    "from tests.plain import TestOther\n\n\ndef made():\n    from tests.other import TestOther\n\n    \
                     class TestMemory(TestOther):\n        pass\n\n    return TestMemory\n\n\nTestMemory = made()\n",
                ),
            ],
        ),
    ]);
}

#[test]
fn a_python_test_ran_in_a_class_whose_base_s_module_can_be_two() {
    let class = "\n\n\nclass TestMemory(impl.TestOther):\n    pass\n";
    let plain = "class TestOther:\n    pass\n";
    let unresolved =
        format!("try:\n    import tests.fast as impl\nexcept ImportError:\n    import other as impl{class}");
    let taken = format!("if F:\n    import tests.fast as impl\nelse:\n    from tests.registry import impl{class}");
    assert_ran_in_test_memory(&[
        (
            "a helper beside the test file and one at the top",
            &[
                ("other.py", plain),
                ("tests/test_memory.py", "from other import TestOther\n\n\nclass TestMemory(TestOther):\n    pass\n"),
            ],
        ),
        ("an unresolved import beside one", &[("tests/fast.py", plain), ("tests/test_memory.py", &unresolved)]),
        (
            "a from import beside a module's",
            &[
                ("tests/fast.py", plain),
                ("tests/registry.py", "from tests import other as impl\n"),
                ("tests/test_memory.py", &taken),
            ],
        ),
    ]);
}

#[test]
fn a_python_test_ran_in_a_class_whose_base_is_reached_through_a_package() {
    let memory = |imports: &str, base: &str| format!("{imports}\n\n\nclass TestMemory({base}):\n    pass\n");
    let own = memory("import tests.util", "tests.Base");
    let submodule = memory("import tests as t\nimport tests.registry", "t.registry.Base");
    assert_ran_in_test_memory(&[
        (
            "a name of the package beside an import of its submodule",
            &[
                ("tests/__init__.py", "from .other import TestOther as Base\n"),
                ("tests/util.py", "X = 1\n"),
                ("tests/test_memory.py", &own),
            ],
        ),
        (
            "a submodule as an attribute of the package",
            &[
                ("tests/__init__.py", ""),
                ("tests/registry.py", "from tests.other import TestOther as Base\n"),
                ("tests/test_memory.py", &submodule),
            ],
        ),
    ]);
}

#[test]
fn a_python_test_did_not_run_in_a_class_whose_base_is_another_module_s() {
    for (base, plain) in [("TestPlain", "TestPlain"), ("TestOther", "TestOther")] {
        let plain = format!("class {plain}:\n    pass\n");
        for (binding, written) in [
            (format!("from tests.plain import {base} as Base"), "Base".to_string()),
            ("import tests.plain as p".to_string(), format!("p.{base}")),
        ] {
            let memory = format!("{binding}\n\n\nclass TestMemory({written}):\n    pass\n");
            let files = [("tests/plain.py", &plain[..]), ("tests/test_memory.py", &memory)];
            let (found, said) = found_when_only_test_memory_ran(&files);
            assert_eq!(found, [at("tests/other.py", 2, "unreported", "error")], "{binding}: {said}");
        }
    }
}

#[test]
fn a_python_test_ran_in_a_class_of_its_own_class_s_name_that_inherits_it() {
    let repo = Repo::with(&[("gate.toml", b"[linters]\nruff = []\nmypy = []\n"), ("calc.py", b"")]);
    repo.put("tests/contract.py", b"class TestGet:\n    def test_get(self):\n        assert self.get()\n");
    repo.put("tests/test_memory.py", b"from tests import contract\n\n\nclass TestGet(contract.TestGet):\n    pass\n");
    let [flag, report] = one_case_report(&repo, "tests.test_memory.TestGet", "test_get");
    let (found, said) = findings_given(&repo, &[&flag, &report]);
    assert_eq!(found, [], "{said}");
}

#[test]
fn a_rust_test_ran_by_the_parameter_sets_of_a_macro_the_gate_does_not_know() {
    let manifest = b"[package]\nname = \"calc\"\nversion = \"0.1.0\"\nedition = \"2021\"\n";
    for attributes in ["#[table]\n#[case(1)]\n#[test]", "#[cfg_attr(all(), test_case::test_case(1))]\n#[test]"] {
        let repo =
            Repo::with(&[("gate.toml", b"[linters]\nclippy = []\n"), ("Cargo.toml", manifest), ("src/lib.rs", b"")]);
        repo.put("tests/it.rs", format!("{attributes}\nfn adds(n: u32) {{\n    assert_eq!(n, 1);\n}}\n").as_bytes());
        let [flag, report] = one_case_report(&repo, "calc::it", "adds::case_1");
        let (found, said) = findings_given(&repo, &[&flag, &report]);
        assert_eq!(found, [], "{attributes}: {said}");
    }
}

#[test]
fn a_rust_test_ran_by_its_parameter_sets_beside_a_module_left_out() {
    let manifest = b"[package]\nname = \"calc\"\nversion = \"0.1.0\"\nedition = \"2021\"\n";
    let repo = Repo::with(&[("gate.toml", b"[linters]\nclippy = []\n"), ("Cargo.toml", manifest), ("src/lib.rs", b"")]);
    let windows = "#[test]\nfn other() {\n    assert_eq!(1 + 1, 2);\n}\n";
    repo.put("tests/adds/mod.rs", format!("#![cfg(windows)]\n\n{windows}").as_bytes());
    let test = "#[test_case(1)]\n#[test]\nfn adds(n: u32) {\n    assert_eq!(n, 1);\n}\n";
    for module in [&format!("#[cfg(windows)]\nmod adds {{\n{windows}}}\n"), "mod adds;\n"] {
        repo.put("tests/it.rs", format!("{test}\n{module}").as_bytes());
        let [flag, report] = one_case_report(&repo, "calc::it", "adds::test_case_1_1_expects");
        let (found, said) = findings_given(&repo, &[&flag, &report]);
        // The module's own test, which no case is. The crate does not compile, as test_case is not there, so names
        // alone tell, which a not-run warning says.
        assert!(
            !found.iter().any(|(path, line, rule, _)| path == "tests/it.rs" && *line == 3 && rule != "not-run"),
            "{module}: {found:?} {said}"
        );
    }
}

#[test]
fn a_rust_test_of_a_file_no_mod_declares_did_not_run_by_the_cases_of_a_module_elsewhere() {
    let manifest = b"[package]\nname = \"calc\"\nversion = \"0.1.0\"\nedition = \"2021\"\n";
    let lib = b"#[cfg(test)]\nmod tests {\n    mod parse {\n        #[test]\n        fn other() {\n            \
                assert_eq!(1 + 1, 2);\n        }\n    }\n}\n";
    let orphan = b"#[cfg(test)]\nmod tests {\n    #[test]\n    #[serial]\n    fn parse() {\n        \
                   assert_eq!(1 + 1, 2);\n    }\n}\n";
    let repo = Repo::with(&[("gate.toml", b"[linters]\nclippy = []\n"), ("Cargo.toml", manifest), ("src/lib.rs", lib)]);
    repo.put("src/orphan.rs", orphan);
    let unreported = at("src/orphan.rs", 5, "unreported", "error");
    // The module's own case is not the test's; a case below no module of the tree may be, if a macro declares the file.
    for (case, expected) in [("tests::parse::other", vec![unreported]), ("orphan::tests::parse::case_1", vec![])] {
        let [flag, report] = one_case_report(&repo, "calc", case);
        let (found, said) = findings_given(&repo, &[&flag, &report]);
        assert_eq!(found, expected, "{case}: {said}");
    }
}

#[test]
fn a_rust_test_of_a_file_a_macro_declares_ran_by_its_parameter_sets_though_a_module_left_out_has_its_path() {
    let manifest = b"[package]\nname = \"calc\"\nversion = \"0.1.0\"\nedition = \"2021\"\n";
    let lib = b"#[cfg(windows)]\n#[path = \"w.rs\"]\nmod sys;\n\non_unix! {\n    #[path = \"u.rs\"]\n    mod sys;\n}\n";
    let windows = b"#[cfg(test)]\nmod tests {\n    mod parse {}\n}\n";
    let repo = Repo::with(&[
        ("gate.toml", b"[linters]\nclippy = []\n"),
        ("Cargo.toml", manifest),
        ("src/lib.rs", lib),
        ("src/w.rs", windows),
    ]);
    let unix =
        b"#[cfg(test)]\nmod tests {\n    #[test_case::test_case(1)]\n    #[test]\n    fn parse(n: u32) {\n        \
                 assert_eq!(n, 1);\n    }\n}\n";
    repo.put("src/u.rs", unix);
    let [flag, report] = one_case_report(&repo, "calc", "sys::tests::parse::_1_expects");
    let (found, said) = findings_given(&repo, &[&flag, &report]);
    // The crate does not compile, as test_case and on_unix! are not there, so names alone tell, which the warning says.
    assert_eq!(found, [at("src/u.rs", 5, "not-run", "warning")], "{said}");
}

#[test]
fn a_manifest_that_does_not_parse_is_named_only_for_a_project_with_a_changed_test() {
    let manifest = b"[package]\nname = \"calc\"\nversion = \"0.1.0\"\nedition = \"2021\"\n";
    let repo = Repo::with(&[
        ("gate.toml", b"[linters]\nclippy = []\n"),
        ("Cargo.toml", manifest),
        ("src/lib.rs", b""),
        ("tools/b/Cargo.toml", b"[package\n"),
        ("tools/b/src/lib.rs", b""),
    ]);
    // A test of a file no `mod` declares has the gate look at every module of the tree.
    let test = b"#[cfg(test)]\nmod tests {\n    #[test]\n    fn parse() {\n        assert_eq!(1 + 1, 2);\n    }\n}\n";
    repo.put("src/orphan.rs", test);
    let [flag, report] = one_case_report(&repo, "calc", "orphan::tests::parse");
    let (found, said) = findings_given(&repo, &[&flag, &report]);
    assert_eq!(found, [], "{said}");
    repo.put("tools/b/src/orphan.rs", test);
    let (found, said) = findings_given(&repo, &[&flag, &report]);
    assert_eq!(found, [at("tools/b/Cargo.toml", 0, "not-run", "warning")], "{said}");
}

#[test]
fn a_rust_test_beside_a_module_of_its_name_did_not_run_by_the_module_s_cases() {
    let manifest = b"[package]\nname = \"calc\"\nversion = \"0.1.0\"\nedition = \"2021\"\n";
    // An attribute the gate does not know could bring parameter sets, but not beside a module of the test's name.
    // Only beside such an attribute is there a doubt that the build is asked about, which does not compile here.
    for (attributes, line) in [("#[test]", 4), ("#[test]\n    #[serial]", 5), ("#[rstest]\n    #[test]", 5)] {
        let repo =
            Repo::with(&[("gate.toml", b"[linters]\nclippy = []\n"), ("Cargo.toml", manifest), ("src/lib.rs", b"")]);
        let tests =
            "#[cfg(test)]\nmod tests {\n    ATTRIBUTES\n    fn parse() {\n        assert_eq!(1 + 1, 2);\n    }\n\n    \
                 mod parse {\n        #[test]\n        fn other() {\n            assert_eq!(1 + 1, 2);\n        }\n    \
                 }\n}\n";
        repo.put("src/lib.rs", tests.replace("ATTRIBUTES", attributes).as_bytes());
        let [flag, report] = one_case_report(&repo, "calc", "tests::parse::other");
        let (found, said) = findings_given(&repo, &[&flag, &report]);
        let mut expected = vec![at("src/lib.rs", line, "unreported", "error")];
        if attributes != "#[test]" {
            expected.push(at("src/lib.rs", line, "not-run", "warning"));
            assert!(said.contains("exited with status 101: error: cannot find attribute"), "{said}");
        }
        assert_eq!(found, expected, "{said}");
    }
}

/// The manifest of a package `calc` with a dependency on [`SETS_RS`]'s.
const CALC_WITH_SETS: &str = "[package]\nname = \"calc\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n\
                              [dependencies]\nsets = { path = \"SETS\" }\n";

/// A macro crate whose `#[sets::one]` turns a `#[test] fn adds` into a module `adds` of one test, `case_1`, as rstest
/// does for a test of one parameter set, and whose `#[sets::flat]` turns it into a test `adds_case_1` beside it.
const SETS_RS: &str = "use proc_macro::TokenStream;\n\n#[proc_macro_attribute]\n\
                       pub fn one(_: TokenStream, _: TokenStream) -> TokenStream {\n    \
                       \"mod adds { #[test] fn case_1() { assert_eq!(1 + 1, 2); } }\".parse().unwrap()\n}\n\n\
                       #[proc_macro_attribute]\npub fn flat(_: TokenStream, _: TokenStream) -> TokenStream {\n    \
                       \"#[test] fn adds_case_1() { assert_eq!(1 + 1, 2); }\".parse().unwrap()\n}\n";

/// A test the build runs as `adds::case_1`, on lines 1 to 5, and one a `cfg` the gate does not read leaves out of it,
/// on lines 1 to 6.
const RUN_IN_SETS: &str = "#[sets::one]\n#[test]\nfn adds() {\n    assert_eq!(1 + 1, 2);\n}\n";
const LEFT_OUT: &str = "#[cfg_attr(all(), cfg(windows))]\n#[rustfmt::skip]\n#[test]\nfn adds() {\n    \
                        assert_eq!(1 + 1, 2);\n}\n";

/// A repository whose base holds `gate_toml`, a package `calc` that can use [`SETS_RS`]'s macro in each directory of
/// `packages`, and the files `more`.
fn repo_with_sets(gate_toml: &str, packages: &[&str], more: &[(&str, &str)]) -> Repo {
    let sets = "[package]\nname = \"sets\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[lib]\nproc-macro = true\n";
    let repo = Repo::with(&[
        ("gate.toml", gate_toml.as_bytes()),
        (".gitignore", b"target/\nCargo.lock\n"),
        ("sets/Cargo.toml", sets.as_bytes()),
        ("sets/src/lib.rs", SETS_RS.as_bytes()),
    ]);
    let macros = repo.repo.join("sets");
    let manifest = CALC_WITH_SETS.replace("SETS", macros.to_str().unwrap());
    let mut files = vec![];
    for package in packages {
        files.push((format!("{package}Cargo.toml"), manifest.clone()));
        files.push((format!("{package}src/lib.rs"), String::new()));
    }
    files.extend(more.iter().map(|(path, source)| (path.to_string(), source.to_string())));
    let files: Vec<(&str, &[u8])> = files.iter().map(|(path, source)| (path.as_str(), source.as_bytes())).collect();
    repo.commit(&files, "packages");
    repo
}

/// The `never-ran` findings at `path` on the test it opens with, whose first six lines hold its fn.
fn found_at_first_test(repo: &Repo, path: &str, args: &[&str]) -> (Vec<(String, String)>, String) {
    let (found, said) = findings_given(repo, args);
    let of_it = found.into_iter().filter(|(at, line, ..)| at == path && *line <= 6);
    (of_it.map(|(_, _, rule, severity)| (rule, severity)).collect(), said)
}

#[test]
fn a_rust_test_and_a_module_of_its_name_are_told_apart_by_where_the_built_tests_are_written() {
    const ITEMS: &str = "macro_rules! items { ($($t:tt)*) => { $($t)* } }\n";
    let module = "mod adds {\n    #[test]\n    fn case_1() {}\n}\n";
    let in_macro = "mod adds {\n    items! {\n        #[test]\n        fn case_1() {}\n    }\n}\n";
    // Its `other` is written in the `macro_rules!`, not in the module.
    let beside_template = "macro_rules! other { () => { #[test] #[ignore] fn other() {} } }\n\
                           mod adds {\n    #[test]\n    fn case_1() {}\n    other!();\n}\n";
    let unreported = vec![("unreported".to_string(), "error".to_string())];
    // Under `#[rustfmt::skip]`, a module can start where the test ends.
    let one_line = format!("{} mod adds {{ #[test] fn case_1() {{}} }}\n", LEFT_OUT.trim_end());
    let it = |source: String| vec![("tests/it.rs", source)];
    // Each: the change's files, the one whose first test is judged, and what is found of it.
    for (shape, files, path, expected) in [
        ("a module left out", it(format!("{RUN_IN_SETS}\n#[cfg(windows)]\n{module}")), "tests/it.rs", vec![]),
        ("the test left out", it(format!("{LEFT_OUT}\n{module}")), "tests/it.rs", unreported.clone()),
        ("a module on the test's last line", it(one_line), "tests/it.rs", unreported.clone()),
        ("tests a macro makes", it(format!("{LEFT_OUT}\n{ITEMS}\n{in_macro}")), "tests/it.rs", unreported.clone()),
        (
            "a built test no report holds",
            it(format!("{LEFT_OUT}\n{beside_template}")),
            "tests/it.rs",
            unreported.clone(),
        ),
        (
            "a macro's module",
            it(format!("{LEFT_OUT}\n#[sets::one]\nmod adds {{}}\n")),
            "tests/it.rs",
            unreported.clone(),
        ),
        (
            "another test of its name",
            it(format!("{LEFT_OUT}\n{RUN_IN_SETS}\n#[cfg(windows)]\nmod adds {{}}\n")),
            "tests/it.rs",
            unreported.clone(),
        ),
        (
            "another test's module",
            vec![("tests/it.rs", "mod common;\n".to_string()), ("tests/common.rs", format!("{LEFT_OUT}\n{module}"))],
            "tests/common.rs",
            unreported.clone(),
        ),
    ] {
        let repo = repo_with_sets("[linters]\nclippy = []\n", &[""], &[]);
        for (path, source) in &files {
            repo.put(path, source.as_bytes());
        }
        let case = if path == "tests/common.rs" { "common::adds::case_1" } else { "adds::case_1" };
        let [flag, report] = one_case_report(&repo, "calc::it", case);
        let (found, said) = found_at_first_test(&repo, path, &[&flag, &report]);
        assert_eq!(found, expected, "{shape}: {said}");
    }
}

#[test]
fn a_rust_test_ran_by_the_runs_a_macro_names_beside_it_though_a_module_has_its_name() {
    let repo = repo_with_sets("[linters]\nclippy = []\n", &[""], &[]);
    let source = format!("{}\nmod adds {{\n    #[test]\n    fn other() {{}}\n}}\n", RUN_IN_SETS.replace("one", "flat"));
    repo.put("tests/it.rs", source.as_bytes());
    let [flag, report] = cases_report(&repo, "calc::it", &["adds::other", "adds_case_1"]);
    let (found, said) = found_at_first_test(&repo, "tests/it.rs", &[&flag, &report]);
    assert_eq!(found, [], "{said}");
}

#[test]
fn a_rust_test_ran_though_a_package_of_its_package_s_name_has_a_module_of_its_name() {
    let module = "mod adds {\n    #[test]\n    fn case_1() {}\n}\n";
    let repo = repo_with_sets("[linters]\nclippy = []\n", &["v1/", "v2/"], &[("v2/tests/it.rs", module)]);
    repo.put("v1/tests/it.rs", RUN_IN_SETS.as_bytes());
    let [flag, report] = one_case_report(&repo, "calc::it", "adds::case_1");
    let (found, said) = findings_given(&repo, &[&flag, &report]);
    assert_eq!(found, [], "{said}");
}

#[test]
fn a_rust_test_of_a_file_a_macro_declares_did_not_run_by_the_cases_of_a_module_beside_it() {
    let lib = "macro_rules! items { ($($t:tt)*) => { $($t)* } }\nitems! { mod unix; }\n";
    let repo = repo_with_sets("[linters]\nclippy = []\n", &[""], &[("src/unix.rs", "")]);
    repo.commit(&[("src/lib.rs", lib.as_bytes())], "a module a macro declares");
    let module = "mod adds {\n    #[test]\n    fn other() {}\n}\n";
    repo.put("src/unix.rs", format!("#[cfg(test)]\nmod tests {{\n{LEFT_OUT}\n{module}}}\n").as_bytes());
    let [flag, report] = one_case_report(&repo, "calc", "unix::tests::adds::other");
    let (found, said) = found_at_first_test(&repo, "src/unix.rs", &[&flag, &report]);
    assert_eq!(found, [("unreported".to_string(), "error".to_string())], "{said}");
}

#[test]
fn a_list_of_another_build_than_the_reported_leaves_a_rust_test_to_be_told_by_names() {
    let repo = repo_with_sets("[linters]\nclippy = []\n", &[""], &[]);
    repo.put("tests/it.rs", format!("{RUN_IN_SETS}\n#[cfg(windows)]\nmod adds {{}}\n").as_bytes());
    let [flag, report] = one_case_report(&repo, "calc::it", "adds::case_2");
    let (found, said) = findings_given(&repo, &[&flag, &report]);
    assert_eq!(found, [at("tests/it.rs", 3, "not-run", "warning")], "{said}");
    assert!(said.contains("the list of the built tests lacks the reported `calc::it.adds::case_2`"), "{said}");
}

#[test]
fn a_built_test_written_neither_in_the_test_nor_in_a_module_of_its_name_leaves_it_to_be_told_by_names() {
    // rustc takes a name a macro_rules! spells to be written in that macro.
    let template = "macro_rules! in_sets { ($n:ident) => { mod $n { #[test] fn case_1() {} } } }\nin_sets!(adds);\n";
    let repo = repo_with_sets("[linters]\nclippy = []\n", &[""], &[]);
    repo.put("tests/it.rs", format!("{LEFT_OUT}\n{template}\n#[cfg(windows)]\nmod adds {{}}\n").as_bytes());
    let [flag, report] = one_case_report(&repo, "calc::it", "adds::case_1");
    let (found, said) = findings_given(&repo, &[&flag, &report]);
    assert_eq!(found, [at("tests/it.rs", 4, "not-run", "warning")], "{said}");
    assert!(
        said.contains("`calc::it.adds::case_1` is written neither in a test nor in a module of its name"),
        "{said}"
    );
}

#[test]
fn a_rust_test_of_a_procedural_macro_crate_is_told_from_a_module_of_its_name() {
    // Its test binary links the standard library as a shared one, which only the library path leads to.
    let repo = repo_with_sets("[linters]\nclippy = []\n", &[""], &[]);
    let manifest = std::fs::read_to_string(repo.repo.join("Cargo.toml")).unwrap();
    repo.commit(&[("Cargo.toml", format!("{manifest}\n[lib]\nproc-macro = true\n").as_bytes())], "macros");
    let module = "mod adds {\n    #[test]\n    fn case_1() {}\n}\n";
    repo.put("src/lib.rs", format!("#[cfg(test)]\nmod tests {{\n{LEFT_OUT}\n{module}}}\n").as_bytes());
    let [flag, report] = one_case_report(&repo, "calc", "tests::adds::case_1");
    let (found, said) = found_at_first_test(&repo, "src/lib.rs", &[&flag, &report]);
    assert_eq!(found, [("unreported".to_string(), "error".to_string())], "{said}");
}

#[test]
fn a_test_binary_that_needs_a_library_a_build_script_makes_is_listed_from_a_build_directory_of_its_own() {
    let repo = repo_with_sets("[linters]\nclippy = []\n", &[""], &[]);
    let build = "use std::process::Command;\n\nfn main() {\n    let out = std::env::var(\"OUT_DIR\").unwrap();\n    \
                 std::fs::write(format!(\"{out}/seven.c\"), \"int seven(void) { return 7; }\").unwrap();\n    \
                 let (lib, source) = (format!(\"{out}/libseven.so\"), format!(\"{out}/seven.c\"));\n    \
                 let cc = Command::new(\"cc\").args([\"-shared\", \"-fPIC\", \"-o\", &lib, &source]).status();\n    \
                 assert!(cc.unwrap().success());\n    \
                 println!(\"cargo:rustc-link-search=native={out}\\ncargo:rustc-link-lib=dylib=seven\");\n}\n";
    let lib = "extern \"C\" {\n    fn seven() -> i32;\n}\n\npub fn lucky() -> i32 {\n    unsafe { seven() }\n}\n";
    let config = "[build]\nbuild-dir = \"target/compiled\"\n";
    let files = [("build.rs", build), ("src/lib.rs", lib), (".cargo/config.toml", config)];
    repo.commit(&files.map(|(path, source)| (path, source.as_bytes())), "a library of the build's");
    let module = "mod adds {\n    #[test]\n    fn case_1() {\n        assert_eq!(calc::lucky(), 7);\n    }\n}\n";
    repo.put("tests/it.rs", format!("{LEFT_OUT}\n{module}").as_bytes());
    let [flag, report] = one_case_report(&repo, "calc::it", "adds::case_1");
    let (found, said) = found_at_first_test(&repo, "tests/it.rs", &[&flag, &report]);
    assert_eq!(found, [("unreported".to_string(), "error".to_string())], "{said}");
}

/// A gate.toml `[[test]]` command named `name` that reports the passing case `case` of `calc::it` in
/// `target/<name>.xml`, `more` being its other keys.
fn reporting(name: &str, case: &str, more: &str) -> String {
    let report = format!("<testsuite><testcase classname='calc::it' name='{case}'/></testsuite>");
    format!(
        "\n[[test]]\nname = \"{name}\"\ncommand = [\"sh\", \"-c\", \"mkdir -p target && echo \\\"{report}\\\" > \
         target/{name}.xml\"]\njunit = [\"target/{name}.xml\"]\n{more}"
    )
}

/// The `list` key of a command that ran the tests of the package whose Cargo.toml is `manifest`.
fn list_key(manifest: &str) -> String {
    let argv = ["cargo", "nextest", "list", "--manifest-path", manifest, "--message-format", "json"];
    format!("list = {argv:?}\n")
}

/// The rules never-ran gives [`found_at_first_test`] of `tests/it.rs`, which holds `source`, under `gate_toml`, sorted.
fn rules_by_commands(gate_toml: &str, source: &str) -> (Vec<String>, String) {
    let repo = repo_with_sets(gate_toml, &[""], &[]);
    repo.put("tests/it.rs", source.as_bytes());
    let (found, said) = found_at_first_test(&repo, "tests/it.rs", &[]);
    let mut rules: Vec<String> = found.into_iter().map(|(rule, _)| rule).collect();
    rules.sort_unstable();
    (rules, said)
}

const NO_CLIPPY: &str = "[linters]\nclippy = []\n";

#[test]
fn a_test_command_s_list_key_tells_a_rust_test_from_a_module_and_its_lack_is_a_warning() {
    let module = "mod adds {\n    #[test]\n    fn case_1() {}\n}\n";
    let ran = format!("{RUN_IN_SETS}\n#[cfg(windows)]\n{module}");
    let with_list = format!("{NO_CLIPPY}{}", reporting("nextest", "adds::case_1", &list_key("Cargo.toml")));
    let (rules, said) = rules_by_commands(&with_list, &ran);
    assert_eq!(rules, Vec::<String>::new(), "{said}");
    let (rules, said) = rules_by_commands(&with_list, &format!("{LEFT_OUT}\n{module}"));
    assert_eq!(rules, ["unreported"], "{said}");
    let (rules, said) = rules_by_commands(&format!("{NO_CLIPPY}{}", reporting("nextest", "adds::case_1", "")), &ran);
    assert_eq!(rules, ["not-run", "unreported"], "{said}");
    assert!(said.contains("no `[[test]]` command of gate.toml has a `list` key"), "{said}");
}

#[test]
fn the_lists_of_several_test_commands_tell_a_rust_test_from_the_module_of_another_s_package() {
    let commands = ["v1", "v2"].map(|v| reporting(v, "adds::case_1", &list_key(&format!("{v}/Cargo.toml"))));
    let module = "mod adds {\n    #[test]\n    fn case_1() {}\n}\n";
    let gate_toml = format!("{NO_CLIPPY}{}", commands.concat());
    let repo = repo_with_sets(&gate_toml, &["v1/", "v2/"], &[("v2/tests/it.rs", module)]);
    repo.put("v1/tests/it.rs", RUN_IN_SETS.as_bytes());
    let (found, said) = findings_given(&repo, &[]);
    assert_eq!(found, [], "{said}");
}

#[test]
fn a_list_not_made_within_the_budget_is_stopped_and_leaves_a_rust_test_to_be_told_by_names() {
    let slow = reporting("nextest", "adds::case_2", "list = [\"sleep\", \"600\"]\n");
    let gate_toml = format!("{NO_CLIPPY}\n[budgets]\ntest-list = 1\n{slow}");
    let (rules, said) = rules_by_commands(&gate_toml, &format!("{RUN_IN_SETS}\n#[cfg(windows)]\nmod adds {{}}\n"));
    assert_eq!(rules, ["not-run"], "{said}");
    assert!(said.contains("`sleep 600` was stopped at 1 seconds"), "{said}");
}

/// Runs `program` with `args` in `repo`, whatever it exits with, and returns the `--tests` arguments that hand the
/// gate the JUnit report the run left at `report`, a path from the repository's top.
fn report_of(repo: &Repo, program: &std::path::Path, args: &[&str], report: &str) -> [String; 2] {
    let mut command = std::process::Command::new(program);
    // The profile of the nextest run that runs this test, which the repository's own nextest lacks.
    command.current_dir(&repo.repo).args(args).env_remove("NEXTEST_PROFILE");
    let done = command.output().unwrap();
    let report = repo.repo.join(report);
    assert!(report.is_file(), "{}", String::from_utf8_lossy(&done.stderr));
    ["--tests".into(), report.to_str().unwrap().into()]
}

#[test]
fn a_report_whose_suite_is_pytest_s_judges_python_tests_whatever_its_files_are_named() {
    let repo = Repo::with(&[
        common::NO_PYTHON_LINTERS,
        (".gitignore", b"junit.xml\n__pycache__/\n"),
        ("pytest.ini", b"[pytest]\npython_files = check_*.py\n"),
        ("tests/check_old.py", b"def test_old():\n    assert True\n"),
    ]);
    repo.put("tests/check_new.py", b"def test_new():\n    assert True\n");
    // pytest runs only the unchanged file, so the changed one, which its python_files collects, never ran.
    let args =
        ["-m", "pytest", "-p", "no:randomly", "-p", "no:cacheprovider", "--junitxml=junit.xml", "tests/check_old.py"];
    let [flag, report] = report_of(&repo, &common::python(), &args, "junit.xml");
    let (found, said) = findings_given(&repo, &[&flag, &report]);
    assert_eq!(found, [at("tests/check_new.py", 1, "unreported", "error")], "{said}");
}

#[test]
fn a_report_of_pytest_s_under_a_junit_prefix_of_its_suite_s_name_judges_python_tests() {
    let repo = Repo::with(&[
        common::NO_PYTHON_LINTERS,
        (".gitignore", b"junit.xml\n__pycache__/\n"),
        ("tests/test_calc.py", b"def test_add():\n    assert True\n"),
        ("tests/test_off.py", b"import pytest\n\npytest.skip(\"off\", allow_module_level=True)\n"),
    ]);
    // No run below holds test_new. Of a module skipped whole, the case's classname is the prefix alone, `pytest`.
    repo.put("tests/test_calc.py", b"def test_add():\n    assert True\n\n\ndef test_new():\n    assert True\n");
    let args = ["-m", "pytest", "-p", "no:randomly", "-p", "no:cacheprovider", "--junitxml=junit.xml"];
    for ran in [&["tests/test_off.py", "tests/test_calc.py::test_add"][..], &["tests/test_off.py"]] {
        let args = [&args[..], &["--junit-prefix=pytest"], ran].concat();
        let [flag, report] = report_of(&repo, &common::python(), &args, "junit.xml");
        let (found, said) = findings_given(&repo, &[&flag, &report]);
        assert_eq!(found, [at("tests/test_calc.py", 5, "unreported", "error")], "{ran:?}: {said}");
    }
}

/// A change whose tests pytest runs, and how.
struct PytestRun<'a> {
    /// What the repository holds, (path, text) each; git ignores `ignored/`.
    files: &'a [(&'a str, &'a str)],
    /// The test file the change adds, (path, text).
    changed: (&'a str, &'a str),
    /// Where pytest starts, from the repository's top, "." for the top.
    dir: &'a str,
    args: &'a [&'a str],
}

impl PytestRun<'_> {
    const NO_LINTERS: &'static str = "[linters]\nruff = []\nmypy = []\nruff-format = []\n";

    /// The repository with the change made.
    fn repo(&self) -> Repo {
        let mut files = vec![("gate.toml", Self::NO_LINTERS), (".gitignore", "junit.xml\n__pycache__/\nignored/\n")];
        files.extend(self.files);
        let repo = Repo::with(&files.iter().map(|(path, text)| (*path, text.as_bytes())).collect::<Vec<_>>());
        repo.put(self.changed.0, self.changed.1.as_bytes());
        repo
    }

    /// The program `env` and its arguments that run pytest, and the report it writes, from the repository's top.
    fn command(&self) -> (Vec<String>, String) {
        let python = common::python();
        let pytest = ["-m", "pytest", "-p", "no:randomly", "-p", "no:cacheprovider", "--junitxml=junit.xml"];
        let argv = [&["-C", self.dir, python.to_str().unwrap()], &pytest[..], self.args].concat();
        (argv.into_iter().map(String::from).collect(), format!("{}/junit.xml", self.dir))
    }

    /// The rules never-ran finds the changed file's tests by, the report given on the command line with `stated` as its
    /// prefix, if any. Fails on a finding elsewhere.
    fn found(&self, stated: Option<&str>) -> Vec<String> {
        let repo = self.repo();
        let (argv, report) = self.command();
        let argv: Vec<&str> = argv.iter().map(String::as_str).collect();
        let [flag, path] = report_of(&repo, "env".as_ref(), &argv, &report);
        self.rules(match stated {
            Some(prefix) => findings_given(&repo, &["--prefixed-tests", &format!("{prefix}={path}")]),
            None => findings_given(&repo, &[&flag, &path]),
        })
    }

    /// [`PytestRun::found`], pytest run by a `[[test]]` command whose `junit-prefix` is `prefix`.
    fn found_by_key(&self, prefix: &str) -> Vec<String> {
        let repo = self.repo();
        let (argv, report) = self.command();
        let command = [vec!["env".to_string()], argv].concat();
        let entry = format!(
            "\n[[test]]\nname = \"unit\"\ncommand = {command:?}\njunit = [{report:?}]\npytest = true\n\
             junit-prefix = {prefix:?}\n"
        );
        repo.put("gate.toml", format!("{}{entry}", Self::NO_LINTERS).as_bytes());
        self.rules(findings(&repo))
    }

    fn rules(&self, (found, said): (Vec<Found>, String)) -> Vec<String> {
        assert!(found.iter().all(|(path, ..)| path == self.changed.0), "{found:?}: {said}");
        found.into_iter().map(|(_, _, rule, _)| rule).collect()
    }

    /// Fails unless the changed test, which the run passed, is known to have run once `prefix` is stated, by the key
    /// and by the option, and only then.
    fn is_known_by(&self, prefix: &str) {
        assert_eq!(self.found_by_key(prefix), Vec::<String>::new());
        assert_eq!(self.found(Some(prefix)), Vec::<String>::new());
        assert_eq!(self.found(None), ["unreported"]);
        assert_eq!(self.found(Some("other")), ["unreported"]);
    }

    /// Fails unless the changed test, which the run left out, is `unreported`, with a prefix stated and without one.
    fn never_ran(&self) {
        assert_eq!(self.found(None), ["unreported"]);
        let args = [self.args, &["--junit-prefix=unit"]].concat();
        assert_eq!(PytestRun { args: &args, ..*self }.found(Some("unit")), ["unreported"]);
    }
}

const PASSES: &str = "def test_it():\n    assert True\n";
const PASSES_IN_CLASS: &str = "class TestCalc:\n    def test_add(self):\n        assert True\n";
/// Has `tests.py` be a test file, as Django projects do.
const TESTS_PY: (&str, &str) = ("pytest.ini", "[pytest]\npython_files = tests.py test_*.py\n");

#[test]
fn a_python_test_run_under_a_junit_prefix_is_known_once_it_is_stated() {
    let changed = ("tests/test_new.py", PASSES);
    PytestRun { files: &[], changed, dir: ".", args: &["--junit-prefix=py3.12[x]"] }.is_known_by("py3.12[x]");
}

#[test]
fn a_python_test_run_under_a_rootdir_above_the_tree_is_known_once_the_directories_between_are_stated() {
    // The directory a Repo's tree is in is named `repo`.
    PytestRun { files: &[], changed: ("tests/test_new.py", PASSES), dir: ".", args: &["--rootdir=.."] }
        .is_known_by("repo");
}

#[test]
fn a_python_test_run_under_a_prefix_and_a_rootdir_below_the_top_is_known_once_the_prefix_is_stated() {
    let changed = ("backend/tests/test_new.py", PASSES);
    let files = [("backend/pytest.ini", "[pytest]\n")];
    PytestRun { files: &files, changed, dir: "backend", args: &["--junit-prefix=unit"] }.is_known_by("unit");
}

#[test]
fn a_python_test_run_under_a_prefix_named_as_its_file_is_known_once_it_is_stated() {
    PytestRun { files: &[], changed: ("test_api.py", PASSES), dir: ".", args: &["--junit-prefix=test_api"] }
        .is_known_by("test_api");
}

#[test]
fn a_python_test_in_a_hidden_directory_run_under_a_prefix_is_known_once_it_is_stated() {
    let changed = (".hidden/test_new.py", PASSES);
    PytestRun { files: &[], changed, dir: ".", args: &["--junit-prefix=unit", ".hidden/test_new.py"] }
        .is_known_by("unit");
}

#[test]
fn a_case_without_the_stated_prefix_is_no_test_s() {
    // As a file beside the tree has under a rootdir above both: its case reads as the changed test's own.
    let run = PytestRun { files: &[], changed: ("tests/test_new.py", PASSES), dir: ".", args: &[] };
    assert_eq!(run.found(Some("unit")), ["unreported"]);
}

#[test]
fn a_module_skipped_whole_under_a_stated_prefix_named_as_a_module_is_skipped() {
    let skipped = "import pytest\n\npytest.importorskip(\"no_such_module\")\n\n\ndef test_it():\n    pass\n";
    let changed = ("tests/test_new.py", skipped);
    // The gate does not judge a command of a pytest that ran no test, so one passes.
    let files = [("unit.py", ""), ("tests/test_old.py", PASSES)];
    let run = PytestRun { files: &files, changed, dir: ".", args: &["--junit-prefix=unit"] };
    assert_eq!(run.found(Some("unit")), ["skipped"]);
    assert_eq!(run.found_by_key("unit"), ["skipped"]);
}

#[test]
fn a_file_git_ignores_does_not_run_the_test_of_its_path_s_end() {
    let files = [("ignored/tests/test_new.py", PASSES)];
    PytestRun { files: &files, changed: ("tests/test_new.py", PASSES), dir: ".", args: &["ignored"] }.never_ran();
}

#[test]
fn a_file_git_ignores_does_not_run_the_test_of_its_path_s_end_in_a_hidden_directory() {
    let path = "ignored/lib/.github/test_new.py";
    let changed = (".github/test_new.py", PASSES);
    PytestRun { files: &[(path, PASSES)], changed, dir: ".", args: &[path] }.never_ran();
}

#[test]
fn a_module_skipped_whole_below_a_directory_named_as_a_module_is_not_another_directory_s() {
    let skipped = "import pytest\n\npytest.skip(\"off\", allow_module_level=True)\n";
    let files = [TESTS_PY, ("web/tests.py", PASSES), ("app/tests/test_new.py", skipped)];
    PytestRun { files: &files, changed: ("other/tests/test_new.py", PASSES), dir: ".", args: &["app"] }.never_ran();
}

#[test]
fn a_file_named_as_a_test_class_does_not_run_another_file_s_class_of_the_name() {
    let files = [("pytest.ini", "[pytest]\npython_files = Test*.py\n"), ("tests/TestCalc.py", PASSES_IN_CLASS)];
    let changed = ("tests/test_other.py", PASSES_IN_CLASS);
    PytestRun { files: &files, changed, dir: ".", args: &[] }.never_ran();
}

#[test]
fn a_doctest_of_a_test_does_not_run_it() {
    let doctest = "def test_it():\n    \"\"\"\n    >>> 1\n    1\n    \"\"\"\n";
    let changed = ("tests/check_new.py", doctest);
    PytestRun { files: &[], changed, dir: ".", args: &["--doctest-modules"] }.never_ran();
}

#[test]
fn a_file_run_from_a_rootdir_below_the_top_does_not_run_the_test_of_its_path_s_end() {
    let files = [("backend/pytest.ini", "[pytest]\n"), ("backend/api/tests/test_new.py", PASSES)];
    PytestRun { files: &files, changed: ("tests/test_new.py", PASSES), dir: "backend", args: &[] }.never_ran();
}

#[test]
fn a_method_named_as_a_file_does_not_run_the_file_s_tests() {
    let files = [("tests/test_calc.py", PASSES_IN_CLASS)];
    PytestRun { files: &files, changed: ("test_add.py", PASSES), dir: ".", args: &["tests"] }.never_ran();
}

#[test]
fn a_function_of_a_tests_py_named_as_a_file_does_not_run_the_file_s_tests() {
    let files = [TESTS_PY, ("app/tests.py", PASSES)];
    PytestRun { files: &files, changed: ("tests/test_it.py", PASSES), dir: ".", args: &["app"] }.never_ran();
}

#[test]
fn a_nextest_report_s_cases_judge_no_python_test() {
    let repo = Repo::calc_package(
        &[
            ("gate.toml", "[linters]\nclippy = []\nruff = []\nmypy = []\nruff-format = []\n"),
            (".config/nextest.toml", "[profile.default.junit]\npath = \"junit.xml\"\n"),
            (".gitignore", "target/\n"),
            ("src/lib.rs", "#[test]\nfn adds() {\n    assert_eq!(1 + 2, 3);\n}\n"),
            ("tests/calc.py", "def helper():\n    return 1\n"),
        ],
        &[("tests/calc.py", "def helper():\n    return 1\n\n\ndef test_helper():\n    assert helper() == 1\n")],
    );
    let args = ["nextest", "run", "--offline"];
    // Its one case, `calc.adds`, opens with the module path of the changed tests/calc.py.
    let [flag, report] = report_of(&repo, "cargo".as_ref(), &args, "target/nextest/default/junit.xml");
    let (found, said) = findings_given(&repo, &[&flag, &report]);
    assert_eq!(found, [], "{said}");
}

#[test]
fn a_report_whose_suite_names_no_known_runner_is_pytest_s_by_its_cases_file_names() {
    let repo = Repo::with(&[
        common::NO_PYTHON_LINTERS,
        ("tests/test_calc.py", b"def test_add():\n    assert True\n"),
        ("tests/check_old.py", b"def test_old():\n    assert True\n"),
    ]);
    repo.put("tests/check_new.py", b"def test_new():\n    assert True\n");
    let unreported = at("tests/check_new.py", 1, "unreported", "error");
    // pytest's root element under a junit_suite_name, and nextest's under a report-name of the project's own.
    for (root, suite) in [("pytest tests", "unit"), ("ci", "calc")] {
        let judged_by = |class: &str| {
            let report = repo.outside.join("junit.xml");
            let case = format!("<testcase classname=\"{class}\" name=\"test_it\"/>");
            let suites =
                format!("<testsuites name=\"{root}\"><testsuite name=\"{suite}\">{case}</testsuite></testsuites>");
            std::fs::write(&report, suites).unwrap();
            findings_given(&repo, &["--tests", report.to_str().unwrap()])
        };
        let (found, said) = judged_by("tests.test_calc");
        assert_eq!(found, std::slice::from_ref(&unreported), "{root}: {said}");
        // Neither pytest's default names nor the change holds the file, so the guess does not take the case.
        let (found, said) = judged_by("tests.check_old");
        assert_eq!(found, [], "{root}: {said}");
    }
}
