//! A configuration or manifest whose stat fails, here a link to itself, through the `gate` binary and its quality.json:
//! where it may decide what a failing part of the gate judges it is a failed condition, where only a reporting check
//! needs it a finding to weigh, and nowhere is it taken for one that is not there. The linters are off, as rustfmt,
//! clippy and golangci-lint, whose own tests hold what they say, would each name the file too.

use std::ffi::OsStr;

use common::Repo;

mod common;

const GATE_TOML: &[u8] = b"[linters]\nclippy = []\nrustfmt = []\ngofmt = []\ngolangci-lint = []\nruff = []\n\
                           ruff-format = []\nmypy = []\n";
const CARGO_TOML: &[u8] = b"[package]\nname = \"calc\"\nversion = \"0.1.0\"\nedition = \"2021\"\n";
const CARGO_LOCK: &[u8] = b"version = 4\n\n[[package]]\nname = \"calc\"\nversion = \"0.1.0\"\n";
const GO_MOD: &[u8] = b"module example.com/calc\n\ngo 1.22\n";
const GO_CODE: &str = "package calc\n\n// Add adds.\nfunc Add(a, b int) int {\n\treturn a + b\n}\n";
const GO_TEST: &str = "package calc\n\nimport \"testing\"\n\nfunc TestAdd(t *testing.T) {\n\
                       \tif Add(1, 2) != 3 {\n\t\tt.Fatal(\"1 + 2 is not 3\")\n\t}\n}\n";
/// What the system says of a link to itself.
const LOOP: &str = "Too many levels of symbolic links (os error 40)";

/// Makes the working tree's `path` in `repo` a link to itself.
fn loop_at(repo: &Repo, path: &str) {
    let full = repo.repo.join(path);
    if full.symlink_metadata().is_ok() {
        std::fs::remove_file(&full).unwrap();
    }
    std::os::unix::fs::symlink(full.file_name().unwrap(), &full).unwrap();
}

/// What the gate made of a change.
struct Judged {
    exit_code: i32,
    /// quality.json's failed conditions.
    conditions: Vec<String>,
    /// Each finding's rule, path ("" for none), severity and message.
    findings: Vec<(String, String, String, String)>,
}

impl Judged {
    /// The failed conditions the gate gives itself for a manifest, apart from those of a check that needs the file
    /// too, as the lock files' does a go.mod.
    fn own_conditions(&self) -> Vec<String> {
        self.conditions.iter().filter(|c| c.starts_with("The project of code")).cloned().collect()
    }

    /// The messages of the findings of `rule` and `severity`, at `path`.
    fn said(&self, rule: &str, path: &str, severity: &str) -> Vec<&str> {
        let wanted = |f: &&(String, String, String, String)| (&f.0[..], &f.1[..], &f.2[..]) == (rule, path, severity);
        self.findings.iter().filter(wanted).map(|f| f.3.as_str()).collect()
    }
}

/// The gate's judgement of the change from HEAD to the working tree of `repo`, every file in it tracked, given `args`,
/// with the checks a failed gate skips run too when `every_check`. Panics when either report was not written.
fn judge(repo: &Repo, args: &[&OsStr], every_check: bool) -> Judged {
    repo.git(&["add", "-A"]);
    let (json, md) = (repo.outside.join("quality.json"), repo.outside.join("quality.md"));
    let mut command = if every_check { repo.every_check_command("HEAD") } else { repo.gate_command("HEAD") };
    let done = command.arg("--json").arg(&json).arg("--out").arg(&md).args(args).output().unwrap();
    let exit_code = done.status.code().unwrap();
    assert!(matches!(exit_code, 0 | 1), "{exit_code}: {}", String::from_utf8_lossy(&done.stderr));
    let report: serde_json::Value = serde_json::from_slice(&std::fs::read(&json).unwrap()).unwrap();
    let conditions: Vec<String> =
        report["failed_conditions"].as_array().unwrap().iter().map(|c| c.as_str().unwrap().to_string()).collect();
    let written = std::fs::read_to_string(&md).unwrap();
    assert!(conditions.iter().all(|c| written.contains(&format!("- {c}\n"))), "{conditions:?}\n{written}");
    let text = |f: &serde_json::Value, key: &str| f[key].as_str().unwrap_or_default().to_string();
    let findings = report["findings"].as_array().unwrap().iter();
    let findings = findings.map(|f| (text(f, "rule"), text(f, "path"), text(f, "severity"), text(f, "message")));
    Judged { exit_code, conditions, findings: findings.collect() }
}

