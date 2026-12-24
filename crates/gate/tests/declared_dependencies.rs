//! The declared-dependencies check on a real git repository's change (src/declared_dependencies.rs), with the
//! workspace's own deptry (common::python) and the cargo-machete on PATH. The packages a project's Python has
//! installed are distributions written by hand into a directory outside the repository that PYTHONPATH names, so that
//! deptry reads their metadata as it reads an installed package's.

use std::path::{Path, PathBuf};

use gate::{declared_dependencies, Change, Settings, Sources};

use common::{fake_python, python_after, Repo};

mod common;

/// A Python project's manifest declaring `dependencies`, each a PEP 508 requirement on a line of its own, from line 5
/// on, and with `more` after them.
fn pyproject(dependencies: &[&str], more: &str) -> String {
    let listed: String = dependencies.iter().map(|d| format!("    \"{d}\",\n")).collect();
    format!("[project]\nname = \"app\"\nversion = \"0\"\ndependencies = [\n{listed}]\n{more}")
}

/// A crate's manifest whose `[dependencies]` are `runtime`, from line 7 on, and whose `[dev-dependencies]` are `dev`,
/// each a `name = "version"` line.
fn cargo_toml(runtime: &[&str], dev: &[&str]) -> String {
    let lines = |names: &[&str]| names.iter().map(|n| format!("{n} = \"1\"\n")).collect::<String>();
    format!(
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\n{}\n[dev-dependencies]\n{}",
        lines(runtime),
        lines(dev)
    )
}

/// A directory outside `repo` holding the distributions `installed`, each (name, the top-level modules it installs,
/// the distributions it requires), as an installer leaves them: a `.dist-info` with its metadata and the modules'
/// packages.
fn site_packages(repo: &Repo, installed: &[(&str, &[&str], &[&str])]) -> PathBuf {
    let site = repo.outside.join("site-packages");
    for (name, modules, requires) in installed {
        let dist_info = site.join(format!("{name}-1.0.dist-info"));
        std::fs::create_dir_all(&dist_info).unwrap();
        let requires: String = requires.iter().map(|r| format!("Requires-Dist: {r}\n")).collect();
        std::fs::write(
            dist_info.join("METADATA"),
            format!("Metadata-Version: 2.1\nName: {name}\nVersion: 1.0\n{requires}"),
        )
        .unwrap();
        std::fs::write(dist_info.join("top_level.txt"), modules.join("\n")).unwrap();
        for module in *modules {
            std::fs::create_dir_all(site.join(module)).unwrap();
            std::fs::write(site.join(module).join("__init__.py"), "").unwrap();
        }
    }
    site
}

/// The workspace's Python, with deptry, that also finds the packages of `site` ([`site_packages`]).
fn python_with(repo: &Repo, site: &Path) -> PathBuf {
    python_after(repo, &format!("export PYTHONPATH='{}'", site.display()))
}

/// The path, line, rule and message of each finding of the check on the change from HEAD to the working tree, every
/// file in it tracked, by the default settings, with `python` as the project's Python.
fn found(repo: &Repo, python: &Path) -> Vec<(String, Option<u32>, String, String)> {
    repo.git(&["add", "-A"]);
    let change = Change::from_tree(&repo.repo, "HEAD", Settings::default(), Some(python)).unwrap();
    let sources = Sources::read(&change).unwrap();
    let findings = declared_dependencies(&sources).unwrap();
    assert!(findings.iter().all(|f| f.severity == "warning"), "{findings:?}");
    let shown = |f: gate::Finding| (f.path.unwrap().to_string_lossy().into_owned(), f.line, f.rule, f.message);
    findings.into_iter().map(shown).collect()
}

/// The (path, line, rule) of each of `findings`.
fn places(findings: &[(String, Option<u32>, String, String)]) -> Vec<(&str, Option<u32>, &str)> {
    findings.iter().map(|(path, line, rule, _)| (path.as_str(), *line, rule.as_str())).collect()
}

