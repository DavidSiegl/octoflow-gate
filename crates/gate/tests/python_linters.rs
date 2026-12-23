//! ruff and mypy as the `gate` binary runs them over a real git repository, with stubs on PATH that print what each
//! one does: what they are given, and how what ruff prints of a Python file is placed on the lines git counts.

use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;

use common::Repo;
use gate::one_line;

mod common;

/// A repository whose base holds rules for ruff, and f.py of three lines.
fn repo() -> Repo {
    Repo::with(&[("pyproject.toml", b"[tool.ruff]\n"), ("f.py", b"line1 = 1\nline2 = 2\nline3 = 3\n")])
}

/// f.py's base with `more` after it.
fn appended(more: &[u8]) -> Vec<u8> {
    [b"line1 = 1\nline2 = 2\nline3 = 3\n", more].concat()
}

/// The exit status and the quality file of `gate --base HEAD` in `repo`, with the linters' stubs and `env` in its
/// environment.
fn gate(repo: &Repo, env: &[(&str, &str)]) -> (Option<i32>, String) {
    let mut command = repo.gate_command("HEAD");
    command.arg("--python").arg(common::python()).env("PATH", repo.stub_linters());
    let done = command.envs(env.iter().copied()).output().unwrap();
    (done.status.code(), String::from_utf8(done.stdout).unwrap())
}

/// What ruff is given whatever the rules, between them and the files: how it prints, and to rewrite nothing.
const RUFF_OUTPUT: [&str; 5] = ["--output-format", "concise", "--no-cache", "--no-fix", "--no-fix-only"];
/// What mypy is given whatever the rules, between them and the files: how it prints, and to keep no cache.
const MYPY_OUTPUT: [&str; 6] =
    ["--show-column-numbers", "--hide-error-end", "--no-pretty", "--no-error-summary", "--cache-dir", "/dev/null"];

#[test]
fn ruff_and_mypy_are_given_the_rules_and_every_python_file_where_the_rules_name_no_mypy_targets() {
    let repo = repo();
    repo.put("sub/g.py", b"g = 1\n");
    repo.put("notes.txt", b"no Python\n");
    repo.git(&["add", "sub/g.py", "notes.txt"]);
    repo.put("f.py", &appended(b"new4 = 4\n"));
    let rules = repo.repo.join("pyproject.toml");
    let rules = rules.to_str().unwrap();
    // Whatever syntax the environment gives git's pathspecs, every tracked file is listed.
    for name in ["GIT_LITERAL_PATHSPECS", "GIT_GLOB_PATHSPECS", "GIT_NOGLOB_PATHSPECS"] {
        assert_eq!(gate(&repo, &[(name, "1")]).0, Some(0), "{name}");
        let files = ["--", "f.py", "sub/g.py"];
        assert_eq!(repo.argv("ruff"), [&["check", "--config", rules], &RUFF_OUTPUT[..], &files].concat(), "{name}");
        assert_eq!(repo.argv("mypy"), [&["--config-file", rules], &MYPY_OUTPUT[..], &files].concat(), "{name}");
    }
}

#[test]
fn mypy_is_given_the_rules_alone_where_they_name_its_files_packages_or_modules() {
    let repo = repo();
    let rules = repo.repo.join("pyproject.toml");
    let given = [&["--config-file", rules.to_str().unwrap()], &MYPY_OUTPUT[..], &["--"]].concat();
    for (k, named) in ["files = [\"f.py\"]", "packages = [\"p\"]", "modules = \"m\""].iter().enumerate() {
        repo.commit(&[("pyproject.toml", format!("[tool.mypy]\n{named}\n").as_bytes())], named);
        repo.put("f.py", &appended(format!("new{k} = {k}\n").as_bytes()));
        let (status, file) = gate(&repo, &[]);
        assert_eq!(status, Some(0), "{named}: {file}");
        assert_eq!(repo.argv("mypy"), given, "{named}");
    }
}