/// The gate's own failed condition for the manifest at `path`, a link to itself.
fn condition(path: &str) -> String {
    format!("The project of code the change edits cannot be told, since the gate cannot stat `{path}`: {LOOP}.")
}

/// A JUnit report outside `repo` of one passing case `name` of the suite `suite`, as the gate's `--tests` argument.
fn junit(repo: &Repo, suite: &str, name: &str) -> [std::ffi::OsString; 2] {
    let report = repo.outside.join("junit.xml");
    let case = format!("<testcase classname=\"{suite}\" name=\"{name}\" time=\"0.1\"/>");
    let xml = format!("<testsuites><testsuite name=\"{suite}\" tests=\"1\">{case}</testsuite></testsuites>");
    std::fs::write(&report, xml).unwrap();
    ["--tests".into(), report.into()]
}

fn rust_repo() -> Repo {
    Repo::with(&[
        ("gate.toml", GATE_TOML),
        ("Cargo.toml", CARGO_TOML),
        ("Cargo.lock", CARGO_LOCK),
        (".gitignore", b"target/\n"),
        ("src/lib.rs", b"pub fn double(a: u32) -> u32 {\n    a + a + 1\n}\n"),
    ])
}

fn go_repo() -> Repo {
    Repo::with(&[("gate.toml", GATE_TOML), ("m/go.mod", GO_MOD), ("m/calc.go", GO_CODE.as_bytes())])
}

#[test]
fn a_cargo_toml_above_changed_code_is_one_failed_condition_and_the_gate_judges_the_rest() {
    let repo = rust_repo();
    repo.put("src/lib.rs", b"pub fn double(a: u32) -> u32 {\n    a * 2\n}\n");
    loop_at(&repo, "Cargo.toml");
    let lcov = repo.outside.join("lcov.info");
    std::fs::write(&lcov, format!("SF:{}\nDA:2,1\nend_of_record\n", repo.repo.join("src/lib.rs").display())).unwrap();
    let judged = judge(&repo, &["--coverage".as_ref(), lcov.as_ref()], false);
    assert_eq!((judged.exit_code, judged.conditions), (1, vec![condition("Cargo.toml")]));
}

#[test]
fn a_go_mod_above_changed_code_is_one_failed_condition_though_a_go_profile_names_files_by_it() {
    let repo = go_repo();
    repo.put("m/calc.go", GO_CODE.replace("a + b", "b + a").as_bytes());
    loop_at(&repo, "m/go.mod");
    let profile = repo.outside.join("go.out");
    std::fs::write(&profile, "mode: set\nexample.com/calc/calc.go:4.28,6.2 1 1\n").unwrap();
    let judged = judge(&repo, &["--coverage".as_ref(), profile.as_ref()], false);
    assert_eq!((judged.exit_code, judged.own_conditions()), (1, vec![condition("m/go.mod")]));
}

#[test]
fn a_go_mod_above_nothing_but_a_changed_test_is_a_failed_condition_and_never_ran_says_so() {
    let repo = go_repo();
    repo.put("m/calc_test.go", GO_TEST.as_bytes());
    loop_at(&repo, "m/go.mod");
    let args = junit(&repo, "example.com/calc", "TestAdd");
    let judged = judge(&repo, &args.each_ref().map(|a| a.as_os_str()), false);
    let said = format!("cannot stat `m/go.mod`: {LOOP}, so the changed tests of its project were not judged.");
    assert_eq!(judged.said("never-ran not-run", "m/go.mod", "error"), [said]);
    assert_eq!((judged.exit_code, judged.own_conditions()), (1, vec![condition("m/go.mod")]));
    let of_never_ran = "1 findings of the `never-ran` check; each is listed below.".to_string();
    assert!(judged.conditions.contains(&of_never_ran), "{:?}", judged.conditions);
}