#[test]
fn a_python_dependency_added_and_never_imported_is_found_at_its_line() {
    // A1.
    let repo = Repo::with(&[
        ("pyproject.toml", pyproject(&["requests"], "").as_bytes()),
        ("app/__init__.py", b"import requests\n"),
    ]);
    let site = site_packages(&repo, &[("requests", &["requests"], &[]), ("attrs", &["attr"], &[])]);
    repo.put("pyproject.toml", pyproject(&["requests", "attrs>=23 ; python_version > '3'"], "").as_bytes());
    let found = found(&repo, &python_with(&repo, &site));
    assert_eq!(places(&found), [("pyproject.toml", Some(6), "unused")]);
    assert_eq!(
        found[0].3,
        "`attrs` is a dependency the change adds that no file of the project imports, as deptry reads it."
    );
}

#[test]
fn a_dependency_added_with_its_import_is_none_whatever_its_import_name() {
    // A2: PyYAML installs `yaml`, which deptry learns from its metadata.
    let repo = Repo::with(&[("pyproject.toml", pyproject(&[], "").as_bytes()), ("app/__init__.py", b"X = 1\n")]);
    let site = site_packages(&repo, &[("PyYAML", &["yaml"], &[]), ("requests", &["requests"], &[])]);
    repo.put("pyproject.toml", pyproject(&["PyYAML>=6", "requests[socks]"], "").as_bytes());
    repo.put("app/__init__.py", b"import requests\nimport yaml\n\nX = 1\n");
    assert_eq!(found(&repo, &python_with(&repo, &site)), []);
}

#[test]
fn an_import_added_of_a_package_only_another_dependency_brings_in_is_found_at_its_line() {
    // A3: urllib3 is installed, as requests requires it, and the project does not declare it.
    let repo = Repo::with(&[
        ("pyproject.toml", pyproject(&["requests"], "").as_bytes()),
        ("app/__init__.py", b"import requests\n"),
        ("app/old.py", b"import urllib3\n"),
    ]);
    let site = site_packages(&repo, &[("requests", &["requests"], &["urllib3"]), ("urllib3", &["urllib3"], &[])]);
    repo.put("app/__init__.py", b"import requests\nimport urllib3\nimport nowhere_installed\n");
    // An import in the tests is the tests' business, not the project's runtime dependencies'.
    repo.put("tests/test_app.py", b"import urllib3\n");
    let found = found(&repo, &python_with(&repo, &site));
    assert_eq!(
        places(&found),
        [("app/__init__.py", Some(2), "undeclared"), ("app/__init__.py", Some(3), "undeclared")]
    );
    assert_eq!(
        found[0].3,
        "`urllib3` is imported, but `pyproject.toml` does not declare it: it is installed only as another package's \
         dependency."
    );
    assert_eq!(found[1].3, "`nowhere_installed` is imported, but `pyproject.toml` does not declare it.");
}

#[test]
fn dev_optional_and_build_dependencies_and_one_already_at_the_base_are_none() {
    // A4.
    let base = pyproject(&["requests", "unused-at-base"], "");
    let repo = Repo::with(&[("pyproject.toml", base.as_bytes()), ("app/__init__.py", b"import requests\n")]);
    let site = site_packages(&repo, &[("requests", &["requests"], &[])]);
    let more =
        "\n[project.optional-dependencies]\nfast = [\"orjson\"]\n\n[dependency-groups]\ndev = [\"pytest-xdist\"]\n\n\
                [build-system]\nrequires = [\"hatchling\"]\nbuild-backend = \"hatchling.build\"\n\n\
                [project.entry-points.\"app.plugins\"]\nextra = \"app_extra:Plugin\"\n";
    repo.put("pyproject.toml", pyproject(&["requests", "unused-at-base"], more).as_bytes());
    repo.put("app/__init__.py", b"import requests\n\nX = 1\n");
    assert_eq!(found(&repo, &python_with(&repo, &site)), []);
}

