//! The slow-tests check over real git repositories, through the `gate` binary and its quality.json, judged by a JUnit
//! report handed to it with `--tests` whose cases carry made-up times.

use common::Repo;

mod common;

/// A finding of the check: its path, line and severity.
type Found = (String, u32, String);

/// The check's findings on the change from HEAD to the working tree of `repo`, every file in it tracked, judged by the
/// JUnit report holding `cases`, (`classname.name`, time) each, in the order quality.json lists them; and their
/// messages joined, for a failed assertion to show.
fn findings(repo: &Repo, cases: &[(&str, Option<&str>)]) -> (Vec<Found>, String) {
    let cases: String = cases
        .iter()
        .map(|(case, time)| {
            let (class, name) = case.rsplit_once('.').unwrap();
            let time = time.map_or(String::new(), |t| format!(" time=\"{t}\""));
            format!("<testcase classname=\"{class}\" name=\"{name}\"{time}/>")
        })
        .collect();
    let report = repo.outside.join("junit.xml");
    std::fs::write(&report, format!("<testsuites><testsuite>{cases}</testsuite></testsuites>")).unwrap();
    repo.git(&["add", "-A"]);
    let json = repo.outside.join("quality.json");
    let mut command = repo.gate_command("HEAD");
    command.arg("--json").arg(&json).args(["--mutation-budget", "1", "--base-run-budget", "1"]);
    let done = command.arg("--tests").arg(&report).output().unwrap();
    assert!(matches!(done.status.code(), Some(0 | 1)), "{}", String::from_utf8_lossy(&done.stderr));
    let quality: serde_json::Value = serde_json::from_slice(&std::fs::read(&json).unwrap()).unwrap();
    let (mut out, mut said) = (vec![], String::new());
    for f in quality["findings"].as_array().unwrap().iter().filter(|f| f["rule"] == "slow-tests") {
        let line = u32::try_from(f["line"].as_u64().unwrap()).unwrap();
        out.push((f["path"].as_str().unwrap().into(), line, f["severity"].as_str().unwrap().into()));
        said.push_str(&format!("{}\n", f["message"].as_str().unwrap()));
    }
    (out, said)
}

/// A repository of a Python module and a Go module, whose Python test `test_old` the change keeps as it was, and to
/// whose tests it adds `test_slow`, `test_quick`, `test_params`, parametrized by 1 and 2, `test_untimed` and the Go
/// `TestSlow`.
fn changed_repo() -> Repo {
    let repo = Repo::with(&[
        ("gate.toml", &b"[linters]\nruff = []\nmypy = []\ngolangci-lint = []\n"[..]),
        ("calc.py", b"def add(a, b):\n    return a + b\n"),
        ("tests/test_calc.py", b"import pytest\n\n\ndef test_old():\n    assert True\n"),
        ("go.mod", b"module example.com/calc\n\ngo 1.22\n"),
        ("sub/calc.go", b"package calc\n"),
    ]);
    let tests = "import pytest\n\n\ndef test_old():\n    assert True\n\n\ndef test_slow():\n    assert True\n\n\n\
                 def test_quick():\n    assert True\n\n\n@pytest.mark.parametrize(\"n\", [1, 2])\n\
                 def test_params(n):\n    assert n\n\n\ndef test_untimed():\n    assert True\n";
    repo.put("tests/test_calc.py", tests.as_bytes());
    let go = "package calc\n\nimport \"testing\"\n\nfunc TestSlow(t *testing.T) {\n\
              \tt.Run(\"one\", func(t *testing.T) {})\n\tt.Run(\"two\", func(t *testing.T) {})\n}\n";
    repo.put("sub/calc_test.go", go.as_bytes());
    repo
}

/// The cases of [`changed_repo`]'s report: `test_old`, `test_slow` and the Go test over 5 seconds, the Go test's
/// subtests each under it, as are the parameter sets of `test_params`, which sum to more.
const CASES: &[(&str, Option<&str>)] = &[
    ("tests.test_calc.test_old", Some("9.0")),
    ("tests.test_calc.test_slow", Some("6.5")),
    ("tests.test_calc.test_quick", Some("0.2")),
    ("tests.test_calc.test_params[1]", Some("3")),
    ("tests.test_calc.test_params[2]", Some("3")),
    ("tests.test_calc.test_untimed", None),
    ("example.com/calc/sub.TestSlow", Some("7.25")),
    ("example.com/calc/sub.TestSlow/one", Some("3")),
    ("example.com/calc/sub.TestSlow/two", Some("4.25")),
];

