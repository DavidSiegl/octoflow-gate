//! The `gate` binary with the real ruff, mypy, pymarkdown, shellcheck and actionlint on PATH, over a changed file at
//! the top of the tree named like one of the linter's options: the linter reads it as a file, and its finding there is
//! reported on that path.

use common::Repo;

mod common;

/// Asserts that `gate --base HEAD` in the repository whose base holds `path` as `base`, with `path` as `now` in the
/// working tree and `settings` as its gate.toml, fails on the one finding whose line in the quality file starts
/// with `listed`.
fn fails_on(path: &str, base: &str, now: &str, settings: &str, listed: &str) {
    let repo = Repo::with(&[(path, base.as_bytes()), ("gate.toml", settings.as_bytes())]);
    repo.put(path, now.as_bytes());
    let done = repo.gate_command("HEAD").arg("--python").arg(common::python()).output().unwrap();
    let out = String::from_utf8(done.stdout).unwrap();
    assert_eq!(done.status.code(), Some(1), "{out}");
    assert!(out.contains("- 1 findings on lines the change added; each is listed below.\n"), "{out}");
    assert!(out.contains(&format!("\n1. {listed}")), "{out}");
}

#[test]
fn ruff_lints_a_file_named_like_its_stdin_filename_option() {
    // Read as the option, the name had ruff lint standard input, which is empty, and pass.
    let listed = "`--stdin-filename=a.py:2` error ruff F401: `os` imported but unused";
    fails_on("--stdin-filename=a.py", "x = 1\n", "x = 1\nimport os\n", "[linters]\nmypy = []\n", listed);
}

#[test]
fn mypy_checks_a_file_named_like_its_cache_dir_option() {
    // Read as the option, the name left mypy without a file to check, which it fails on.
    let listed = "`--cache-dir=a.py:2` error mypy assignment: Incompatible types in assignment \
                  (expression has type \"str\", variable has type \"int\")";
    fails_on("--cache-dir=a.py", "x = 1\n", "x = 1\ny: int = \"s\"\n", "[linters]\nruff = []\n", listed);
}

#[test]
fn pymarkdown_scans_a_file_named_like_its_disable_rules_option() {
    // pymarkdown is given absolute paths, which no option starts like; the `--` after `scan` holds whatever it is given.
    let listed = "`--disable-rules=md047.md:3` error pymarkdown MD047: Each file should end with a single newline \
                  character. (single-trailing-newline)";
    fails_on("--disable-rules=md047.md", "# T\n", "# T\n\nx", "", listed);
}

#[test]
fn shellcheck_checks_a_file_named_like_its_exclude_option() {
    // Read as the option, the name left shellcheck without a file to check, which it fails on.
    let listed = "`--exclude=SC2086.sh:2` note shellcheck SC2086: Double quote to prevent globbing and word splitting.";
    fails_on("--exclude=SC2086.sh", "#!/bin/sh\n", "#!/bin/sh\necho $1\n", "", listed);
}

#[test]
fn actionlint_checks_a_file_named_like_its_shellcheck_option() {
    // Read as the option, the name was the shellcheck actionlint runs, and actionlint, given no file, checked the
    // workflows under .github/workflows, of which there are none, and passed.
    let base = "on: push\njobs:\n  a:\n    runs-on: ubuntu-latest\n    steps:\n      - run: echo\n";
    let now = format!("{base}      - run: echo ${{{{ github.event.issue.title }}}}\n");
    let listed = "`-shellcheck=a.yml:7` error actionlint expression: \"github.event.issue.title\" is potentially \
                  untrusted.";
    fails_on("-shellcheck=a.yml", base, &now, "[linters]\nactionlint = [\"*.yml\"]\n", listed);
}