#[test]
fn a_dependency_moved_to_another_line_or_renamed_manifest_is_not_added() {
    let repo =
        Repo::with(&[("old/pyproject.toml", pyproject(&["Unused.Thing"], "").as_bytes()), ("old/app.py", b"X = 1\n")]);
    let site = site_packages(&repo, &[]);
    repo.git(&["mv", "old", "new"]);
    repo.put("new/pyproject.toml", pyproject(&["zzz-other", "unused_thing"], "").as_bytes());
    let found = found(&repo, &python_with(&repo, &site));
    assert_eq!(places(&found), [("new/pyproject.toml", Some(5), "unused")]);
}

#[test]
fn a_project_the_change_adds_no_dependency_or_code_to_is_not_judged() {
    let repo = Repo::with(&[
        ("pyproject.toml", pyproject(&["never-imported"], "").as_bytes()),
        ("app/__init__.py", b"import os\n"),
        ("tests/test_app.py", b"import app\n"),
        ("tests/fixture/pyproject.toml", pyproject(&[], "").as_bytes()),
    ]);
    // A fixture project, among the tests' support files, is none either.
    repo.put("tests/fixture/pyproject.toml", pyproject(&["fixture-only"], "").as_bytes());
    repo.put("tests/test_app.py", b"import app\nimport undeclared_in_a_test\n");
    repo.put("README.md", b"words\n");
    let never = fake_python(&repo, "echo 'ran' >&2; exit 3");
    assert_eq!(found(&repo, &never), []);
}

#[test]
fn a_python_without_deptry_is_a_not_run_finding_on_the_project() {
    let repo = Repo::with(&[("pyproject.toml", pyproject(&[], "").as_bytes()), ("app.py", b"X = 1\n")]);
    repo.put("app.py", b"import os\n\nX = 1\n");
    let python = fake_python(&repo, "echo '/usr/bin/python3: No module named deptry' >&2; exit 1");
    let found = found(&repo, &python);
    assert_eq!(places(&found), [("pyproject.toml", None, "not-run")]);
    assert_eq!(
        found[0].3,
        "`deptry` wrote no report, as when the project's Python does not have it: /usr/bin/python3: No module named \
         deptry; the dependencies it declares were not judged."
    );
}

#[test]
fn a_manifest_the_change_breaks_is_a_not_run_finding_and_one_it_leaves_alone_is_none() {
    let repo = Repo::with(&[
        ("pyproject.toml", pyproject(&[], "").as_bytes()),
        ("broken/Cargo.toml", b"[package\n"),
        ("app.py", b"X = 1\n"),
    ]);
    repo.put("pyproject.toml", b"[project\n");
    let never = fake_python(&repo, "exit 3");
    let found = found(&repo, &never);
    assert_eq!(places(&found), [("pyproject.toml", None, "not-run")]);
    assert!(found[0].3.starts_with("it does not read as a manifest: "), "{}", found[0].3);
}

#[test]
fn a_crate_dependency_added_and_never_used_is_found_and_a_dev_or_used_one_is_none() {
    // A5.
    let lib = "pub fn parse(s: &str) -> bool {\n    regex::Regex::new(s).is_ok()\n}\n";
    let repo = Repo::with(&[
        ("Cargo.toml", cargo_toml(&[], &[]).as_bytes()),
        ("src/lib.rs", b"pub fn parse(s: &str) -> bool {\n    s.is_empty()\n}\n"),
    ]);
    repo.put("Cargo.toml", cargo_toml(&["regex", "serde"], &["proptest"]).as_bytes());
    repo.put("src/lib.rs", lib.as_bytes());
    let never = fake_python(&repo, "exit 3");
    let found = found(&repo, &never);
    assert_eq!(places(&found), [("Cargo.toml", Some(8), "unused")]);
    assert_eq!(
        found[0].3,
        "`serde` is a dependency the change adds that no code of the crate uses, as cargo-machete reads it."
    );
}