#[test]
fn changed_tests_whose_longest_case_is_over_the_limit_are_found() {
    let repo = changed_repo();
    let (found, said) = findings(&repo, CASES);
    let expected =
        [("sub/calc_test.go".into(), 5, "warning".into()), ("tests/test_calc.py".into(), 8, "warning".into())];
    assert_eq!(found, expected, "{said}");
    assert!(said.contains("`test_slow` ran for 6.5 seconds, over the 5 seconds"), "{said}");
    assert!(said.contains("`TestSlow` ran for 7.25 seconds"), "{said}");
}

#[test]
fn gate_toml_sets_the_limit() {
    let repo = changed_repo();
    repo.put("gate.toml", b"[linters]\nruff = []\nmypy = []\ngolangci-lint = []\n\n[budgets]\nchanged-test = 7\n");
    let (found, said) = findings(&repo, CASES);
    assert_eq!(found, [("sub/calc_test.go".into(), 5, "warning".into())], "{said}");
    assert!(said.contains("over the 7 seconds"), "{said}");
}

#[test]
fn a_time_over_the_limit_by_less_than_its_rounding_is_not_over_it() {
    let repo = changed_repo();
    let (found, said) = findings(&repo, &[("tests.test_calc.test_slow", Some("5.004"))]);
    assert_eq!(found, [], "{said}");
}

#[test]
fn a_rust_test_takes_no_time_from_a_namesake_in_another_target() {
    let adds = "#[test]\nfn adds() {\n    assert_eq!(1 + 1, 2);\n}\n";
    let lib = "pub fn add(a: i32, b: i32) -> i32 {\n    a + b\n}\n";
    let tests =
        "#[test]\nfn adds() {\n    assert_eq!(2 + 2, 4);\n}\n\n#[test]\nfn slow() {\n    assert_eq!(1, 1);\n}\n";
    let files = [("src/lib.rs", lib), ("tests/a.rs", adds), ("tests/b.rs", adds)];
    let repo = Repo::calc_package(&files, &[("tests/a.rs", tests)]);
    // Only tests/b.rs's `adds` ran, the slow one; its path in its target is tests/a.rs's.
    let (found, said) = findings(&repo, &[("calc::b.adds", Some("30")), ("calc::a.slow", Some("8"))]);
    assert_eq!(found, [("tests/a.rs".into(), 7, "warning".into())], "{said}");
}

#[test]
fn a_rust_test_is_judged_by_the_case_of_its_whole_path_in_its_target() {
    let test = |body: &str| {
        format!("\n#[cfg(test)]\nmod tests {{\n    #[test]\n    fn adds() {{\n        {body}\n    }}\n}}\n")
    };
    let (before, after) = (test("assert!(true);"), test("assert!(1 < 2);"));
    let (lib_before, lib_after) = (format!("mod calc;\n{before}"), format!("mod calc;\n{after}"));
    let files = [("src/lib.rs", lib_before.as_str()), ("src/calc.rs", before.as_str())];
    let changed = [("src/lib.rs", lib_after.as_str()), ("src/calc.rs", after.as_str())];
    let repo = Repo::calc_package(&files, &changed);
    // src/lib.rs's `tests::adds` ends src/calc.rs's `calc::tests::adds`; only the second is slow.
    let (found, said) = findings(&repo, &[("calc.tests::adds", Some("0.1")), ("calc.calc::tests::adds", Some("30"))]);
    assert_eq!(found, [("src/calc.rs".into(), 5, "warning".into())], "{said}");
}

#[test]
fn a_test_two_reports_hold_is_judged() {
    let repo = changed_repo();
    // Two commands that both run the test: one test, twice.
    let twice = [("tests.test_calc.test_slow", Some("6.5")), ("tests.test_calc.test_slow", Some("6.5"))];
    let (found, said) = findings(&repo, &twice);
    assert_eq!(found, [("tests/test_calc.py".into(), 8, "warning".into())], "{said}");
}

/// The findings on a change to `changed`'s `test_slow`, in a tree whose base holds an unchanged `namesake` of the
/// same file name with its own `test_slow`, and whose gate.toml says `test_files`, when the report holds one case for
/// that name, 30 seconds long, named from the file's own directory as pytest names both files' cases.
fn namesake_findings(test_files: &str, changed: &str, namesake: &str) -> (Vec<Found>, String) {
    let test = b"def test_slow():\n    assert True\n";
    let gate_toml = format!("[linters]\nruff = []\nmypy = []\n{test_files}");
    let repo = Repo::with(&[("gate.toml", gate_toml.as_bytes()), (changed, &test[..]), (namesake, &test[..])]);
    repo.put(changed, b"def test_slow():\n    assert 1 + 1 == 2\n");
    let module = std::path::Path::new(changed).file_stem().unwrap().to_str().unwrap();
    findings(&repo, &[(&format!("{module}.test_slow"), Some("30"))])
}