#[test]
fn mypy_reads_the_files_gate_toml_gives_it_where_the_rules_name_no_targets() {
    let repo = repo();
    repo.put("gate.toml", b"[linters]\nmypy = [\"src/**/*.py\"]\n");
    repo.put("src/g.py", b"g = 1\n");
    repo.git(&["add", "gate.toml", "src/g.py"]);
    repo.git(&["commit", "--quiet", "-m", "mypy's files"]);
    repo.put("f.py", &appended(b"new4 = 4\n"));
    let (status, file) = gate(&repo, &[]);
    assert_eq!(status, Some(0), "{file}");
    let argv = repo.argv("mypy");
    let files = argv.iter().position(|word| word == "--").map(|k| &argv[k + 1..]);
    assert_eq!(files, Some(&["src/g.py".to_string()][..]), "{argv:?}");
}

#[test]
fn without_a_pyproject_toml_ruff_and_mypy_run_on_their_defaults_whatever_the_tree_configures() {
    // ruff.toml and mypy.ini are what each would read by itself.
    let repo = Repo::with(&[("f.py", b"line1 = 1\n"), ("ruff.toml", b"lint.ignore = [\"F401\"]\n"), ("mypy.ini", b"")]);
    repo.put("f.py", b"line1 = 1\nnew2 = 2\n");
    let (status, file) = gate(&repo, &[]);
    assert_eq!(status, Some(0), "{file}");
    assert_eq!(repo.argv("ruff"), [&["check", "--isolated"], &RUFF_OUTPUT[..], &["--", "f.py"]].concat());
    assert_eq!(repo.argv("mypy"), [&["--config-file", ""], &MYPY_OUTPUT[..], &["--", "f.py"]].concat());
    assert!(file.contains("judged the working tree at"), "{file}");
    assert!(!file.contains("by the rules from"), "{file}");
}

#[test]
fn the_rules_are_those_beside_the_gate_toml_config_names_and_none_when_none_is_there() {
    let repo = repo();
    repo.put("f.py", &appended(b"new4 = 4\n"));
    let settings = repo.outside.join("gate.toml");
    std::fs::write(&settings, "").unwrap();
    let rules = repo.outside.join("pyproject.toml");
    let judged = |repo: &Repo| {
        let mut command = repo.gate_command("HEAD");
        command.arg("--config").arg(&settings).env("PATH", repo.stub_linters());
        let done = command.output().unwrap();
        assert_eq!(done.status.code(), Some(0), "{}", String::from_utf8_lossy(&done.stderr));
        String::from_utf8(done.stdout).unwrap()
    };
    // The tree's own pyproject.toml is not beside the settings, so it rules nothing.
    let file = judged(&repo);
    assert_eq!(repo.argv("ruff")[..2], ["check", "--isolated"]);
    let intro = format!(
        ", by the rules from the defaults (there is no `{}`), with the settings from `{}`.",
        rules.display(),
        settings.display()
    );
    assert!(file.contains(&intro), "{file}");
    std::fs::write(&rules, "[tool.ruff]\n").unwrap();
    let file = judged(&repo);
    assert_eq!(repo.argv("ruff")[..3], ["check", "--config", rules.to_str().unwrap()]);
    assert_eq!(repo.argv("mypy")[..2], ["--config-file", rules.to_str().unwrap()]);
    let intro = format!(", by the rules from `{}`, with the settings from `{}`.", rules.display(), settings.display());
    assert!(file.contains(&intro), "{file}");
}