#[test]
fn a_cargo_toml_above_nothing_but_a_changed_test_fails_never_ran_which_names_it() {
    let repo = rust_repo();
    repo.put("tests/t.rs", b"#[test]\nfn doubles() {\n    assert_eq!(1 + 1, 2);\n}\n");
    loop_at(&repo, "Cargo.toml");
    let args = junit(&repo, "calc::t", "doubles");
    let judged = judge(&repo, &args.each_ref().map(|a| a.as_os_str()), false);
    let said = format!("cannot stat `Cargo.toml`: {LOOP}, so the changed tests of its project were not judged.");
    assert_eq!(judged.said("never-ran not-run", "Cargo.toml", "error"), [said]);
    assert_eq!(judged.exit_code, 1);
    assert_eq!(judged.conditions, ["1 findings of the `never-ran` check; each is listed below."]);
}

#[test]
fn a_directory_replaced_by_a_file_is_no_manifest_that_cannot_be_stat_ed() {
    let repo = go_repo();
    std::fs::remove_dir_all(repo.repo.join("m")).unwrap();
    repo.put("m", b"notes\n");
    let judged = judge(&repo, &[], false);
    assert_eq!((judged.exit_code, judged.conditions), (0, vec![]));
}

#[test]
fn the_checks_that_run_go_s_tools_name_a_go_mod_they_cannot_stat() {
    let repo = go_repo();
    repo.put("m/calc.go", GO_CODE.replace("a + b", "b + a").as_bytes());
    repo.put("m/calc_test.go", GO_TEST.as_bytes());
    loop_at(&repo, "m/go.mod");
    let judged = judge(&repo, &[], true);
    let why = format!("its module cannot be told, since the gate cannot stat `m/go.mod`: {LOOP}");
    let mutants = judged.said("surviving-mutants not-mutated", "m/calc.go", "warning");
    assert_eq!(mutants, [format!("`Add` was not mutation-tested: {why}.")]);
    let reach = judged.said("misses-change not-run", "m/calc_test.go", "warning");
    assert!(matches!(&reach[..], [said] if said.contains(&why)), "{:?}", judged.findings);
}

#[test]
fn a_gremlins_configuration_that_cannot_be_stat_ed_is_to_weigh_and_gremlins_is_not_run() {
    let repo = go_repo();
    repo.put("m/calc.go", GO_CODE.replace("a + b", "b + a").as_bytes());
    repo.put("m/calc_test.go", GO_TEST.as_bytes());
    loop_at(&repo, "m/.gremlins.yaml");
    let judged = judge(&repo, &[], false);
    assert_eq!((judged.exit_code, &judged.conditions), (0, &vec![]));
    let said = format!(
        "could not run gremlins in the module at `m`: cannot stat `m/.gremlins.yaml`: {LOOP}; the change's Go was not \
         mutation-tested."
    );
    assert_eq!(judged.said("surviving-mutants not-run", "", "warning"), [said]);
}

#[test]
fn a_pytest_configuration_that_cannot_be_stat_ed_is_to_weigh() {
    let repo = Repo::with(&[
        ("gate.toml", GATE_TOML),
        ("pytest.ini", b"[pytest]\n"),
        ("calc.py", b"def add(a, b):\n    return a - b\n"),
    ]);
    repo.put("calc.py", b"def add(a, b):\n    return a + b\n");
    repo.put("tests/test_calc.py", b"from calc import add\n\n\ndef test_add():\n    assert add(1, 2) == 3\n");
    loop_at(&repo, "tests/pytest.ini");
    let python = common::python();
    let judged = judge(&repo, &["--python".as_ref(), python.as_ref()], false);
    assert_eq!((judged.exit_code, &judged.conditions), (0, &vec![]));
    let why = format!("cannot stat pytest's configuration `tests/pytest.ini`: {LOOP}");
    let rerun = judged.said("flaky-tests not-rerun", "", "warning");
    assert_eq!(rerun, [format!("{why}; the changed tests it may configure were not rerun.")]);
    let reach = judged.said("misses-change not-run", "tests/test_calc.py", "warning");
    assert!(matches!(&reach[..], [said] if said.contains(&why)), "{:?}", judged.findings);
    // The run at the base takes what lies beside the tests from the working tree, this file too.
    let at_base = judged.said("passes-at-base not-run", "", "warning");
    assert_eq!(at_base, [format!("{why}; the changed tests it may configure were not run at the base.")]);
}