#[test]
fn a_crate_s_dependencies_are_read_from_its_own_manifest_in_any_form() {
    let base =
        "[package]\nname = \"inner\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\nregex = \"1\"\n";
    let repo =
        Repo::with(&[("crates/inner/Cargo.toml", base.as_bytes()), ("crates/inner/src/lib.rs", b"use regex as _;\n")]);
    let now = format!(
        "{base}renamed = {{ package = \"serde\", version = \"1\" }}\n\n[dependencies.libc]\nversion = \"0.2\"\n\n\
         [target.'cfg(unix)'.dependencies]\nnix = \"0.29\"\n\n[build-dependencies]\ncc = \"1\"\n"
    );
    repo.put("crates/inner/Cargo.toml", now.as_bytes());
    let never = fake_python(&repo, "exit 3");
    let found = found(&repo, &never);
    assert_eq!(
        places(&found),
        [("crates/inner/Cargo.toml", Some(8), "unused"), ("crates/inner/Cargo.toml", Some(10), "unused")]
    );
}

#[test]
fn the_gate_lists_the_findings_to_weigh_under_the_check_s_name() {
    // A1, through the binary and its reports.
    let repo = Repo::with(&[
        common::NO_PYTHON_LINTERS,
        ("pyproject.toml", pyproject(&[], "").as_bytes()),
        ("app.py", b"X = 1\n"),
    ]);
    let site = site_packages(&repo, &[]);
    repo.put("pyproject.toml", pyproject(&["never-imported"], "").as_bytes());
    repo.git(&["add", "-A"]);
    let python = python_with(&repo, &site);
    let quality = repo.outside.join("quality.md");
    let done = repo.gate("HEAD", &["--python".as_ref(), python.as_os_str(), "--out".as_ref(), quality.as_os_str()]);
    assert_eq!(done.status.code(), Some(0), "{}", String::from_utf8_lossy(&done.stderr));
    let report: serde_json::Value =
        serde_json::from_slice(&std::fs::read(repo.outside.join("quality.json")).unwrap()).unwrap();
    let ours: Vec<&serde_json::Value> =
        report["findings"].as_array().unwrap().iter().filter(|f| f["check"] == "declared-dependencies").collect();
    assert_eq!(ours.len(), 1, "{ours:?}");
    assert_eq!(ours[0]["path"], "pyproject.toml");
    assert_eq!(ours[0]["line"], 5);
    assert_eq!(ours[0]["rule"], "declared-dependencies unused");
    assert_eq!(ours[0]["fails"], false);
    let text = std::fs::read_to_string(&quality).unwrap();
    assert!(
        text.contains("`pyproject.toml:5` warning declared-dependencies unused: `never-imported` is a dependency"),
        "{text}"
    );
}

#[test]
fn a_file_s_imports_are_judged_by_the_nearest_project_above_it() {
    // tools/pyproject.toml holds a linter's settings alone, so tools/x.py is the top project's code.
    let repo = Repo::with(&[
        ("pyproject.toml", pyproject(&[], "").as_bytes()),
        ("sub/pyproject.toml", pyproject(&[], "").as_bytes()),
        ("sub/inner.py", b"X = 1\n"),
        ("tools/pyproject.toml", b"[tool.ruff]\n"),
        ("tools/x.py", b"X = 1\n"),
    ]);
    let site = site_packages(&repo, &[]);
    repo.put("sub/inner.py", b"import missing_inner\n");
    repo.put("tools/x.py", b"import missing_outer\n");
    let found = found(&repo, &python_with(&repo, &site));
    assert_eq!(places(&found), [("sub/inner.py", Some(1), "undeclared"), ("tools/x.py", Some(1), "undeclared")]);
    assert!(found[0].3.contains("`sub/pyproject.toml` does not declare"), "{}", found[0].3);
    assert!(found[1].3.contains("but `pyproject.toml` does not declare"), "{}", found[1].3);
}

#[test]
fn a_crate_change_whose_added_dependencies_are_all_used_is_none() {
    // cargo-machete prints `{}`, with no list of crates, when it finds nothing unused (cross-review 74, F1).
    let repo = Repo::with(&[("Cargo.toml", cargo_toml(&[], &[]).as_bytes()), ("src/lib.rs", b"pub fn f() {}\n")]);
    repo.put("Cargo.toml", cargo_toml(&["regex"], &[]).as_bytes());
    repo.put("src/lib.rs", b"pub fn f() {\n    let _ = regex::Regex::new(\"a\");\n}\n");
    assert_eq!(found(&repo, &fake_python(&repo, "exit 3")), []);
}