#[test]
fn pymarkdown_runs_in_a_directory_of_its_own_on_absolute_paths() {
    // It would read the tree's pyproject.toml from its current directory beside the rules it is given.
    let repo = repo();
    repo.put("README.md", b"# Title\n");
    repo.git(&["add", "README.md"]);
    repo.git(&["commit", "--quiet", "-m", "readme"]);
    repo.put("README.md", b"# Title\n\nnew\n");
    let readme = repo.repo.join("README.md");
    let readme = readme.to_str().unwrap();
    repo.says("pymarkdown", format!("{readme}:3:1: MD047: Each file should end with a single newline\n").as_bytes());
    let path = repo.stub_linters();
    let cwd = repo.outside.join("pymarkdown.cwd");
    let stubs = repo.outside.join("stubs/pymarkdown");
    let script = format!(
        "pwd > '{}'\nprintf '%s\\n' \"$@\" > '{stubs}.argv'\ncat '{stubs}.out'\nexit 1",
        cwd.display(),
        stubs = stubs.display()
    );
    repo.stub("pymarkdown", &script);
    let done = repo.gate_command("HEAD").env("PATH", path).output().unwrap();
    let file = String::from_utf8(done.stdout).unwrap();
    assert_eq!(done.status.code(), Some(1), "{file}");
    assert!(file.contains("1. `README.md:3` error pymarkdown MD047: Each file should end"), "{file}");
    let rules = repo.repo.join("pyproject.toml");
    assert_eq!(repo.argv("pymarkdown"), ["--config", rules.to_str().unwrap(), "--strict-config", "scan", "--", readme]);
    let ran_in = std::fs::read_to_string(cwd).unwrap();
    let ran_in = std::path::Path::new(ran_in.trim_end());
    assert!(!ran_in.starts_with(&repo.repo) && !ran_in.exists(), "{}", ran_in.display());
}

#[test]
fn mypy_s_error_on_an_added_line_fails_the_gate_and_its_note_does_not() {
    let repo = repo();
    repo.put("f.py", &appended(b"tokens = []\n"));
    repo.says(
        "mypy",
        b"f.py:4:1: error: Need type annotation for \"tokens\"  [var-annotated]\n\
                        f.py:4:1: note: See https://x\n",
    );
    let (status, file) = gate(&repo, &[]);
    assert_eq!(status, Some(1));
    assert!(file.contains("- 1 findings on lines the change added; each is listed below.\n"), "{file}");
    assert!(file.contains("1. `f.py:4` error mypy var-annotated: Need type annotation for \"tokens\"\n"), "{file}");
    assert!(!file.contains("See https://x"), "{file}");
}

#[test]
fn a_carriage_return_inside_an_added_python_line_fails_the_gate() {
    // Python ends a line at the lone \r and git does not, so ruff's line 6 is git's line 5, the second added line.
    // Without the condition, the finding sits on no added line and the gate passes. A \r\n is one end.
    let repo = repo();
    repo.put("f.py", &appended(b"crlf = 1\r\npass\rimport os\n"));
    repo.says("ruff", b"f.py:6:8: F401 [*] `os` imported but unused\n");
    let (status, file) = gate(&repo, &[]);
    assert_eq!(status, Some(1));
    assert!(file.contains("- `f.py:5` holds `\\r`, which a linter that reads the file ends a line at"), "{file}");
    assert!(!file.contains("ruff F401"), "{file}");
}

#[test]
fn a_file_name_that_holds_a_line_separator_keeps_its_findings() {
    let repo = repo();
    let names = ["a\u{85}b.py", "a\u{2028}b.py", "a\u{1c}b.py", "a\rb.py"];
    let mut printed = String::new();
    for name in names {
        repo.put(name, b"x = 1\n");
        repo.git(&["add", name]);
        printed += &format!("{name}:1:1: F401 `os` imported but unused\n");
    }
    repo.says("ruff", printed.as_bytes());
    let (status, file) = gate(&repo, &[]);
    assert_eq!(status, Some(1));
    assert!(file.contains("- 4 findings on lines the change added"), "{file}");
    for name in names {
        assert!(file.contains(&format!("`{}:1` error ruff F401", one_line(name))), "{name:?} {file}");
    }
}

#[test]
fn a_file_name_that_is_not_utf8_is_judged() {
    let repo = repo();
    let name = OsStr::from_bytes(b"f\xe9.py");
    repo.put(name, b"a = 1\n");
    repo.git(&[OsStr::new("add"), name]);
    repo.git(&["commit", "--quiet", "-m", "latin-1 name"]);
    repo.put(name, b"a = 1\nb = 2  # noqa: E501\n");
    // ruff prints U+FFFD for each byte of the name that is not UTF-8; a tool may also print the bytes themselves.
    for printed in [&b"f\xe9.py"[..], "f\u{fffd}.py".as_bytes()] {
        repo.says("ruff", &[printed, b":2:1: E501 Line too long (130 > 120)\n"].concat());
        let (status, file) = gate(&repo, &[]);
        assert_eq!(status, Some(1));
        // The name's undecodable byte is written as an escape.
        assert!(file.contains("1. `f\\xe9.py:2` error ruff E501: Line too long (130 > 120)\n"), "{file}");
        assert!(!file.contains("none the gate could read"), "{file}");
        assert!(file.split_once("## Suppressions").unwrap().1.contains("f\\xe9.py:2"), "{file}");
    }
}