#[test]
fn a_test_whose_case_another_file_could_give_is_not_judged() {
    let (found, said) = namesake_findings("", "a/test_calc.py", "b/test_calc.py");
    assert_eq!(found, [], "{said}");
    // Files gate.toml names, though pytest's default names are not theirs; judged when the other is no namesake.
    let check_files = "\n[test-files]\npython = [\"**/check_*.py\"]\n";
    let (found, said) = namesake_findings(check_files, "a/check_calc.py", "b/check_calc.py");
    assert_eq!(found, [], "{said}");
    let (found, said) = namesake_findings(check_files, "a/check_calc.py", "b/check_other.py");
    assert_eq!(found, [("a/check_calc.py".into(), 1, "warning".into())], "{said}");
}

#[test]
fn a_test_a_subclass_runs_is_not_judged_by_the_time_of_the_subclass_s_override() {
    let repo = Repo::with(&[("gate.toml", &b"[linters]\nruff = []\nmypy = []\n"[..]), ("calc.py", b"")]);
    repo.put("tests/contract.py", b"class TestContract:\n    def test_get(self):\n        assert self.get()\n");
    let memory =
        b"class TestMemory(TestContract):\n    def test_get(self):\n        wait()\n        super().test_get()\n";
    repo.put("tests/test_memory.py", memory);
    let (found, said) = findings(&repo, &[("tests.test_memory.TestMemory.test_get", Some("10"))]);
    assert_eq!(found, [("tests/test_memory.py".into(), 2, "warning".into())], "{said}");
}

/// The findings on a change that adds tests/contract.py, whose `TestContract` has a `test_get` at line 2, and
/// `files`, by a report whose cases, `classname.name` each, all ran 10 seconds.
fn contract_findings(files: &[(&str, &str)], cases: &[&str]) -> (Vec<Found>, String) {
    let repo = Repo::with(&[("gate.toml", &b"[linters]\nruff = []\nmypy = []\n"[..]), ("calc.py", b"")]);
    repo.put("tests/contract.py", b"class TestContract:\n    def test_get(self):\n        assert self.get()\n");
    for (path, source) in files {
        repo.put(path, source.as_bytes());
    }
    let cases: Vec<_> = cases.iter().map(|case| (*case, Some("10"))).collect();
    findings(&repo, &cases)
}

/// Whether `found` blames a test of tests/contract.py.
fn blames_contract(found: &[Found]) -> bool {
    found.iter().any(|(path, ..)| path == "tests/contract.py")
}

/// What [`contract_findings`] gives when `TestContract.test_get` is blamed, and nothing else.
fn contract_blamed() -> Vec<Found> {
    vec![("tests/contract.py".into(), 2, "warning".into())]
}

#[test]
fn a_slow_test_that_ran_only_in_classes_that_inherit_it_is_found() {
    let memory = "from tests.contract import TestContract\n\n\nclass TestMemory(TestContract):\n    pass\n";
    let aliased = "from tests import contract as c\n\n\nclass Base(c.TestContract):\n    pass\n\n\n\
                   class TestDisk(Base):\n    def get(self):\n        return 1\n";
    let files = [("tests/test_memory.py", memory), ("tests/test_disk.py", aliased)];
    let of_memory = "tests.test_memory.TestMemory.test_get";
    for cases in [&[of_memory][..], &[of_memory, "tests.test_disk.TestDisk.test_get"]] {
        let (found, said) = contract_findings(&files, cases);
        assert_eq!(found, contract_blamed(), "{cases:?}: {said}");
        assert!(said.contains("`TestContract.test_get` ran for 10 seconds"), "{said}");
    }
    // Beside a run that may be an override's, and a class of the same name in a file the case is not of.
    let calls_it = "from tests.contract import TestContract\n\n\nclass TestDisk(TestContract):\n    test_get = slow\n";
    let namesake = "class TestMemory:\n    test_get = slow\n";
    let files = [files[0], ("tests/test_disk.py", calls_it), ("tests/test_other.py", namesake)];
    let (found, said) = contract_findings(&files, &[of_memory, "tests.test_disk.TestDisk.test_get"]);
    assert_eq!(found, contract_blamed(), "{said}");
}