#[test]
fn each_crate_a_change_adds_dependencies_to_is_judged_alone() {
    // The top crate holds another below it, which cargo-machete would also report from the top (cross-review 74, F2).
    let inner = "[package]\nname = \"inner\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\n";
    let repo = Repo::with(&[
        ("Cargo.toml", cargo_toml(&[], &[]).as_bytes()),
        ("src/lib.rs", b"pub fn f() {}\n"),
        ("crates/inner/Cargo.toml", inner.as_bytes()),
        ("crates/inner/src/lib.rs", b"pub fn g() {}\n"),
        ("crates/other/Cargo.toml", inner.replace("inner", "other").as_bytes()),
        ("crates/other/src/lib.rs", b"pub fn h() {}\n"),
    ]);
    repo.put("Cargo.toml", cargo_toml(&["serde"], &[]).as_bytes());
    repo.put("crates/inner/Cargo.toml", format!("{inner}libc = \"0.2\"\n").as_bytes());
    let other = inner.replace("inner", "other");
    repo.put("crates/other/Cargo.toml", format!("{other}itoa = \"1\"\n").as_bytes());
    let found = found(&repo, &fake_python(&repo, "exit 3"));
    assert_eq!(
        places(&found),
        [
            ("Cargo.toml", Some(7), "unused"),
            ("crates/inner/Cargo.toml", Some(7), "unused"),
            ("crates/other/Cargo.toml", Some(7), "unused")
        ]
    );
}

#[test]
fn a_nested_project_s_imports_do_not_use_the_dependencies_of_the_project_around_it() {
    // cross-review 74, F4.
    let repo = Repo::with(&[
        ("pyproject.toml", pyproject(&[], "").as_bytes()),
        ("app.py", b"X = 1\n"),
        ("sub/pyproject.toml", pyproject(&["requests"], "").as_bytes()),
        ("sub/inner.py", b"import requests\n"),
    ]);
    let site = site_packages(&repo, &[("requests", &["requests"], &[])]);
    repo.put("pyproject.toml", pyproject(&["requests"], "").as_bytes());
    let found = found(&repo, &python_with(&repo, &site));
    assert_eq!(places(&found), [("pyproject.toml", Some(5), "unused")]);
}

#[test]
fn a_nested_pyproject_that_does_not_read_keeps_its_files_from_the_project_around_it() {
    // cross-review 74, F5.
    let repo = Repo::with(&[
        ("pyproject.toml", pyproject(&[], "").as_bytes()),
        ("app.py", b"X = 1\n"),
        ("sub/pyproject.toml", b"[project\n"),
        ("sub/inner.py", b"X = 1\n"),
    ]);
    repo.put("sub/inner.py", b"import only_sub_declares_it\n");
    assert_eq!(found(&repo, &fake_python(&repo, "exit 3")), []);
}

#[test]
fn a_project_s_own_configuration_of_the_tools_applies() {
    // The interface's N4 reading: the project's `[tool.deptry]` and `[package.metadata.cargo-machete]` (cross-review
    // 74, F9).
    let repo = Repo::with(&[
        ("pyproject.toml", pyproject(&[], "").as_bytes()),
        ("app.py", b"X = 1\n"),
        ("c/Cargo.toml", cargo_toml(&[], &[]).replace("\"app\"", "\"c\"").as_bytes()),
        ("c/src/lib.rs", b"pub fn f() {}\n"),
    ]);
    let site = site_packages(&repo, &[]);
    let ignore = "\n[tool.deptry.per_rule_ignores]\nDEP002 = [\"never-imported\"]\n";
    repo.put("pyproject.toml", pyproject(&["never-imported"], ignore).as_bytes());
    let crate_toml = cargo_toml(&["serde"], &[]).replace("\"app\"", "\"c\"");
    repo.put(
        "c/Cargo.toml",
        format!("{crate_toml}\n[package.metadata.cargo-machete]\nignored = [\"serde\"]\n").as_bytes(),
    );
    assert_eq!(found(&repo, &python_with(&repo, &site)), []);
}