/// The exit status and the quality file of `gate --base HEAD` in `repo` with the workspace's own mypy, the one
/// beside [`common::python`], ahead of PATH; ruff and its formatter are off, by the `gate.toml` [`real_mypy_repo`]
/// commits.
fn gate_with_real_mypy(repo: &Repo) -> (Option<i32>, String) {
    let python = common::python();
    let bin = python.parent().unwrap();
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
    let done = repo.gate_command("HEAD").arg("--python").arg(&python).env("PATH", path).output().unwrap();
    (done.status.code(), String::from_utf8(done.stdout).unwrap())
}

/// A repository whose base holds `rules` as its pyproject.toml, a gate.toml that leaves only mypy of the Python
/// linters, and f.py, which the work tree then gives `added` after its one line.
fn real_mypy_repo(rules: &[u8], added: &[u8]) -> Repo {
    let settings = ("gate.toml", &b"[linters]\nruff = []\nruff-format = []\n"[..]);
    let repo = Repo::with(&[("pyproject.toml", rules), settings, ("f.py", b"one = 1\n")]);
    repo.put("f.py", &[&b"one = 1\n"[..], added].concat());
    repo
}

#[test]
fn rules_with_only_a_project_table_have_mypy_find_a_type_error_in_a_changed_file() {
    let repo = real_mypy_repo(b"[project]\nname = \"p\"\nversion = \"0\"\n", b"two: int = \"2\"\n");
    let (status, file) = gate_with_real_mypy(&repo);
    assert_eq!(status, Some(1), "{file}");
    assert!(file.contains("1. `f.py:2` error mypy assignment: Incompatible types in assignment"), "{file}");
    assert!(!file.contains("`mypy` failed"), "{file}");
}

#[test]
fn a_mypy_option_without_files_judges_the_gate_s_files() {
    // Without disallow_untyped_defs, mypy finds nothing in an unannotated function.
    let added = b"\n\ndef two(x):\n    return x\n";
    let repo = real_mypy_repo(b"[tool.mypy]\ndisallow_untyped_defs = true\n", added);
    let (status, file) = gate_with_real_mypy(&repo);
    assert_eq!(status, Some(1), "{file}");
    assert!(file.contains("1. `f.py:4` error mypy no-untyped-def: Function is missing a type annotation"), "{file}");
}

#[test]
fn files_named_like_a_mypy_option_or_a_file_of_arguments_are_checked_as_files() {
    // Read as an option, --platform=x.py would have mypy skip the branch for Linux; read as a file of arguments,
    // @a.py would be replaced by the lines of the empty a.py, and its own error go unchecked (cross-review 84, S1 and
    // R2-1).
    let repo = real_mypy_repo(b"[project]\nname = \"p\"\nversion = \"0\"\n", b"");
    repo.commit(&[("--platform=x.py", b""), ("a.py", b"")], "files named like an option and an argument file");
    repo.put("f.py", b"one = 1\nimport sys\nif sys.platform == \"linux\":\n    two: int = \"2\"\n");
    repo.put("@a.py", b"three: int = \"3\"\n");
    repo.git(&["add", "@a.py"]);
    let (status, file) = gate_with_real_mypy(&repo);
    assert_eq!(status, Some(1), "{file}");
    assert!(file.contains("`f.py:4` error mypy assignment: Incompatible types in assignment"), "{file}");
    assert!(file.contains("`@a.py:1` error mypy assignment: Incompatible types in assignment"), "{file}");
}