#[test]
fn a_cargo_toml_only_the_base_cannot_stat_fails_nothing_and_passes_at_base_names_it() {
    let repo = rust_repo();
    loop_at(&repo, "Cargo.toml");
    repo.commit(&[], "a loop");
    std::fs::remove_file(repo.repo.join("Cargo.toml")).unwrap();
    repo.put("Cargo.toml", CARGO_TOML);
    repo.put("src/lib.rs", b"pub fn double(a: u32) -> u32 {\n    a * 2\n}\n");
    repo.put("tests/t.rs", b"#[test]\nfn doubles() {\n    assert_eq!(calc::double(2), 4);\n}\n");
    let judged = judge(&repo, &["--mutation-budget".as_ref(), "1".as_ref()], false);
    assert_eq!((judged.exit_code, &judged.conditions), (0, &vec![]));
    let said = format!(
        "`doubles` was not run at the base: the package of its crate root `tests/t.rs` cannot be told at the base, since \
         the gate cannot stat `Cargo.toml`: {LOOP}."
    );
    assert_eq!(judged.said("passes-at-base not-run", "tests/t.rs", "warning"), [said]);
}

#[test]
fn a_go_mod_above_no_changed_test_is_no_finding_of_never_ran() {
    let repo = go_repo();
    repo.put("m/sub/one_test.go", GO_TEST.replace("TestAdd", "TestOne").replace("Add(1, 2)", "1+2").as_bytes());
    loop_at(&repo, "m/sub/go.mod");
    repo.commit(&[], "a loop above another test");
    repo.put("m/calc_test.go", GO_TEST.as_bytes());
    let args = junit(&repo, "example.com/calc", "TestAdd");
    let case = "<testcase classname=\"example.com/calc/sub\" name=\"TestOne\" time=\"0.1\"/>";
    let report = std::fs::read_to_string(&args[1]).unwrap().replace("</testsuite>", &format!("{case}</testsuite>"));
    std::fs::write(&args[1], report).unwrap();
    let judged = judge(&repo, &args.each_ref().map(|a| a.as_os_str()), false);
    let of_never_ran: Vec<_> = judged.findings.iter().filter(|f| f.0.starts_with("never-ran")).collect();
    assert_eq!(of_never_ran, Vec::<&(String, String, String, String)>::new());
    assert_eq!((judged.exit_code, judged.conditions), (0, vec![]));
}

#[test]
fn a_case_below_a_go_mod_that_cannot_be_stat_ed_is_of_the_module_the_go_tool_builds_it_in() {
    // What never-ran says of `m`'s new test when the reports list a case of the package at `below` alone.
    let said = |below: &str| {
        let repo = go_repo();
        repo.commit(&[("m/a/go.mod", b"module example.com/calc/a\n\ngo 1.22\n")], "a module in the module");
        std::fs::create_dir_all(repo.repo.join("m").join(below)).unwrap();
        loop_at(&repo, &format!("m/{below}/go.mod"));
        repo.put("m/calc_test.go", GO_TEST.as_bytes());
        let args = junit(&repo, &format!("example.com/calc/{below}"), "TestOne");
        let judged = judge(&repo, &args.each_ref().map(|a| a.as_os_str()), false);
        judged.findings.into_iter().filter(|f| f.0.starts_with("never-ran")).map(|f| (f.0, f.1)).collect::<Vec<_>>()
    };
    let unreported = ("never-ran unreported".to_string(), "m/calc_test.go".to_string());
    assert_eq!(said("sub"), [unreported]);
    // The module at m/a is the nearest whose go.mod is there, so no command is known to run `m`'s tests.
    assert_eq!(said("a/b"), []);
}