#[test]
fn a_project_s_own_excludes_still_apply_beside_its_nested_projects() {
    // deptry takes a pattern given on its command line in place of the project's own (cross-review 74, F10).
    let tool = "\n[tool.deptry]\nextend_exclude = [\"scripts\"]\n";
    let repo = Repo::with(&[
        ("pyproject.toml", pyproject(&[], tool).as_bytes()),
        ("app.py", b"X = 1\n"),
        ("scripts/a.py", b"X = 1\n"),
        ("sub/pyproject.toml", pyproject(&[], "").as_bytes()),
        ("sub/b.py", b"X = 1\n"),
    ]);
    std::fs::set_permissions(repo.repo.join("pyproject.toml"), std::os::unix::fs::PermissionsExt::from_mode(0o444))
        .unwrap();
    let site = site_packages(&repo, &[]);
    repo.put("scripts/a.py", b"import zzz_undeclared\n");
    repo.put("app.py", b"import yyy_undeclared\n");
    let found = found(&repo, &python_with(&repo, &site));
    assert_eq!(places(&found), [("app.py", Some(1), "undeclared")]);
}

/// A project at the top and one in sub/ whose pyproject.toml is a link to itself, at the base when `at_base`, else as
/// the change leaves it.
fn project_around_a_loop(at_base: bool) -> Repo {
    let repo = Repo::with(&[
        ("pyproject.toml", pyproject(&[], "").as_bytes()),
        ("app.py", b"X = 1\n"),
        ("sub/pyproject.toml", pyproject(&[], "").as_bytes()),
        ("sub/sub.py", b"X = 1\n"),
        ("sub/tests/test_sub.py", b"def test_x():\n    assert 1 + 1 == 2\n"),
    ]);
    std::fs::remove_file(repo.repo.join("sub/pyproject.toml")).unwrap();
    std::os::unix::fs::symlink("pyproject.toml", repo.repo.join("sub/pyproject.toml")).unwrap();
    if at_base {
        repo.commit(&[], "a loop");
    }
    repo
}

#[test]
fn a_manifest_that_cannot_be_stat_ed_is_a_not_run_finding_and_keeps_its_files_from_the_project_around_it() {
    for at_base in [false, true] {
        let repo = project_around_a_loop(at_base);
        repo.put("sub/sub.py", b"import os\n\nX = 1\n");
        let found = found(&repo, &fake_python(&repo, "exit 3"));
        assert_eq!(places(&found), [("sub/pyproject.toml", None, "not-run")], "at the base: {at_base}");
        assert_eq!(
            found[0].3,
            "cannot stat `sub/pyproject.toml`: Too many levels of symbolic links (os error 40); the dependencies it \
             declares were not judged."
        );
    }
}

#[test]
fn a_manifest_the_base_cannot_stat_either_is_named_beside_a_dependency_its_files_may_use() {
    let repo = project_around_a_loop(true);
    repo.put("sub/sub.py", b"import never_imported\n\nX = 1\n");
    repo.commit(&[], "an import below the loop");
    repo.put("pyproject.toml", pyproject(&["never-imported"], "").as_bytes());
    let found = found(&repo, &python_with(&repo, &site_packages(&repo, &[])));
    assert_eq!(places(&found), [("pyproject.toml", Some(5), "unused"), ("sub/pyproject.toml", None, "not-run")]);
}

#[test]
fn a_manifest_the_base_cannot_stat_either_is_no_finding_where_nothing_judged_turns_on_it() {
    let repo = project_around_a_loop(true);
    // Code of the project around it, a test below it, and a line of code below it removed.
    repo.commit(&[("sub/more.py", b"X = 1\nY = 2\n")], "more code");
    repo.put("app.py", b"X = 2\n");
    repo.put("sub/tests/test_sub.py", b"import os\n\n\ndef test_x():\n    assert os.sep == \"/\"\n");
    repo.put("sub/more.py", b"X = 1\n");
    let found = found(&repo, &python_with(&repo, &site_packages(&repo, &[])));
    assert_eq!(places(&found), []);
}