#[test]
fn two_same_named_modules_outside_a_package_fail_the_gate_with_both_and_the_setting_that_tells_them_apart() {
    // An option mypy does not know has it print a warning before the error.
    for rules in ["[project]\nname = \"p\"\nversion = \"0\"\n", "[tool.mypy]\nno_such_option = true\n"] {
        let repo = real_mypy_repo(rules.as_bytes(), b"");
        // Paths long enough that the message, cut as another failure's is, would lose the second.
        let [a, b] = ["a", "b"].map(|dir| format!("{}/conftest.py", dir.repeat(120)));
        repo.commit(&[(&a, b""), (&b, b"")], "two conftest.py");
        repo.put("f.py", b"one = 1\ntwo = 2\n");
        let (status, file) = gate_with_real_mypy(&repo);
        assert_eq!(status, Some(1), "{rules}{file}");
        let failed = format!(
            "`mypy` failed with exit status 2: {b}: error: Duplicate module named \"conftest\" (also at \"{a}\"); \
             `explicit_package_bases = true` in `[tool.mypy]`"
        );
        assert!(file.contains(&failed), "{rules}{file}");
    }
}

/// Asserts that where the tree holds the empty files `modules`, two of which mypy, by `rules`, gives one name though
/// explicit_package_bases is set, the failed condition names each place that says what mypy checks, and that `cure`,
/// the path and text of a pyproject.toml or gate.toml that has only one of the two checked, cures it (review 134, R1-1
/// and R2-1).
fn assert_checking_one_cures_the_clash(modules: &[&str], rules: &str, cure: (&str, &str)) {
    let repo = real_mypy_repo(format!("[tool.mypy]\nexplicit_package_bases = true\n{rules}").as_bytes(), b"");
    let modules: Vec<(&str, &[u8])> = modules.iter().map(|&path| (path, &b""[..])).collect();
    repo.commit(&modules, "two modules of one name");
    repo.put("f.py", b"one = 1\ntwo = 2\n");
    let (status, file) = gate_with_real_mypy(&repo);
    assert_eq!(status, Some(1), "{file}");
    assert!(file.contains("Duplicate module named"), "{file}");
    let advice =
        "where it does not, have only one of the two checked, by `files`, `packages`, `modules` or `exclude` in \
                  `[tool.mypy]` where that names what mypy checks, else by `[linters] mypy` in `gate.toml`";
    assert!(file.contains(advice), "{file}");
    repo.commit(&[(cure.0, cure.1.as_bytes())], "only one checked");
    repo.put("f.py", b"one = 1\ntwo = 2\nthree = 3\n");
    let (status, file) = gate_with_real_mypy(&repo);
    assert_eq!(status, Some(0), "{file}");
}

/// Directories whose names are no Python identifiers, which explicit_package_bases does not name modules by.
const NOT_IDENTIFIERS: [&str; 2] = ["a-b/conftest.py", "c-d/conftest.py"];

#[test]
fn a_clash_in_directories_not_named_like_identifiers_is_cured_by_the_globs() {
    let globs = "[linters]\nruff = []\nruff-format = []\nmypy = [\"f.py\", \"a-b/*.py\"]\n";
    assert_checking_one_cures_the_clash(&NOT_IDENTIFIERS, "", ("gate.toml", globs));
}

#[test]
fn a_clash_of_a_module_with_a_package_is_cured_by_the_globs() {
    let globs = "[linters]\nruff = []\nruff-format = []\nmypy = [\"f.py\", \"pkg/*.py\"]\n";
    assert_checking_one_cures_the_clash(&["pkg/__init__.py", "pkg.py"], "", ("gate.toml", globs));
}

#[test]
fn a_clash_among_the_rules_files_is_cured_by_naming_fewer() {
    let cured = "[tool.mypy]\nexplicit_package_bases = true\nfiles = [\"f.py\", \"a-b\"]\n";
    let rules = "files = [\"f.py\", \"a-b\", \"c-d\"]\n";
    assert_checking_one_cures_the_clash(&NOT_IDENTIFIERS, rules, ("pyproject.toml", cured));
}

#[test]
fn a_clash_beneath_a_directory_the_rules_name_is_cured_by_exclude() {
    let cured = "[tool.mypy]\nexplicit_package_bases = true\nfiles = [\".\"]\nexclude = [\"^c-d/\"]\n";
    assert_checking_one_cures_the_clash(&NOT_IDENTIFIERS, "files = [\".\"]\n", ("pyproject.toml", cured));
}