#[test]
fn a_test_is_not_blamed_for_the_time_of_what_a_subclass_may_run_in_its_place() {
    let other = ("tests/other.py", "class TestOther:\n    test_get = slow\n");
    let import = "from tests.contract import TestContract\n";
    for (shape, rest) in [
        ("a def", "class TestMemory(TestContract):\n    def test_get(self):\n        super().test_get()\n"),
        ("an assignment", "class TestMemory(TestContract):\n    test_get = slow\n"),
        ("an assignment from outside", "class TestMemory(TestContract):\n    pass\n\n\nTestMemory.test_get = slow\n"),
        (
            "a base by another name",
            "from tests.other import TestOther as Base\n\n\nclass TestMemory(Base, TestContract):\n    pass\n",
        ),
        ("a base outside the tree", "from lib import Base\n\n\nclass TestMemory(Base, TestContract):\n    pass\n"),
        ("a computed base", "class TestMemory(made(), TestContract):\n    pass\n"),
        (
            "two classes of the name",
            "class TestMemory(TestContract):\n    pass\n\n\nclass TestMemory(Base):\n    pass\n",
        ),
    ] {
        let memory = format!("{import}{rest}");
        let files = [other, ("tests/test_memory.py", &memory[..])];
        let (found, said) = contract_findings(&files, &["tests.test_memory.TestMemory.test_get"]);
        assert!(!blames_contract(&found), "{shape}: {said}");
    }
}

#[test]
fn a_test_of_a_class_whose_own_base_is_outside_the_tree_is_not_blamed() {
    let contract = "import abc\n\n\nclass TestContract(abc.ABC):\n    def test_get(self):\n        assert 1\n";
    let files = [("tests/contract.py", contract), ("tests/test_memory.py", MEMORY)];
    let (found, said) = contract_findings(&files, &["tests.test_memory.TestMemory.test_get"]);
    assert!(!blames_contract(&found), "{said}");
}

/// A test file whose `TestMemory` only inherits `TestContract`.
const MEMORY: &str = "from tests.contract import TestContract\n\n\nclass TestMemory(TestContract):\n    pass\n";

#[test]
fn a_case_that_only_one_file_fits_is_read_as_that_file_s_wherever_pytest_ran() {
    // From the tree's top and from tests/.
    for module in ["tests.test_memory", "test_memory"] {
        let files = [("tests/test_memory.py", MEMORY), ("tests/test_other.py", "")];
        let (found, said) = contract_findings(&files, &[&format!("{module}.TestMemory.test_get")]);
        assert_eq!(found, contract_blamed(), "{module}: {said}");
    }
}

#[test]
fn a_case_that_may_be_of_another_class_than_the_inheriting_one_blames_no_inherited_test() {
    let imports = "from pkg.shared import TestMemory\n";
    let nested = format!("{MEMORY}\n\nclass TestGroup(SharedGroup):\n    pass\n");
    for (shape, files, case) in [
        (
            "a file whose path the case holds more of",
            [("tests/test_memory.py", MEMORY), ("pkg/tests/test_memory.py", imports)],
            "pkg.tests.test_memory.TestMemory.test_get",
        ),
        (
            "a file at the top beside one the case names whole",
            [("test_memory.py", MEMORY), ("tests/test_memory.py", imports)],
            "tests.test_memory.TestMemory.test_get",
        ),
        (
            "two files whose paths end as the case opens",
            [("tests/test_memory.py", MEMORY), ("pkg/test_memory.py", imports)],
            "test_memory.TestMemory.test_get",
        ),
        (
            "a class in another, inherited from another file",
            [("tests/test_memory.py", &nested), ("tests/shared.py", "class SharedGroup:\n    pass\n")],
            "tests.test_memory.TestGroup.TestMemory.test_get",
        ),
    ] {
        let (found, said) = contract_findings(&files, &[case]);
        assert!(!blames_contract(&found), "{shape}: {said}");
    }
}

#[test]
fn a_test_a_helper_replaces_on_the_class_it_is_given_is_not_blamed() {
    for receiver in ["cls", "self", "target"] {
        let helper = format!("def install({receiver}):\n    {receiver}.test_get = slow\n");
        let memory = format!("{MEMORY}\n\ninstall(TestMemory)\n");
        let files = [("tests/helper.py", &helper[..]), ("tests/test_memory.py", &memory)];
        let (found, said) = contract_findings(&files, &["tests.test_memory.TestMemory.test_get"]);
        assert!(!blames_contract(&found), "{receiver}: {said}");
    }
}
