//! The findings a change causes off its own lines, through the `gate` binary with the real ruff and mypy on PATH: each
//! fails the gate when the same linter, run over the base, did not have it (src/linters_at_base.rs).

use std::os::unix::ffi::OsStrExt;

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
    gate_by(repo, &[])
}

/// As [`gate`], with `args` added to the command line.
fn gate_by(repo: &Repo, args: &[&str]) -> (i32, Value) {
    let mut command = repo.gate_command("HEAD");
    command.args(args);
    gate_run(repo, command)
}

/// The exit status of `command`, a [`Repo::gate_command`] of `repo`, and the quality.json it wrote.
fn gate_run(repo: &Repo, mut command: std::process::Command) -> (i32, Value) {
    let json = repo.outside.join("quality.json");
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
fn the_quality_file_lists_a_finding_on_an_older_line_and_one_on_an_added_line_under_one_heading() {
    let repo = repo(&[("f.py", "import os\n\nprint(os.sep)\n")]);
    repo.put("f.py", b"import os\n\nprint(f\"/\")\n");
    let done = repo.gate("HEAD", &[]);
    let quality = String::from_utf8(done.stdout).unwrap();
    assert_eq!(done.status.code(), Some(1), "{quality}");
    let issues = "\n## Issues\n\n\
                  1. `f.py:1` error ruff F401: `os` imported but unused\n\
                  2. `f.py:3` error ruff F541: f-string without any placeholders\n";
    assert!(quality.contains(issues), "{quality}");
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
fn every_finding_of_a_fingerprint_the_change_has_more_of_fails_each_saying_how_many_the_base_had() {
    let repo = repo(&[("f.py", "def f():\n    n = 1\n")]);
    repo.put("f.py", b"def f():\n    n = 1\ndef g():\n    n = 2\n");
    let (code, quality) = gate(&repo);
    assert_eq!(code, 1, "{quality:#}");
    let message = "Local variable `n` is assigned to but never used";
    let had = format!("{message} (the base had 1 findings like this one)");
    assert_eq!(
        findings(&quality, "ruff F841"),
        [("f.py", Some(2), had.as_str(), true), ("f.py", Some(4), had.as_str(), true)],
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

#[test]
fn a_finding_in_a_file_renamed_into_the_linter_s_globs_is_only_counted() {
    // gate.toml's globs take the file at its new path only; the base is read by the paths the change gives its files.
    let settings = "[linters]\nruff-format = []\ngitleaks = []\nmypy = []\nruff = [\"src/**/*.py\"]\n";
    let repo = Repo::with(&[("gate.toml", settings.as_bytes()), ("lib/util.py", b"import os\nx = 1\n")]);
    std::fs::create_dir(repo.repo.join("src")).unwrap();
    repo.git(&["mv", "lib/util.py", "src/util.py"]);
    let (code, quality) = gate(&repo);
    assert_eq!(code, 0, "{quality:#}");
    assert_eq!(findings(&quality, "ruff F401"), [], "{quality:#}");
    assert!(base_step(&quality).is_some(), "{quality:#}");
}

#[test]
fn a_finding_in_a_file_the_base_s_copy_lacks_is_only_counted() {
    let repo = repo(&[("b.py", "x = 1\n")]);
    link_to_ignored(&repo, "tests/test_a.py", "import os\n");
    repo.put("b.py", b"x = 1\ny = 2\n");
    let (code, quality) = gate(&repo);
    assert_eq!(code, 0, "{quality:#}");
    assert_eq!(findings(&quality, "ruff F401"), [], "{quality:#}");
    assert!(base_step(&quality).is_some(), "{quality:#}");
}

#[test]
fn a_file_marked_export_ignore_is_compared_as_any_other() {
    // test_old.py's F401 is the base's. The change breaks the call in test_new.py, which mypy types through lib.py.
    let repo = repo(&[
        (".gitattributes", "tests/** export-ignore\nlib.py export-ignore\n"),
        ("lib.py", "def area(w: int) -> int:\n    return w * w\n"),
        ("tests/test_old.py", "import os\n"),
        ("tests/test_new.py", "from lib import area\n\nprint(area(2))\n"),
    ]);
    repo.put("lib.py", b"def area(w: int, h: int) -> int:\n    return w * h\n");
    let (code, quality) = gate(&repo);
    assert_eq!(code, 1, "{quality:#}");
    assert_eq!(findings(&quality, "ruff F401"), [], "{quality:#}");
    let message = "Missing positional argument \"h\" in call to \"area\"";
    assert_eq!(findings(&quality, "mypy"), [("tests/test_new.py", Some(3), message, true)], "{quality:#}");
    assert_eq!(findings(&quality, "linters-at-base"), [], "{quality:#}");
}

#[test]
fn a_change_that_fixes_an_unresolved_import_is_still_compared_with_the_base() {
    // The base's misspelt `import utl` is an import-not-found the head lacks, which says nothing of what is missing
    // from the base's copy: the caller the change breaks still fails.
    let repo = repo(&[
        ("util.py", "U = 1\n"),
        ("lib.py", "def area(w: int) -> int:\n    return w * w\n"),
        ("main.py", "import utl\n\nprint(utl.U)\n"),
        ("caller.py", "from lib import area\n\nprint(area(2))\n"),
    ]);
    repo.put("main.py", b"import util\n\nprint(util.U)\n");
    repo.put("lib.py", b"def area(w: int, h: int) -> int:\n    return w * h\n");
    let (code, quality) = gate(&repo);
    assert_eq!(code, 1, "{quality:#}");
    let message = "Missing positional argument \"h\" in call to \"area\"";
    assert_eq!(findings(&quality, "mypy"), [("caller.py", Some(3), message, true)], "{quality:#}");
    assert_eq!(findings(&quality, "linters-at-base"), [], "{quality:#}");
}

/// The repository whose base tracks `ci` as `make_ci` makes it, and f.py with an F401 on a line no change touches,
/// whose working tree has a directory `ci` in its place holding the gate.toml and pyproject.toml that judge it, and a
/// line added to g.py; then the gate's exit status and quality.json, run with `--config ci/gate.toml`.
fn judged_by_ci_settings(make_ci: impl FnOnce(&Repo)) -> (Repo, i32, Value) {
    let repo = Repo::with(&[("f.py", b"import os\n"), ("g.py", b"x = 1\n")]);
    make_ci(&repo);
    repo.commit(&[], "ci");
    std::fs::remove_file(repo.repo.join("ci")).unwrap();
    repo.put("ci/gate.toml", b"[linters]\nruff-format = []\ngitleaks = []\nmypy = []\n");
    repo.put("ci/pyproject.toml", b"[tool.ruff]\n");
    repo.put("g.py", b"x = 1\ny = 2\n");
    let (code, quality) = gate_by(&repo, &["--config", "ci/gate.toml"]);
    (repo, code, quality)
}

/// Asserts that `quality` holds one `linters-at-base not-run` warning, of exactly that rule, saying the rules could
/// not be copied into the base's copy, and that the gate passed, ruff's F401 only counted.
fn the_rules_could_not_be_copied(code: i32, quality: &Value) {
    assert_eq!(code, 0, "{quality:#}");
    let all = quality["findings"].as_array().unwrap();
    let warnings: Vec<&Value> = all.iter().filter(|f| f["check"] == "linters-at-base").collect();
    assert_eq!(warnings.len(), 1, "{quality:#}");
    assert_eq!(warnings[0]["rule"], "linters-at-base not-run", "{quality:#}");
    let message = warnings[0]["message"].as_str().unwrap();
    assert!(message.starts_with("could not copy the rules into the base's copy: "), "{message}");
}

#[test]
fn the_rules_are_not_copied_through_a_link_the_base_tracks() {
    let (repo, code, quality) = judged_by_ci_settings(|repo| {
        let target = repo.outside.join("target");
        std::fs::create_dir_all(&target).unwrap();
        std::fs::write(target.join("pyproject.toml"), "kept\n").unwrap();
        std::os::unix::fs::symlink(&target, repo.repo.join("ci")).unwrap();
    });
    assert_eq!(std::fs::read_to_string(repo.outside.join("target/pyproject.toml")).unwrap(), "kept\n");
    the_rules_could_not_be_copied(code, &quality);
}

#[test]
fn the_rules_are_not_copied_where_the_base_has_a_file_on_the_way() {
    let (_repo, code, quality) = judged_by_ci_settings(|repo| repo.put("ci", b"a file\n"));
    the_rules_could_not_be_copied(code, &quality);
}

#[test]
fn mypy_s_config_file_dir_is_the_base_s_copy_in_the_base_run() {
    // mypy reads app.py alone and finds pkg.lib through mypy_path, which names src/ by $MYPY_CONFIG_FILE_DIR: from
    // the head's rules file, the base run would find the changed signature in the head's src/ and have the caller's
    // finding too.
    let settings = "[linters]\nruff-format = []\ngitleaks = []\nmypy = [\"app.py\"]\n";
    let repo = Repo::with(&[
        ("gate.toml", settings.as_bytes()),
        ("pyproject.toml", b"[tool.ruff]\n\n[tool.mypy]\nmypy_path = \"$MYPY_CONFIG_FILE_DIR/src\"\n"),
        ("src/pkg/__init__.py", b""),
        ("src/pkg/lib.py", b"def area(w: int) -> int:\n    return w * w\n"),
        ("app.py", b"from pkg.lib import area\n\nprint(area(2))\n"),
    ]);
    repo.put("src/pkg/lib.py", b"def area(w: int, h: int) -> int:\n    return w * h\n");
    let (code, quality) = gate(&repo);
    assert_eq!(code, 1, "{quality:#}");
    let message = "Missing positional argument \"h\" in call to \"area\"";
    assert_eq!(findings(&quality, "mypy"), [("app.py", Some(3), message, true)], "{quality:#}");
}

/// Asserts that the gate failed `repo`'s change, judged with `args` added, on f.py's F401 alone, at line 1 off the
/// lines the change added, with no `linters-at-base` warning: ruff was compared with the base.
fn fails_on_the_kept_import(repo: &Repo, args: &[&str]) {
    fails_on_the_kept_import_alone(gate_by(repo, args));
}

/// As [`fails_on_the_kept_import`], of a run's exit status and quality.json.
fn fails_on_the_kept_import_alone((code, quality): (i32, Value)) {
    assert_eq!(code, 1, "{quality:#}");
    assert_eq!(findings(&quality, "ruff F401"), [("f.py", Some(1), "`os` imported but unused", true)], "{quality:#}");
    assert_eq!(findings(&quality, "linters-at-base"), [], "{quality:#}");
}

/// The base's f.py with its import's one use, which the working tree removes.
const IMPORT_USED: (&str, &[u8]) = ("f.py", b"import os\n\nprint(os.sep)\n");
const IMPORT_UNUSED: &[u8] = b"import os\n\nprint(\"/\")\n";

#[test]
fn rules_in_a_directory_git_ignores_are_copied_into_the_base_s_copy() {
    let repo = Repo::with(&[IMPORT_USED, (".gitignore", b".ci/\n")]);
    repo.put(".ci/gate.toml", b"[linters]\nruff-format = []\ngitleaks = []\nmypy = []\n");
    repo.put(".ci/pyproject.toml", b"[tool.ruff]\n");
    repo.put("f.py", IMPORT_UNUSED);
    fails_on_the_kept_import(&repo, &["--config", ".ci/gate.toml"]);
}

#[test]
fn rules_are_copied_through_a_link_the_base_tracks_into_its_own_tree() {
    let repo = Repo::with(&[
        IMPORT_USED,
        ("ci/gate.toml", b"[linters]\nruff-format = []\ngitleaks = []\nmypy = []\n"),
        ("ci/pyproject.toml", b"[tool.ruff]\n"),
    ]);
    std::os::unix::fs::symlink("ci", repo.repo.join("config")).unwrap();
    repo.commit(&[], "config");
    repo.put("f.py", IMPORT_UNUSED);
    fails_on_the_kept_import(&repo, &["--config", "config/gate.toml"]);
}

#[test]
fn a_base_run_writes_no_report_into_the_judged_tree() {
    // mypy writes its JUnit report under the ignored build/ in the directory it runs in; the head's names the head's
    // new error, which the base's report would not.
    let repo = repo(&[
        ("pyproject.toml", "[tool.ruff]\n\n[tool.mypy]\njunit_xml = \"build/mypy.xml\"\n"),
        (".gitignore", "build/\n"),
        ("c.py", "n: int = \"s\"\n"),
        ("d.py", "x = 1\n"),
    ]);
    std::fs::create_dir(repo.repo.join("build")).unwrap();
    repo.put("d.py", b"x = 1\nm: str = 2\n");
    let (code, quality) = gate(&repo);
    assert_eq!(code, 1, "{quality:#}");
    assert!(base_step(&quality).is_some(), "{quality:#}");
    let report = std::fs::read_to_string(repo.repo.join("build/mypy.xml")).unwrap();
    assert!(report.contains("d.py"), "{report}");
}

#[test]
fn an_ignored_build_directory_holding_python_takes_no_report_from_a_base_run() {
    // setuptools leaves build/lib/ behind; nothing of build/ is in the base's copy, so the base's mypy cannot write
    // its report through to the working tree's.
    let repo = repo(&[
        ("pyproject.toml", "[tool.ruff]\n\n[tool.mypy]\njunit_xml = \"build/mypy.xml\"\n"),
        (".gitignore", "build/\n"),
        ("c.py", "n: int = \"s\"\n"),
        ("d.py", "x = 1\n"),
    ]);
    repo.put("build/lib/pkg/mod.py", b"x = 1\n");
    repo.put("d.py", b"x = 1\nm: str = 2\n");
    let (code, quality) = gate(&repo);
    assert_eq!(code, 1, "{quality:#}");
    let report = std::fs::read_to_string(repo.repo.join("build/mypy.xml")).unwrap();
    assert!(report.contains("d.py"), "{report}");
}

/// Commits to `repo` a link at `path` to a file of `contents` at its top that git ignores: the working tree reads the
/// file through the link, which in the base's copy leads nowhere.
fn link_to_ignored(repo: &Repo, path: &str, contents: &str) {
    repo.put(".gitignore", b"/untracked\n");
    repo.put("untracked", contents.as_bytes());
    let link = repo.repo.join(path);
    std::fs::create_dir_all(link.parent().unwrap()).unwrap();
    let up = "../".repeat(path.matches('/').count());
    std::os::unix::fs::symlink(format!("{up}untracked"), link).unwrap();
    repo.commit(&[], "a link to an ignored file");
}

/// Asserts that the gate passed `repo`'s change, its mypy findings only counted, with a `linters-at-base not-run`
/// warning whose message holds `why`.
fn passes_with_mypy_uncompared(repo: &Repo, why: &str) {
    let run = gate(repo);
    assert_eq!(findings(&run.1, "mypy"), [], "{:#}", run.1);
    passes_uncompared(run, why);
}

/// Asserts of a run's exit status and quality.json that the gate passed, with a `linters-at-base not-run` warning whose
/// message holds `why`.
fn passes_uncompared((code, quality): (i32, Value), why: &str) {
    assert_eq!(code, 0, "{quality:#}");
    let warnings = findings(&quality, "linters-at-base not-run");
    assert!(warnings.iter().any(|(_, _, message, fails)| !fails && message.contains(why)), "{quality:#}");
}

#[test]
fn an_ignored_module_in_a_package_the_change_renames_turns_the_comparison_off() {
    let repo = repo(&[
        (".gitignore", "api_pb2.py\n"),
        ("pkg/__init__.py", ""),
        ("pkg/client.py", "from pkg import api_pb2\n\napi_pb2.Foo().bar\na = 1\nb = 2\nc = 3\nd = 4\ne = 5\nf = 6\n"),
    ]);
    // Enough kept lines that git pairs the two client.py files as a rename, so line 3 is not one the change added.
    repo.git(&["mv", "pkg", "newpkg"]);
    repo.put(
        "newpkg/client.py",
        b"from newpkg import api_pb2\n\napi_pb2.Foo().bar\na = 1\nb = 2\nc = 3\nd = 4\ne = 5\nf = 6\n",
    );
    repo.put("newpkg/api_pb2.py", b"class Foo:\n    pass\n");
    passes_with_mypy_uncompared(
        &repo,
        "`newpkg/api_pb2.py`, a Python file git ignores in the working tree, is not in it",
    );
}

#[test]
fn a_tracked_module_the_base_s_copy_lacks_turns_the_comparison_off() {
    // gen.py leads nowhere in the copy, so mypy there would type its uses as Any.
    let repo = repo(&[("client.py", "import gen\n\ngen.Foo().bar\n"), ("other.py", "x = 1\n")]);
    link_to_ignored(&repo, "gen.py", "class Foo:\n    pass\n");
    repo.put("other.py", b"x = 1\ny = 2\n");
    passes_with_mypy_uncompared(&repo, "the base's copy lacks `gen.py`, which the base tracks");
}

#[test]
fn a_python_file_git_ignores_at_any_depth_turns_the_comparison_off() {
    // gen/ holds no Python file itself, only proto/, a namespace package: git lists the ignored gen/ as one entry. The
    // base's copy lacks foo_pb2.py, so mypy there would find no `Foo` to say has no `bar`.
    let repo = repo(&[
        (".gitignore", "gen/\n"),
        ("client.py", "from gen.proto import foo_pb2\n\nfoo_pb2.Foo().bar\n"),
        ("other.py", "x = 1\n"),
    ]);
    repo.put("gen/proto/foo_pb2.py", b"class Foo:\n    pass\n");
    repo.put("other.py", b"x = 1\ny = 2\n");
    passes_with_mypy_uncompared(
        &repo,
        "`gen/proto/foo_pb2.py`, a Python file git ignores in the working tree, is not in it",
    );
}

#[test]
fn python_files_in_a_virtual_environment_leave_the_comparison_on() {
    // An in-tree .venv, as `uv sync` makes, is read through the interpreter's path in both runs, not through the copy.
    let repo = Repo::with(&[IMPORT_USED, RUFF_AND_MYPY, (".gitignore", b".venv/\n")]);
    repo.put(".venv/pyvenv.cfg", b"home = /usr/bin\n");
    repo.put(".venv/lib/python3/site-packages/dep/__init__.py", b"x = 1\n");
    repo.put("f.py", IMPORT_UNUSED);
    fails_on_the_kept_import(&repo, &[]);
}

#[test]
fn python_files_in_other_tools_directories_leave_the_comparison_on() {
    // Each shape in turn: a conda environment, known by its conda-meta/ whatever its name, then those known by name, the
    // last beneath an ignored directory.
    for file in [
        "env/lib/python3/site-packages/dep.py",
        ".pixi/envs/default/lib/python3/site-packages/dep.py",
        "node_modules/node-gyp/gyp/pylib/gyp/common.py",
        ".direnv/python-3/lib/dep.py",
        "build/web/node_modules/node-gyp/gyp/gyp_main.py",
    ] {
        let repo = Repo::with(&[
            IMPORT_USED,
            RUFF_AND_MYPY,
            (".gitignore", b"env/\n.pixi/\nnode_modules/\n.direnv/\nbuild/\n"),
        ]);
        repo.put(file, b"x = 1\n");
        if file.starts_with("env/") {
            repo.put("env/conda-meta/history", b"");
        }
        repo.put("f.py", IMPORT_UNUSED);
        eprintln!("{file}");
        fails_on_the_kept_import(&repo, &[]);
    }
}

#[test]
fn python_files_in_the_cargo_home_leave_the_comparison_on_only_while_it_is_the_cargo_home() {
    let repo = Repo::with(&[IMPORT_USED, RUFF_AND_MYPY, (".gitignore", b".cargo-home/\n")]);
    let script = ".cargo-home/registry/src/index/dep-1.0.0/gen.py";
    repo.put(script, b"x = 1\n");
    repo.put("f.py", IMPORT_UNUSED);
    let mut command = repo.gate_command("HEAD");
    command.env("CARGO_HOME", repo.repo.join(".cargo-home"));
    fails_on_the_kept_import_alone(gate_run(&repo, command));

    let mut command = repo.gate_command("HEAD");
    command.env("CARGO_HOME", repo.outside.join("cargo"));
    passes_uncompared(gate_run(&repo, command), script);
}

#[test]
fn a_file_named_conda_meta_makes_no_environment_of_its_directory() {
    let repo = Repo::with(&[IMPORT_USED, RUFF_AND_MYPY, (".gitignore", b"gen/\n")]);
    repo.put("gen/conda-meta", b"");
    repo.put("gen/dep.py", b"x = 1\n");
    repo.put("f.py", IMPORT_UNUSED);
    passes_uncompared(gate(&repo), "`gen/dep.py`, a Python file git ignores in the working tree, is not in it");
}

#[test]
fn a_python_file_that_is_a_link_into_the_nix_store_turns_the_comparison_off() {
    // A generated module of the project's, which Nix built. The link leads nowhere where there is no such store, which
    // decides nothing here.
    let repo = Repo::with(&[IMPORT_USED, RUFF_AND_MYPY, (".gitignore", b"settings_gen.py\n")]);
    std::os::unix::fs::symlink("/nix/store/0c1p5z-settings_gen.py", repo.repo.join("settings_gen.py")).unwrap();
    repo.put("f.py", IMPORT_UNUSED);
    let why = "`settings_gen.py`, a Python file git ignores in the working tree, is not in it";
    passes_uncompared(gate(&repo), why);
}

#[test]
fn a_submodule_the_working_tree_has_not_checked_out_leaves_the_comparison_on() {
    // A gitlink with no checkout, as a clone without --recursive has: the copy lacks nothing the working tree has.
    let repo = Repo::with(&[IMPORT_USED, RUFF_AND_MYPY]);
    let head = repo.git(&["rev-parse", "HEAD"]);
    repo.git(&["update-index", "--add", "--cacheinfo", &format!("160000,{},vendor/lib", head.trim())]);
    repo.git(&["commit", "--quiet", "-m", "a submodule"]);
    repo.put("f.py", IMPORT_UNUSED);
    fails_on_the_kept_import(&repo, &[]);
}

#[test]
fn a_file_the_base_s_copy_lacks_keeps_a_linter_that_reads_no_other_file_compared() {
    // ci/check.sh leads nowhere in the copy; shellcheck's other findings are still compared.
    let repo = repo(&[("a.sh", "#!/bin/sh\nfoo=1\necho \"$foo\"\n")]);
    link_to_ignored(&repo, "ci/check.sh", "#!/bin/sh\necho hi\n");
    repo.put("a.sh", b"#!/bin/sh\nfoo=1\necho hi\n");
    let (code, quality) = gate(&repo);
    assert_eq!(code, 1, "{quality:#}");
    let failing: Vec<_> = findings(&quality, "shellcheck SC2034").into_iter().map(|(p, l, _, f)| (p, l, f)).collect();
    assert_eq!(failing, [("a.sh", Some(2), true)], "{quality:#}");
    assert_eq!(findings(&quality, "linters-at-base"), [], "{quality:#}");
}

#[test]
fn a_base_copied_under_a_relative_temporary_directory_is_compared() {
    let repo = repo(&[(".gitignore", "tmp/\n"), ("a.sh", "#!/bin/sh\nfoo=1\necho \"$foo\"\n")]);
    std::fs::create_dir(repo.repo.join("tmp")).unwrap();
    repo.put("a.sh", b"#!/bin/sh\nfoo=1\necho hi\n");
    let mut command = repo.gate_command("HEAD");
    command.env("TMPDIR", "tmp");
    let (code, quality) = gate_run(&repo, command);
    assert_eq!(code, 1, "{quality:#}");
    let failing: Vec<_> = findings(&quality, "shellcheck SC2034").into_iter().map(|(p, l, _, f)| (p, l, f)).collect();
    assert_eq!(failing, [("a.sh", Some(2), true)], "{quality:#}");
}

#[test]
fn a_submodule_the_change_moves_turns_the_comparison_off() {
    // The head's rules put third_party/ on mypy's path, where the base's copy holds nothing, so mypy there would type
    // `lib` as Any and find no `bar` missing.
    let repo = repo(&[
        ("pyproject.toml", "[tool.ruff]\n\n[tool.mypy]\nmypy_path = \"vendor\"\n"),
        ("client.py", "import lib\n\nlib.Foo().bar\n"),
        ("other.py", "x = 1\n"),
    ]);
    let lib = repo.outside.join("lib");
    std::fs::create_dir_all(&lib).unwrap();
    std::fs::write(lib.join("__init__.py"), "class Foo:\n    pass\n").unwrap();
    let git = |args: &[&str]| {
        let done = std::process::Command::new("git").current_dir(&lib).args(args).output().unwrap();
        assert!(done.status.success(), "{}", String::from_utf8_lossy(&done.stderr));
    };
    git(&["init", "--quiet", "-b", "main"]);
    git(&["add", "__init__.py"]);
    git(&["-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false", "commit", "-qm", "lib"]);
    repo.git(&["-c", "protocol.file.allow=always", "submodule", "--quiet", "add", lib.to_str().unwrap(), "vendor/lib"]);
    repo.commit(&[], "a submodule");
    std::fs::create_dir(repo.repo.join("third_party")).unwrap();
    repo.git(&["mv", "vendor/lib", "third_party/lib"]);
    repo.put("pyproject.toml", b"[tool.ruff]\n\n[tool.mypy]\nmypy_path = \"third_party\"\n");
    repo.put("other.py", b"x = 1\ny = 2\n");
    passes_with_mypy_uncompared(&repo, "the submodule `third_party/lib` has files in the working tree");
}

#[test]
fn a_local_workflow_the_base_s_copy_lacks_turns_actionlint_s_comparison_off() {
    // actionlint checks ci.yml's inputs against reusable.yml; without it the base's run says only that it cannot read
    // it, so the undefined input would look new.
    let call = "on: push\njobs:\n  call:\n    uses: ./.github/workflows/reusable.yml\n    with:\n      nope: x\n";
    let reusable = "on:\n  workflow_call:\n    inputs:\n      x:\n        type: string\njobs:\n  j:\n    runs-on: \
                    ubuntu-latest\n    steps:\n      - run: echo hi\n";
    let repo = Repo::with(&[RUFF_AND_MYPY, (".github/workflows/ci.yml", call.as_bytes())]);
    link_to_ignored(&repo, ".github/workflows/reusable.yml", reusable);
    repo.put(".github/workflows/ci.yml", call.replacen("on: push", "on: [push]", 1).as_bytes());
    let (code, quality) = gate(&repo);
    assert_eq!(code, 0, "{quality:#}");
    assert_eq!(findings(&quality, "actionlint").iter().filter(|f| f.3).count(), 0, "{quality:#}");
    let warnings = findings(&quality, "linters-at-base not-run");
    let why = "the base's copy lacks `.github/workflows/reusable.yml`, which the base tracks";
    assert!(warnings.iter().any(|(_, _, message, fails)| !fails && message.contains(why)), "{quality:#}");
}

#[test]
fn a_local_action_the_base_s_copy_lacks_turns_actionlint_s_comparison_off() {
    // actionlint checks the step's inputs against action.yml, which its workflow globs do not take; without it the
    // base's run says nothing of the undefined input.
    let call =
        "on: push\njobs:\n  j:\n    runs-on: ubuntu-latest\n    steps:\n      - uses: ./.github/actions/a\n        \
                with:\n          nope: x\n";
    let action =
        "name: a\ndescription: a\ninputs:\n  x:\n    description: x\nruns:\n  using: composite\n  steps:\n    \
                  - run: echo hi\n      shell: bash\n";
    let repo = Repo::with(&[RUFF_AND_MYPY, (".github/workflows/ci.yml", call.as_bytes())]);
    link_to_ignored(&repo, ".github/actions/a/action.yml", action);
    repo.put(".github/workflows/ci.yml", call.replacen("on: push", "on: [push]", 1).as_bytes());
    let (code, quality) = gate(&repo);
    assert_eq!(code, 0, "{quality:#}");
    assert_eq!(findings(&quality, "actionlint").iter().filter(|f| f.3).count(), 0, "{quality:#}");
    let warnings = findings(&quality, "linters-at-base not-run");
    let why = "the base's copy lacks `.github/actions/a/action.yml`, which the base tracks";
    assert!(warnings.iter().any(|(_, _, message, fails)| !fails && message.contains(why)), "{quality:#}");
}

#[test]
fn a_link_git_ignores_to_a_directory_turns_the_comparison_off() {
    // gen leads to generated modules outside the tree, as Bazel's bazel-bin does; the base's copy has no gen, so mypy
    // there would find no `Foo` to say has no `bar`.
    let repo = repo(&[
        (".gitignore", "gen\n"),
        ("client.py", "from gen import foo_pb2\n\nfoo_pb2.Foo().bar\n"),
        ("other.py", "x = 1\n"),
    ]);
    let out = repo.outside.join("out/gen");
    std::fs::create_dir_all(&out).unwrap();
    std::fs::write(out.join("foo_pb2.py"), "class Foo:\n    pass\n").unwrap();
    std::os::unix::fs::symlink(&out, repo.repo.join("gen")).unwrap();
    repo.put("other.py", b"x = 1\ny = 2\n");
    passes_with_mypy_uncompared(&repo, "`gen`, a link to a directory git ignores in the working tree, is not in it");
}

#[test]
fn an_ignored_directory_that_cannot_be_read_turns_off_only_the_python_linters_comparison() {
    // A database's volume beside other ignored files, owned by another user. The change breaks caller.py's call, which
    // mypy then counts, uncompared, and leaves a.sh's foo unused, which shellcheck still fails.
    let repo = Repo::with(&[
        RUFF_AND_MYPY,
        (".gitignore", b"data/\n"),
        ("lib.py", b"def area(w: int) -> int:\n    return w * w\n"),
        ("caller.py", b"from lib import area\n\nprint(area(2))\n"),
        ("a.sh", b"#!/bin/sh\nfoo=1\necho \"$foo\"\n"),
    ]);
    repo.put("data/readme", b"notes\n");
    repo.put("data/pg/base", b"");
    let pg = repo.repo.join("data/pg");
    let mode = |m| std::fs::set_permissions(&pg, std::os::unix::fs::PermissionsExt::from_mode(m)).unwrap();
    mode(0o000);
    if std::fs::read_dir(&pg).is_ok() {
        mode(0o755);
        eprintln!("skipped: this user reads a directory of mode 000");
        return;
    }
    repo.put("lib.py", b"def area(w: int, h: int) -> int:\n    return w * h\n");
    repo.put("a.sh", b"#!/bin/sh\nfoo=1\necho hi\n");
    let (code, quality) = gate(&repo);
    mode(0o755);
    assert_eq!(code, 1, "{quality:#}");
    let failing: Vec<_> = findings(&quality, "shellcheck SC2034").into_iter().map(|(p, l, _, f)| (p, l, f)).collect();
    assert_eq!(failing, [("a.sh", Some(2), true)], "{quality:#}");
    assert_eq!(findings(&quality, "mypy").iter().filter(|f| f.3).count(), 0, "{quality:#}");
    let warnings: Vec<_> = findings(&quality, "linters-at-base not-run").into_iter().map(|f| f.2).collect();
    let why = "`data/pg`, which git ignores in the working tree, cannot be read";
    assert!(warnings.iter().any(|m| m.contains("`mypy`") && m.contains(why)), "{quality:#}");
    assert!(warnings.iter().all(|m| !m.contains("shellcheck") && !m.contains("list the base's files")), "{quality:#}");
}

#[test]
fn a_link_to_a_virtual_environment_leaves_the_comparison_on() {
    // .venv leads to an environment outside the tree, as virtualenvwrapper's or pyenv-virtualenv's are.
    let repo = Repo::with(&[IMPORT_USED, RUFF_AND_MYPY, (".gitignore", b".venv\n")]);
    let venv = repo.outside.join("venv");
    std::fs::create_dir_all(venv.join("lib/python3/site-packages/dep")).unwrap();
    std::fs::write(venv.join("pyvenv.cfg"), "home = /usr/bin\n").unwrap();
    std::fs::write(venv.join("lib/python3/site-packages/dep/__init__.py"), "x = 1\n").unwrap();
    std::os::unix::fs::symlink(&venv, repo.repo.join(".venv")).unwrap();
    repo.put("f.py", IMPORT_UNUSED);
    fails_on_the_kept_import(&repo, &[]);
}

#[test]
fn a_link_named_as_a_tool_s_directory_turns_the_comparison_off() {
    // Only a directory is known by such a name: a link may lead to any other, as this one does to generated modules.
    let repo = Repo::with(&[IMPORT_USED, RUFF_AND_MYPY, (".gitignore", b"node_modules\n")]);
    let out = repo.outside.join("gen");
    std::fs::create_dir_all(&out).unwrap();
    std::os::unix::fs::symlink(&out, repo.repo.join("node_modules")).unwrap();
    repo.put("f.py", IMPORT_UNUSED);
    let why = "`node_modules`, a link to a directory git ignores in the working tree, is not in it";
    passes_uncompared(gate(&repo), why);
}

#[test]
fn a_tracked_link_that_leads_nowhere_keeps_actionlint_compared() {
    // The copy keeps docs/api as the link the base tracks, dangling there as in the tree. The change drops
    // reusable.yml's input `nope`, which ci.yml, untouched, still passes.
    let call = "on: push\njobs:\n  call:\n    uses: ./.github/workflows/reusable.yml\n    with:\n      nope: x\n";
    let reusable = |input: &str| {
        format!(
            "on:\n  workflow_call:\n    inputs:\n      {input}:\n        type: string\njobs:\n  j:\n    runs-on: \
             ubuntu-latest\n    steps:\n      - run: echo hi\n"
        )
    };
    let repo = Repo::with(&[
        RUFF_AND_MYPY,
        (".github/workflows/ci.yml", call.as_bytes()),
        (".github/workflows/reusable.yml", reusable("nope").as_bytes()),
    ]);
    std::fs::create_dir(repo.repo.join("docs")).unwrap();
    std::os::unix::fs::symlink("../target/doc", repo.repo.join("docs/api")).unwrap();
    repo.commit(&[], "docs");
    repo.put(".github/workflows/reusable.yml", reusable("x").as_bytes());
    let (code, quality) = gate(&repo);
    assert_eq!(code, 1, "{quality:#}");
    let failing: Vec<_> = findings(&quality, "actionlint").into_iter().filter(|f| f.3).map(|f| f.0).collect();
    assert_eq!(failing, [".github/workflows/ci.yml"], "{quality:#}");
    assert_eq!(findings(&quality, "linters-at-base"), [], "{quality:#}");
}

#[test]
fn a_tracked_link_to_an_action_only_the_working_tree_has_turns_actionlint_s_comparison_off() {
    // .github/actions/a leads into the ignored vendor/, built in the tree, so it leads nowhere in the base's copy,
    // whose actionlint then says nothing of the input the action does not define.
    let call =
        "on: push\njobs:\n  j:\n    runs-on: ubuntu-latest\n    steps:\n      - uses: ./.github/actions/a\n        \
                with:\n          nope: x\n";
    let action =
        "name: a\ndescription: a\ninputs:\n  x:\n    description: x\nruns:\n  using: composite\n  steps:\n    \
                  - run: echo hi\n      shell: bash\n";
    let repo =
        Repo::with(&[RUFF_AND_MYPY, (".gitignore", b"vendor/\n"), (".github/workflows/ci.yml", call.as_bytes())]);
    std::fs::create_dir_all(repo.repo.join(".github/actions")).unwrap();
    std::os::unix::fs::symlink("../../vendor/a", repo.repo.join(".github/actions/a")).unwrap();
    repo.commit(&[], "the action's link");
    repo.put("vendor/a/action.yml", action.as_bytes());
    repo.put(".github/workflows/ci.yml", call.replacen("on: push", "on: [push]", 1).as_bytes());
    let (code, quality) = gate(&repo);
    assert_eq!(code, 0, "{quality:#}");
    assert_eq!(findings(&quality, "actionlint").iter().filter(|f| f.3).count(), 0, "{quality:#}");
    let warnings = findings(&quality, "linters-at-base not-run");
    let why = "the base's copy lacks `.github/actions/a`, which the base tracks";
    assert!(warnings.iter().any(|(_, _, message, fails)| !fails && message.contains(why)), "{quality:#}");
}

/// A workflow whose step passes the input `nope` to the action at `uses`.
fn passes_nope_to(uses: &str) -> String {
    format!(
        "on: push\njobs:\n  j:\n    runs-on: ubuntu-latest\n    steps:\n      - uses: {uses}\n        with:\n          \
         nope: x\n"
    )
}

/// A composite action whose one input is `input`.
fn action_taking(input: &str) -> String {
    format!(
        "name: a\ndescription: a\ninputs:\n  {input}:\n    description: an input\nruns:\n  using: composite\n  \
         steps:\n    - run: echo hi\n      shell: bash\n"
    )
}

/// A repository whose base has a workflow passing `nope` to the tracked action `used`, which takes it, with `files`,
/// each of `links`, a path and its target, and git ignoring `/built/`. Its change has `used` take `x` instead, so that
/// actionlint has a finding in the untouched workflow that the base did not have.
fn breaks_a_call_beside(files: &[(&str, &[u8])], links: &[(&str, &str)]) -> Repo {
    let repo = Repo::with(&[
        RUFF_AND_MYPY,
        (".gitignore", b"/built/\n"),
        (".github/workflows/ci.yml", passes_nope_to("./used").as_bytes()),
        ("used/action.yml", action_taking("nope").as_bytes()),
    ]);
    for (path, target) in links {
        link(&repo, path, target);
    }
    repo.commit(files, "what lies beside");
    repo.put("used/action.yml", action_taking("x").as_bytes());
    repo
}

/// [`breaks_a_call_beside`] with `links` alone, where the workflow has a second step, which uses the action at `uses`.
fn breaks_a_call_beside_a_use_of(uses: &str, links: &[(&str, &str)]) -> Repo {
    let workflow = format!("{}      - uses: {uses}\n", passes_nope_to("./used"));
    breaks_a_call_beside(&[(".github/workflows/ci.yml", workflow.as_bytes())], links)
}

/// Makes `path` in `repo`'s working tree a link to `target`, in place of any link there.
fn link(repo: &Repo, path: &str, target: &str) {
    let at = repo.repo.join(path);
    std::fs::create_dir_all(at.parent().unwrap()).unwrap();
    if at.symlink_metadata().is_ok() {
        std::fs::remove_file(&at).unwrap();
    }
    std::os::unix::fs::symlink(target, at).unwrap();
}

/// Asserts that the gate failed `repo`'s change on the untouched workflow alone, actionlint compared with the base.
fn fails_on_the_untouched_workflow(repo: &Repo) {
    let (code, quality) = gate(repo);
    assert_eq!(findings(&quality, "linters-at-base"), [], "{quality:#}");
    assert_eq!(code, 1, "{quality:#}");
    let failing: Vec<_> = findings(&quality, "actionlint").into_iter().filter(|f| f.3).map(|f| f.0).collect();
    assert_eq!(failing, [".github/workflows/ci.yml"], "{quality:#}");
}

#[test]
fn a_link_to_an_action_the_change_re_points_keeps_actionlint_compared() {
    // The working tree has no `gone` either, so nothing shows that the base's copy lacks what the base had.
    let repo = breaks_a_call_beside_a_use_of("./.github/actions/a", &[(".github/actions/a", "../../gone/a")]);
    link(&repo, ".github/actions/a", "../../used");
    fails_on_the_untouched_workflow(&repo);
}

#[test]
fn a_link_to_a_link_the_change_re_points_keeps_actionlint_compared() {
    // `a` leads somewhere in the working tree only because `current`, which it leads to, was re-pointed.
    let repo = breaks_a_call_beside_a_use_of(
        "./.github/actions/a",
        &[(".github/actions/a", "../../current"), ("current", "gone/a")],
    );
    link(&repo, "current", "used");
    fails_on_the_untouched_workflow(&repo);
}

#[test]
fn a_re_pointed_link_whose_old_action_the_working_tree_has_turns_actionlint_s_comparison_off() {
    let repo = breaks_a_call_beside_a_use_of("./.github/actions/a", &[(".github/actions/a", "../../built/a")]);
    repo.put("built/a/action.yml", action_taking("x").as_bytes());
    link(&repo, ".github/actions/a", "../../used");
    passes_uncompared(gate(&repo), "the base's copy lacks `.github/actions/a`, which the base tracks");
}

#[test]
fn links_into_built_output_that_no_workflow_leads_to_keep_actionlint_compared() {
    // README.md names them all, but no workflow names README.md. What they lead to does not matter: a program, and a
    // script and a YAML file, as a workflow could use.
    let links = [("docs/api", "../built/doc"), ("compile_commands.json", "built/commands.json"), ("bin", "built")];
    let readme: (&str, &[u8]) = ("README.md", b"See docs/api, bin/ and compile_commands.json.\n");
    let repo = breaks_a_call_beside(&[readme], &links);
    repo.put("built/commands.json", b"[]\n");
    repo.put("built/doc/openapi.yaml", b"openapi: 3.1.0\n");
    repo.put("built/doc/serve.sh", b"#!/bin/sh\n");
    repo.put("built/tool-1.2", b"\x7fELF\x02\x01\x01\0\0");
    link(&repo, "built/tool", "tool-1.2");
    fails_on_the_untouched_workflow(&repo);
}

#[test]
fn an_export_ignored_file_keeps_actionlint_compared() {
    let files: [(&str, &[u8]); 2] = [(".gitattributes", b"/tests export-ignore\n"), ("tests/notes.txt", b"notes\n")];
    let repo = breaks_a_call_beside(&files, &[]);
    fails_on_the_untouched_workflow(&repo);
}

#[test]
fn a_link_to_a_directory_a_use_leads_through_turns_actionlint_s_comparison_off() {
    let repo = breaks_a_call_beside_a_use_of("./shared/ci/a", &[("shared", "built/shared")]);
    repo.put("built/shared/ci/a/action.yml", action_taking("x").as_bytes());
    passes_uncompared(gate(&repo), "the base's copy lacks `shared`, which the base tracks");
}

#[test]
fn a_link_that_leads_nowhere_at_the_head_keeps_actionlint_compared() {
    // The base's link led to an action the working tree still has, but no path through the link leads there now.
    for re_pointed in [None, Some("gone")] {
        let repo = breaks_a_call_beside_a_use_of("./shared/ci/a", &[("shared", "built/shared")]);
        repo.put("built/shared/ci/a/action.yml", action_taking("x").as_bytes());
        match re_pointed {
            Some(target) => link(&repo, "shared", target),
            None => std::fs::remove_file(repo.repo.join("shared")).unwrap(),
        }
        fails_on_the_untouched_workflow(&repo);
    }
}

/// gate.toml turning off shellcheck, but for the one actionlint runs, and gitleaks.
const SHELLCHECK_OFF: (&str, &[u8]) = ("gate.toml", b"[linters]\ngitleaks = []\nshellcheck = []\n");

/// What a script sourced through a link holds: a function that takes an argument. A step that calls it without one gets
/// SC2119 from shellcheck, which says so only when it reads the script.
const GREET: &[u8] = b"greet() { echo \"hi $1\"; }\n";

/// Asserts that the gate passes a change that adds only a text file, actionlint not compared for want of `linked`, a
/// tracked link, by its path and target. The base holds `files` and a workflow whose `run:` step sources `sourced`, a
/// path as a shell takes it, and calls `greet`; the working tree holds `built`, paths git ignores and their contents,
/// and `built/a/lib.inc`, a link to `built/lib.inc`.
fn passes_beside_a_sourced_link(linked: (&str, &str), files: &[(&str, &[u8])], built: &[(&str, &[u8])], sourced: &str) {
    let workflow = format!(
        "on: push\njobs:\n  j:\n    runs-on: ubuntu-latest\n    steps:\n      \
         - run: |\n          . {sourced}\n          greet\n"
    );
    let repo =
        Repo::with(&[RUFF_AND_MYPY, (".gitignore", b"/built/\n"), (".github/workflows/ci.yml", workflow.as_bytes())]);
    link(&repo, linked.0, linked.1);
    repo.commit(files, "a link to a script");
    for (path, contents) in built {
        repo.put(path, contents);
    }
    link(&repo, "built/a/lib.inc", "../lib.inc");
    repo.put("notes.txt", b"notes\n");
    let run = gate(&repo);
    assert_eq!(findings(&run.1, "actionlint").iter().filter(|f| f.3).count(), 0, "{:#}", run.1);
    passes_uncompared(run, &format!("the base's copy lacks `{}`, which the base tracks", linked.0));
}

#[test]
fn a_link_a_run_step_sources_turns_actionlint_s_comparison_off() {
    let built: [(&str, &[u8]); 1] = [("built/lib.sh", GREET)];
    passes_beside_a_sourced_link(("scripts/lib.sh", "../built/lib.sh"), &[], &built, "scripts/lib.sh");
    passes_beside_a_sourced_link(("shared", "built"), &[], &built, "shared/lib.sh");
}

#[test]
fn a_sourced_link_not_named_as_a_script_turns_actionlint_s_comparison_off() {
    let linked = ("scripts/common.inc", "../built/common.sh");
    passes_beside_a_sourced_link(linked, &[], &[("built/common.sh", GREET)], "scripts/common.inc");
}

#[test]
fn a_sourced_link_to_a_file_that_is_no_shell_s_to_run_turns_actionlint_s_comparison_off() {
    // A guard for a file that is only to be sourced.
    let guarded = [b"#!/bin/false\n", GREET].concat();
    passes_beside_a_sourced_link(("scripts/lib", "../built/lib"), &[], &[("built/lib", &guarded)], "scripts/lib");
}

#[test]
fn a_script_that_is_a_link_beneath_the_linked_directory_turns_actionlint_s_comparison_off() {
    let script = [b"#!/bin/bash\n", GREET].concat();
    passes_beside_a_sourced_link(("shared", "built/a"), &[], &[("built/lib.inc", &script)], "shared/lib.inc");
}

#[test]
fn a_sourced_link_whose_name_a_shell_has_to_quote_turns_actionlint_s_comparison_off() {
    let linked = ("scripts/my lib.inc", "../built/lib.inc");
    passes_beside_a_sourced_link(linked, &[], &[("built/lib.inc", GREET)], "scripts/my\\ lib.inc");
}

/// Asserts what [`passes_beside_a_sourced_link`] does where the step sources the tracked script `common`, which sources
/// the link, beside `files`.
fn passes_beside_a_link_sourced_through(common: &str, files: &[(&str, &[u8])]) {
    let mut files = files.to_vec();
    files.push((common, b"#!/bin/sh\n. scripts/lib.inc\n"));
    let linked = ("scripts/lib.inc", "../built/lib.inc");
    passes_beside_a_sourced_link(linked, &files, &[("built/lib.inc", GREET)], common);
}

#[test]
fn a_link_a_sourced_script_of_any_name_sources_turns_actionlint_s_comparison_off() {
    passes_beside_a_link_sourced_through("scripts/common.bash", &[]);
    passes_beside_a_link_sourced_through("scripts/common", &[]);
}

#[test]
fn a_link_a_sourced_script_sources_turns_actionlint_s_comparison_off_without_shellcheck_too() {
    // actionlint runs shellcheck on a step whatever gate.toml says.
    passes_beside_a_link_sourced_through("scripts/common.sh", &[SHELLCHECK_OFF]);
}

#[test]
fn a_link_that_only_the_base_s_or_the_working_tree_s_script_names_turns_actionlint_s_comparison_off() {
    let workflow = format!("{}      - run: . scripts/common.sh\n", passes_nope_to("./used"));
    let names: &[u8] = b"#!/bin/sh\n. scripts/lib.inc\n";
    let does_not: &[u8] = b"#!/bin/sh\n";
    for (before, after) in [(names, does_not), (does_not, names)] {
        // shellcheck itself is off, as it would have a finding on the line the change adds.
        let files = [SHELLCHECK_OFF, (".github/workflows/ci.yml", workflow.as_bytes()), ("scripts/common.sh", before)];
        let repo = breaks_a_call_beside(&files, &[("scripts/lib.inc", "../built/lib.inc")]);
        repo.put("built/lib.inc", GREET);
        repo.put("scripts/common.sh", after);
        passes_uncompared(gate(&repo), "the base's copy lacks `scripts/lib.inc`, which the base tracks");
    }
}

#[test]
fn a_target_with_a_file_where_its_directory_was_keeps_actionlint_compared() {
    let repo = breaks_a_call_beside_a_use_of("./.github/actions/a", &[(".github/actions/a", "../../gone/a")]);
    link(&repo, ".github/actions/a", "../../used");
    repo.put("gone", b"notes\n");
    fails_on_the_untouched_workflow(&repo);
}

#[test]
fn a_link_with_a_file_where_its_directory_was_keeps_actionlint_compared() {
    let repo = breaks_a_call_beside_a_use_of("./shared/a", &[("shared/a", "../built/a")]);
    repo.put("built/a/action.yml", action_taking("x").as_bytes());
    std::fs::remove_dir_all(repo.repo.join("shared")).unwrap();
    repo.put("shared", b"notes\n");
    fails_on_the_untouched_workflow(&repo);
}

#[test]
fn a_link_that_only_another_link_s_path_names_turns_actionlint_s_comparison_off() {
    // The step's `scripts/a` led through `current` at the base. The change re-points both, `current` to a directory
    // without `a`, so that `scripts/a` itself does not count.
    let workflow = "on: push\njobs:\n  j:\n    runs-on: ubuntu-latest\n    steps:\n      - run: |\n          \
                    . scripts/a/lib.inc\n          greet\n";
    let repo =
        Repo::with(&[RUFF_AND_MYPY, (".gitignore", b"/built/\n"), (".github/workflows/ci.yml", workflow.as_bytes())]);
    link(&repo, "scripts/a", "../current/a");
    link(&repo, "current", "built");
    repo.commit(&[("other/notes.txt", b"notes\n")], "links");
    repo.put("built/a/lib.inc", GREET);
    link(&repo, "scripts/a", "../built/a");
    link(&repo, "current", "other");
    passes_uncompared(gate(&repo), "the base's copy lacks `current`, which the base tracks");
}

#[test]
fn a_file_is_searched_for_the_names_of_links_in_its_first_mebibyte_alone() {
    let filler = vec![b'\n'; 1 << 20];
    let workflow = format!("{}      - run: cat words.txt\n", passes_nope_to("./used"));
    let words = [b"early\n", &filler[..], b"late\n"].concat();
    let files = [(".github/workflows/ci.yml", workflow.as_bytes()), ("words.txt", &words[..])];
    let beside = |name| {
        let repo = breaks_a_call_beside(&files, &[(name, "built")]);
        repo.put("built/notes.txt", b"notes\n");
        repo
    };
    passes_uncompared(gate(&beside("early")), "the base's copy lacks `early`, which the base tracks");
    fails_on_the_untouched_workflow(&beside("late"));
}

/// A reusable workflow whose one input is `input`.
fn workflow_taking(input: &str) -> String {
    format!(
        "on:\n  workflow_call:\n    inputs:\n      {input}:\n        type: string\njobs:\n  j:\n    runs-on: \
         ubuntu-latest\n    steps:\n      - run: echo hi\n"
    )
}

/// A workflow whose job passes the input `nope` to the reusable workflow at `uses`.
fn calls_with_nope(uses: &str) -> String {
    format!("on: push\njobs:\n  call:\n    uses: {uses}\n    with:\n      nope: x\n")
}

/// The repositories whose base has a `ci.yml` passing `nope` to a local action, and to a local reusable workflow, that
/// takes `input`; each with the path of what is used and its text when it takes `x` instead.
fn passing_nope_to_one_taking(input: &str) -> [(Repo, &'static str, String); 2] {
    let ci = ".github/workflows/ci.yml";
    let (action, reusable) = ("act/action.yml", ".github/workflows/r.yml");
    let with = |call: String, used: &str, text: String| {
        Repo::with(&[RUFF_AND_MYPY, (ci, call.as_bytes()), (used, text.as_bytes())])
    };
    [
        (with(passes_nope_to("./act"), action, action_taking(input)), action, action_taking("x")),
        (
            with(calls_with_nope("./.github/workflows/r.yml"), reusable, workflow_taking(input)),
            reusable,
            workflow_taking("x"),
        ),
    ]
}

/// Asserts of a run's exit status and quality.json that the gate passed with actionlint compared with the base and
/// its findings there only counted.
fn passes_with_actionlint_compared((code, quality): (i32, Value)) {
    assert_eq!(findings(&quality, "actionlint"), [], "{quality:#}");
    assert_eq!(findings(&quality, "linters-at-base"), [], "{quality:#}");
    assert!(base_step(&quality).is_some(), "{quality:#}");
    assert_eq!(code, 0, "{quality:#}");
}

#[test]
fn an_input_a_local_action_or_workflow_never_defined_is_only_counted() {
    for (repo, _, _) in passing_nope_to_one_taking("x") {
        repo.put("notes.txt", b"notes\n");
        passes_with_actionlint_compared(gate(&repo));
    }
}

#[test]
fn an_input_the_change_removes_from_a_local_action_or_workflow_fails_on_the_untouched_use() {
    for (repo, used, without) in passing_nope_to_one_taking("nope") {
        repo.put(used, without.as_bytes());
        fails_on_the_untouched_workflow(&repo);
    }
}

#[test]
fn a_linked_worktree_compares_the_uses_of_local_actions_and_workflows() {
    for (repo, used, without) in passing_nope_to_one_taking("x").into_iter().chain(passing_nope_to_one_taking("nope")) {
        let linked = repo.outside.join("linked");
        repo.git(&["worktree", "add", "--quiet", linked.to_str().unwrap()]);
        assert!(linked.join(".git").is_file());
        let already_broken = std::fs::read_to_string(linked.join(used)).unwrap() == without;
        match already_broken {
            true => std::fs::write(linked.join("notes.txt"), "notes\n").unwrap(),
            false => std::fs::write(linked.join(used), &without).unwrap(),
        }
        let mut command = repo.gate_command("HEAD");
        command.current_dir(&linked);
        let (code, quality) = gate_run(&repo, command);
        match already_broken {
            true => passes_with_actionlint_compared((code, quality)),
            false => {
                assert_eq!(findings(&quality, "linters-at-base"), [], "{quality:#}");
                let failing: Vec<_> = findings(&quality, "actionlint").into_iter().map(|f| (f.0, f.3)).collect();
                assert_eq!((code, failing), (1, vec![(".github/workflows/ci.yml", true)]), "{quality:#}");
            }
        }
    }
}

#[test]
fn an_old_finding_that_names_the_tree_s_own_path_is_only_counted() {
    // actionlint gives the absolute path of a workflow it cannot read, and of an action it cannot parse.
    let missing = calls_with_nope("./.github/workflows/gone.yml");
    let malformed = passes_nope_to("./act");
    for (call, action) in [(missing, action_taking("x")), (malformed, MALFORMED.to_string())] {
        let repo = Repo::with(&[
            RUFF_AND_MYPY,
            (".github/workflows/ci.yml", call.as_bytes()),
            ("act/action.yml", action.as_bytes()),
        ]);
        repo.put("notes.txt", b"notes\n");
        passes_with_actionlint_compared(gate(&repo));
    }
}

/// A repository whose base has four workflows, `a.yml` to `d.yml`, that each use the local action `act`, whose
/// action.yml holds `action`, and the reusable workflow `gone.yml`, which there is only `with_gone`.
fn used_by_four_workflows(action: &str, with_gone: bool) -> Repo {
    let call = format!("{}  call:\n    uses: ./.github/workflows/gone.yml\n", passes_nope_to("./act"));
    let repo = Repo::with(&[RUFF_AND_MYPY, ("act/action.yml", action.as_bytes())]);
    for name in ["a", "b", "c", "d"] {
        repo.put(format!(".github/workflows/{name}.yml"), call.as_bytes());
    }
    if with_gone {
        repo.put(".github/workflows/gone.yml", workflow_taking("x").as_bytes());
    }
    repo.commit(&[], "four workflows");
    repo
}

/// An action.yml that is no YAML.
const MALFORMED: &str = "{ name: [\n";

#[test]
fn old_findings_on_what_several_workflows_use_are_only_counted() {
    let repo = used_by_four_workflows(MALFORMED, false);
    repo.put("notes.txt", b"notes\n");
    passes_with_actionlint_compared(gate(&repo));
}

#[test]
fn breaking_what_several_workflows_use_fails_on_each_of_them() {
    // One actionlint over all four would say so at whichever it came to first, another one each time.
    let repo = used_by_four_workflows(&action_taking("nope"), true);
    repo.put("act/action.yml", MALFORMED.as_bytes());
    std::fs::remove_file(repo.repo.join(".github/workflows/gone.yml")).unwrap();
    let (code, quality) = gate(&repo);
    assert_eq!(code, 1, "{quality:#}");
    for rule in ["actionlint action", "actionlint workflow-call"] {
        let failing: Vec<_> = findings(&quality, rule).into_iter().filter(|f| f.3).map(|f| f.0).collect();
        let each = ["a", "b", "c", "d"].map(|name| format!(".github/workflows/{name}.yml"));
        assert_eq!(failing, each, "{rule}: {quality:#}");
    }
}

#[test]
fn an_actionlint_configuration_the_change_repairs_keeps_actionlint_compared() {
    for config in [".github/actionlint.yaml", ".github/actionlint.yml"] {
        let repo = breaks_a_call_beside(&[(config, b"self-hosted-runner: [\n")], &[]);
        repo.put(config, b"self-hosted-runner:\n  labels: []\n");
        fails_on_the_untouched_workflow(&repo);
    }
}

#[test]
fn an_actionlint_configuration_the_gate_lints_as_a_workflow_keeps_actionlint_compared() {
    // By a rename of the change's, or by gate.toml's globs; where it is no YAML too, which fails actionlint's run.
    let config = ".github/actionlint.yml";
    for text in ["self-hosted-runner:\n  labels: []\n", "self-hosted-runner: [\n"] {
        let renamed = breaks_a_call_beside(&[(config, text.as_bytes())], &[]);
        renamed.git(&["mv", config, ".github/workflows/zz.yml"]);
        fails_on_the_untouched_workflow(&renamed);
    }
    let settings = b"[linters]\nactionlint = [\".github/**/*.yml\"]\ngitleaks = []\n";
    let globbed =
        breaks_a_call_beside(&[("gate.toml", settings), (config, b"self-hosted-runner:\n  labels: []\n")], &[]);
    fails_on_the_untouched_workflow(&globbed);
}

/// Asserts that the gate passes a change that only adds a text file to a base whose gate.toml has actionlint read
/// `name` beside the workflows, where `name` and `ci.yml` each run on a label no runner has.
fn only_counts_old_findings_beside_a_workflow_named(name: &str) {
    let settings = format!("[linters]\nactionlint = [\"{name}\", \".github/workflows/*.yml\"]\ngitleaks = []\n");
    let workflow = b"on: push\njobs:\n  j:\n    runs-on: no-such\n    steps:\n      - run: echo hi\n";
    let repo =
        Repo::with(&[("gate.toml", settings.as_bytes()), (".github/workflows/ci.yml", workflow), (name, workflow)]);
    repo.put("notes.txt", b"notes\n");
    passes_with_actionlint_compared(gate(&repo));
}

#[test]
fn old_findings_beside_a_workflow_whose_name_holds_a_colon_are_only_counted() {
    only_counts_old_findings_beside_a_workflow_named(".github/workflows/deploy:prod.yml");
}

#[test]
fn old_findings_in_a_workflow_named_as_standard_input_are_only_counted() {
    only_counts_old_findings_beside_a_workflow_named("-");
}

#[test]
fn an_old_finding_that_quotes_the_tree_s_path_is_only_counted() {
    // actionlint escapes the path of an action it cannot parse as a Go string.
    let repo = Repo::with(&[
        RUFF_AND_MYPY,
        (".github/workflows/ci.yml", passes_nope_to("./act").as_bytes()),
        ("act/action.yml", MALFORMED.as_bytes()),
    ]);
    for (k, name) in [&b"q\"r\\s"[..], b"n\xff\\\xc3"].into_iter().enumerate() {
        let linked = repo.outside.join(std::ffi::OsStr::from_bytes(name));
        let branch = format!("linked-{k}");
        let add = ["worktree", "add", "--quiet", "-b", &branch].map(std::ffi::OsStr::new);
        repo.git(&[&add[..], &[linked.as_os_str()]].concat());
        std::fs::write(linked.join("notes.txt"), "notes\n").unwrap();
        let mut command = repo.gate_command("HEAD");
        command.current_dir(&linked);
        passes_with_actionlint_compared(gate_run(&repo, command));
    }
}

#[test]
fn only_actionlint_runs_over_the_base_beside_a_git_directory() {
    // Each stub has a finding, so that it runs over the base too, and says which tree it read and whether a .git was
    // there. pymarkdown runs outside the tree, which its file's absolute path then names.
    let [(repo, _, _), _] = passing_nope_to_one_taking("x");
    let files: [(&str, &[u8]); 3] = [("a.py", b"x = 1\n"), ("a.sh", b"#!/bin/sh\n"), ("a.md", b"# A\n")];
    repo.commit(&files, "a file for each linter");
    let log = repo.outside.join("log");
    let mut bin = std::path::PathBuf::new();
    for (linter, printed) in [
        ("ruff", "a.py:1:1: F401 old"),
        ("mypy", "a.py:1:1: error: old  [misc]"),
        ("pymarkdown", "a.md:1:1: MD001: old"),
        ("shellcheck", "a.sh:1:1: warning: old [SC2034]"),
        ("actionlint", ".github/workflows/ci.yml:1:1: old [action]"),
    ] {
        let log = log.display();
        let script = format!(
            "for file; do :; done\ncase $file in /*) cd \"${{file%/*}}\" ;; esac\n\
             [ -e .git ] && at=with || at=without\necho \"{linter} $at $(pwd -P)\" >> '{log}'\n\
             echo '{printed}'\nexit 1"
        );
        bin = repo.stub(linter, &script);
    }
    repo.put("notes.txt", b"notes\n");
    let mut command = repo.gate_command("HEAD");
    command.env("PATH", format!("{}:{}", bin.display(), std::env::var("PATH").unwrap()));
    let (code, quality) = gate_run(&repo, command);
    assert_eq!(code, 0, "{quality:#}");
    let log = std::fs::read_to_string(log).unwrap();
    let top = repo.repo.canonicalize().unwrap();
    let mut over_base: Vec<&str> =
        log.lines().filter(|l| !l.ends_with(top.to_str().unwrap())).map(|l| l.rsplit_once(' ').unwrap().0).collect();
    over_base.sort_unstable();
    let without = ["mypy without", "pymarkdown without", "ruff without", "shellcheck without"];
    assert_eq!(over_base, [&["actionlint with"], &without[..]].concat(), "{log}");
}