#[test]
fn a_module_the_rules_packages_name_twice_is_cured_by_naming_it_once() {
    let cured = "[tool.mypy]\nexplicit_package_bases = true\npackages = [\"p\"]\n";
    let rules = "packages = [\"p\", \"p.m\"]\n";
    assert_checking_one_cures_the_clash(&["p/__init__.py", "p/m/__init__.py"], rules, ("pyproject.toml", cured));
}

/// A repository to run [`gate_with_real_mypy`] in with a src layout, `rules` as its pyproject.toml and an empty file
/// at each of `conftests`, whose change has tests/a/test_a.py misuse, on line 2, a type it imports from src/pkg.
fn src_layout_repo(rules: &[u8], conftests: &[&str]) -> Repo {
    let repo = real_mypy_repo(rules, b"");
    repo.commit(
        &[
            ("src/pkg/__init__.py", b""),
            ("src/pkg/m.py", b"def f() -> int:\n    return 1\n"),
            ("tests/a/test_a.py", b""),
        ],
        "a src layout",
    );
    let conftests: Vec<(&str, &[u8])> = conftests.iter().map(|&path| (path, &b""[..])).collect();
    repo.commit(&conftests, "conftest.py files");
    repo.put("tests/a/test_a.py", b"from pkg.m import f\nx: str = f()\n");
    repo
}

/// Asserts that the gate judges the change of [`src_layout_repo`] with `rules` and `conftests`, and finds the misuse.
fn assert_misuse_found(rules: &[u8], conftests: &[&str]) {
    let (status, file) = gate_with_real_mypy(&src_layout_repo(rules, conftests));
    assert_eq!(status, Some(1), "{file}");
    assert!(file.contains("- 1 findings on lines the change added"), "{file}");
    assert!(file.contains("1. `tests/a/test_a.py:2` error mypy assignment: Incompatible types"), "{file}");
}

#[test]
fn the_imports_of_a_src_layout_without_a_clash_are_followed() {
    assert_misuse_found(b"[tool.mypy]\n", &["tests/a/conftest.py"]);
}

#[test]
fn the_settings_a_clash_names_cure_it_in_a_src_layout() {
    let rules = b"[tool.mypy]\nexplicit_package_bases = true\nmypy_path = \"src\"\n";
    assert_misuse_found(rules, &["tests/a/conftest.py", "tests/b/conftest.py"]);
}

#[test]
fn a_clash_in_a_src_layout_fails_the_gate_where_missing_imports_are_ignored() {
    // There --explicit-package-bases would have mypy exit 0, the misused type unseen behind an import it cannot follow.
    let rules = b"[tool.mypy]\nignore_missing_imports = true\n";
    let repo = src_layout_repo(rules, &["tests/a/conftest.py", "tests/b/conftest.py"]);
    let (status, file) = gate_with_real_mypy(&repo);
    assert_eq!(status, Some(1), "{file}");
    assert!(file.contains("Duplicate module named"), "{file}");
}

/// A repository to run [`gate_with_real_mypy`] in, whose change has f.py import ignored.py, a file git ignores with a
/// type error, and then hold `added`.
fn repo_importing_an_ignored_file(added: &[u8]) -> Repo {
    let repo = real_mypy_repo(b"[tool.mypy]\n", b"");
    repo.commit(&[(".gitignore", b"ignored.py\n")], "ignore ignored.py");
    repo.put("ignored.py", b"wrong: int = \"1\"\n");
    repo.put("f.py", &[&b"one = 1\nimport ignored\n"[..], added].concat());
    repo
}

#[test]
fn a_type_error_only_in_an_ignored_file_that_a_judged_one_imports_fails_nothing() {
    let (status, file) = gate_with_real_mypy(&repo_importing_an_ignored_file(b""));
    assert_eq!(status, Some(0), "{file}");
    assert!(!file.contains("mypy"), "{file}");
}