#[test]
fn a_gremlins_file_that_gremlins_never_reads_stops_nothing() {
    let repo = go_repo();
    repo.put("m/calc.go", GO_CODE.replace("a + b", "b + a").as_bytes());
    repo.put("m/calc_test.go", GO_TEST.as_bytes());
    // It reads none of the first name, and of the others the first in its order, the .yaml.
    loop_at(&repo, "m/.gremlins.bak");
    repo.put("m/.gremlins.yaml", b"silent: false\n");
    loop_at(&repo, "m/.gremlins.yml");
    let judged = judge(&repo, &[], false);
    assert_eq!((judged.exit_code, &judged.conditions), (0, &vec![]));
    assert!(!judged.findings.iter().any(|f| f.0.starts_with("surviving-mutants")), "{:?}", judged.findings);
}

#[test]
fn a_pytest_configuration_that_cannot_be_stat_ed_leaves_the_tests_under_another_judged() {
    let repo = Repo::with(&[
        ("gate.toml", GATE_TOML),
        ("tests/a/pytest.ini", b"[pytest]\n"),
        ("calc.py", b"def add(a, b):\n    return a - b\n"),
    ]);
    repo.put("calc.py", b"def add(a, b):\n    return a + b\n");
    // Each check finds something only where it ran them: test_wrong fails every rerun, and test_other passes at the
    // base and runs none of the change.
    let test = b"from calc import add\n\n\ndef test_wrong():\n    assert add(1, 2) == 4\n\n\n\
                 def test_other():\n    assert 1 + 1 == 2\n";
    repo.put("tests/a/test_a.py", test);
    repo.put("tests/b/test_b.py", test);
    loop_at(&repo, "tests/b/tox.ini");
    let python = common::python();
    let judged = judge(&repo, &["--python".as_ref(), python.as_ref()], false);
    assert_eq!((judged.exit_code, &judged.conditions), (0, &vec![]));
    let why = format!("cannot stat pytest's configuration `tests/b/tox.ini`: {LOOP}");
    let rerun = judged.said("flaky-tests not-rerun", "", "warning");
    assert_eq!(rerun, [format!("{why}; the changed tests it may configure were not rerun.")]);
    let wrong = judged.said("flaky-tests failed-every-run", "tests/a/test_a.py", "warning");
    assert!(matches!(&wrong[..], [said] if said.contains("`test_wrong`")), "{:?}", judged.findings);
    let at_base = judged.said("passes-at-base not-run", "", "warning");
    assert_eq!(at_base, [format!("{why}; the changed tests it may configure were not run at the base.")]);
    let passed = judged.said("passes-at-base passes-at-base", "tests/a/test_a.py", "warning");
    assert!(matches!(&passed[..], [said] if said.contains("`test_other`")), "{:?}", judged.findings);
    let reach = judged.said("misses-change not-run", "tests/b/test_b.py", "warning");
    assert!(reach.len() == 2 && reach.iter().all(|said| said.contains(&why)), "{:?}", judged.findings);
    let missed = judged.said("misses-change misses-change", "tests/a/test_a.py", "warning");
    assert!(matches!(&missed[..], [said] if said.contains("`test_other`")), "{:?}", judged.findings);
}

#[test]
fn a_pytest_configuration_that_cannot_be_stat_ed_is_to_weigh_for_mutmut_too() {
    let rules = b"[tool.mutmut]\nsource_paths = [\"calc.py\"]\npytest_add_cli_args_test_selection = [\"tests/\"]\n";
    let repo = Repo::with(&[
        ("gate.toml", GATE_TOML),
        ("pyproject.toml", rules),
        ("calc.py", b"def add(a, b):\n    return b + a\n"),
        ("tests/test_calc.py", b"from calc import add\n\n\ndef test_add():\n    assert add(1, 2) == 3\n"),
    ]);
    repo.put("calc.py", b"def add(a, b):\n    return a + b\n");
    loop_at(&repo, "tests/pytest.ini");
    let python = common::python();
    let judged = judge(&repo, &["--python".as_ref(), python.as_ref()], false);
    assert_eq!((judged.exit_code, &judged.conditions), (0, &vec![]));
    let why = format!("cannot stat pytest's configuration `tests/pytest.ini`: {LOOP}");
    let mutants = judged.said("surviving-mutants not-run", "", "warning");
    assert!(matches!(&mutants[..], [said] if said.contains(&why)), "{:?}", judged.findings);
}