#[test]
fn of_type_errors_in_a_judged_and_an_ignored_file_only_the_judged_one_s_is_listed() {
    let (status, file) = gate_with_real_mypy(&repo_importing_an_ignored_file(b"two: int = \"2\"\n"));
    assert_eq!(status, Some(1), "{file}");
    assert!(file.contains("- 1 findings on lines the change added"), "{file}");
    assert!(file.contains("1. `f.py:3` error mypy assignment: Incompatible types in assignment"), "{file}");
    assert!(!file.contains("ignored.py"), "{file}");
}

#[test]
fn a_mypy_that_exits_1_with_no_finding_in_a_file_fails_the_gate() {
    let repo = repo();
    repo.put("f.py", &appended(b"new4 = 4\n"));
    // The second has a finding's shape, but the path it names is no file.
    for said in ["Something went wrong", "mypy: error: something went wrong"] {
        repo.says("mypy", format!("{said}\n").as_bytes());
        let (status, file) = gate(&repo, &[]);
        assert_eq!(status, Some(1), "{file}");
        assert!(file.contains(&format!("`mypy` reported findings, but none the gate could read: {said}")), "{file}");
    }
}

#[test]
fn a_type_error_in_a_judged_file_that_mypy_names_through_a_link_fails_the_gate() {
    // review 131, F1
    let repo = real_mypy_repo(b"[tool.mypy]\nfiles = [\"link\"]\n", b"");
    std::os::unix::fs::symlink("src", repo.repo.join("link")).unwrap();
    repo.commit(&[("src/g.py", b"one = 1\n")], "a directory and a link to it");
    repo.put("src/g.py", b"one = 1\ntwo: int = \"2\"\n");
    let (status, file) = gate_with_real_mypy(&repo);
    assert_eq!(status, Some(1), "{file}");
    assert!(file.contains("none the gate could read: link/g.py:2"), "{file}");
}

/// The exit status and the quality file of [`gate`] where mypy prints `printed`, in a repository that tracks the
/// empty file `tracked` and has the files ignored.py and gen, which git ignores.
fn gate_beside_ignored_files(tracked: &str, printed: &str) -> (Option<i32>, String) {
    let repo = repo();
    repo.commit(&[(".gitignore", b"/ignored.py\n/gen\n"), (tracked, b"")], "ignored files");
    repo.put("ignored.py", b"");
    repo.put("gen", b"");
    repo.put("f.py", &appended(b"new4 = 4\n"));
    repo.says("mypy", printed.as_bytes());
    gate(&repo, &[])
}

#[test]
fn an_error_in_an_ignored_file_hides_nothing_else_mypy_prints() {
    let ignored = "ignored.py:1:1: error: Bad  [misc]\n";
    let cases = [
        // review 131, F2: a location the gate cannot read, and output that is no finding.
        ("a:b.py", format!("{ignored}a:b.py:1:1: error: Bad  [misc]\n")),
        ("g.py", format!("{ignored}Something went wrong\n")),
        // review 131, S1: the start of a judged file's name read as an ignored file's, in an error and in a note.
        ("gen: error: b.py", "gen: error: b.py:1:1: error: Bad  [misc]\n".to_string()),
        ("gen: note: b.py", format!("{ignored}gen: note: b.py:1:1: error: Bad  [misc]\n")),
        // review 131, S2: the end of a judged file's name read as an ignored file's.
        ("\ngen", "\ngen:1:1: error: Bad  [misc]\n".to_string()),
    ];
    for (tracked, printed) in cases {
        let (status, file) = gate_beside_ignored_files(tracked, &printed);
        assert_eq!(status, Some(1), "{printed}{file}");
        assert!(file.contains("`mypy` reported findings, but none the gate could read"), "{printed}{file}");
    }
}

#[test]
fn a_note_beside_an_error_in_an_ignored_file_fails_nothing() {
    let printed = "ignored.py:1:1: error: Bad  [misc]\nignored.py:1:1: note: See https://x\n\
                   f.py:1:1: note: By default the bodies of untyped functions are not checked\n";
    let (status, file) = gate_beside_ignored_files("g.py", printed);
    assert_eq!(status, Some(0), "{file}");
}
