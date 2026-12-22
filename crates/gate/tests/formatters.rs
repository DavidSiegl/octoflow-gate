//! The `gate` binary with the real rustfmt, ruff and gofmt on PATH, over repositories of one file of each language:
//! a line the formatter would rewrite fails the gate when the change added it, and is only counted when it is older.

use std::os::unix::ffi::OsStrExt;

use common::Repo;

mod common;

/// The exit status and standard output of `gate --base HEAD` in `repo`.
fn gate(repo: &Repo) -> (i32, String) {
    let done = repo.gate_command("HEAD").output().unwrap();
    (done.status.code().unwrap(), String::from_utf8(done.stdout).unwrap())
}

/// The repository whose base holds `path` as `base`, with `path` as `now` in the working tree.
fn changed(path: &str, base: &str, now: &str) -> Repo {
    let repo = Repo::with(&[(path, base.as_bytes())]);
    repo.put(path, now.as_bytes());
    repo
}

/// Asserts that the gate failed on the one finding `listed`, as the quality file lists it.
fn fails_on(repo: &Repo, listed: &str) {
    let (exit_code, out) = gate(repo);
    assert_eq!(exit_code, 1, "{out}");
    assert!(out.contains("- 1 findings on lines the change added; each is listed below.\n"), "{out}");
    assert!(out.contains(&format!("\n1. {listed}\n")), "{out}");
}

/// Asserts that the gate passed, counting one finding not on a line the change added.
fn counts_one(repo: &Repo) {
    let (exit_code, out) = gate(repo);
    assert_eq!(exit_code, 0, "{out}");
    assert!(out.contains("\n1 other open issues in the project are not on lines this change added"), "{out}");
}

#[test]
fn an_added_line_rustfmt_would_rewrite_fails_the_gate() {
    let repo = changed("a.rs", "fn a() {}\n", "fn a() {}\nfn  b( ) { }\n");
    fails_on(&repo, "`a.rs:2` error rustfmt: would reformat line 2");
}

#[test]
fn an_older_line_rustfmt_would_rewrite_beside_an_added_one_is_counted() {
    counts_one(&changed("a.rs", "fn  a( ) { }\n", "fn  a( ) { }\nfn b() {}\n"));
}

#[test]
fn a_rustfmt_rewrite_of_older_and_added_lines_lies_at_the_first_added_one() {
    let repo = changed("a.rs", "fn a() {\n    let x=1;\n}\n", "fn a() {\n    let x=1;\n    let y=2;\n}\n");
    fails_on(&repo, "`a.rs:3` error rustfmt: would reformat lines 2 to 3");
}

#[test]
fn rustfmt_takes_its_rules_from_the_tree_s_rustfmt_toml() {
    // By its default rules, rustfmt would also rewrite the tab, in the same hunk, at line 3.
    let repo = Repo::with(&[("a.rs", b"fn a() {}\n"), ("rustfmt.toml", b"hard_tabs = true\n")]);
    repo.put("a.rs", b"fn a() {}\nfn b() {\n\tlet x = 1;\n}\nfn  c( ) { }\n");
    fails_on(&repo, "`a.rs:5` error rustfmt: would reformat line 5");
}

#[test]
fn rustfmt_reads_no_configuration_from_outside_the_tree() {
    // A line of 110 columns, which rustfmt wraps at its default width of 100 and the user's own 200 would keep.
    let long = "fn b() -> Vec<u64> {\n    vec![1111111111, 2222222222, 3333333333, 4444444444, \
                5555555555, 6666666666, 7777777777, 88]\n}\n";
    let repo = changed("a.rs", "fn a() {}\n", &format!("fn a() {{}}\n{long}"));
    let home = repo.outside.join("config");
    std::fs::create_dir_all(home.join("rustfmt")).unwrap();
    std::fs::write(home.join("rustfmt/rustfmt.toml"), "max_width = 200\n").unwrap();
    let done = repo.gate_command("HEAD").env("XDG_CONFIG_HOME", &home).env("HOME", &repo.outside).output().unwrap();
    let out = String::from_utf8(done.stdout).unwrap();
    assert_eq!(done.status.code(), Some(1), "{out}");
    assert!(out.contains("\n1. `a.rs:3` error rustfmt: would reformat line 3\n"), "{out}");
}

#[test]
fn a_module_with_its_own_rustfmt_toml_is_judged_by_it_alone() {
    // A `vec!` that the module's own configuration keeps on one line, and that lib.rs's, rustfmt's defaults, would
    // wrap, as wider than their array width.
    let long = "pub fn b() -> Vec<u64> {\n    vec![1111111111, 2222222222, 3333333333, 4444444444, \
                5555555555, 6666666666, 7777777777, 88888]\n}\n";
    let config = b"max_width = 120\nuse_small_heuristics = \"Max\"\n";
    let repo = Repo::with(&[
        ("src/lib.rs", b"mod gen;\n"),
        ("src/gen/mod.rs", b"pub fn a() {}\n"),
        ("src/gen/rustfmt.toml", config),
    ]);
    repo.put("src/gen/mod.rs", format!("pub fn a() {{}}\n{long}").as_bytes());
    let (exit_code, out) = gate(&repo);
    assert_eq!(exit_code, 0, "{out}");
    assert!(!out.contains("rustfmt"), "{out}");
}

#[test]
fn gofmt_does_not_run_over_go_the_go_tool_leaves_out() {
    let broken = b"package a\n\nfunc (\n";
    let repo = Repo::with(&[("testdata/a.go", broken), ("_b.go", broken)]);
    repo.put("_b.go", b"package a\n\nfunc (\n\nvar x=1\n");
    let bin = repo.stub("gofmt", "echo 'gofmt ran' >&2; exit 2");
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
    let done = repo.gate_command("HEAD").env("PATH", path).output().unwrap();
    let out = String::from_utf8(done.stdout).unwrap();
    assert_eq!(done.status.code(), Some(0), "{out}");
    assert!(!out.contains("gofmt"), "{out}");
}

#[test]
fn a_formatter_that_says_it_would_rewrite_and_prints_nothing_readable_is_a_failed_condition() {
    let repo = changed("a.go", "package a\n", "package a\n\nvar x = 1\n");
    let bin = repo.stub("gofmt", "echo 'something else'; exit 1");
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
    let done = repo.gate_command("HEAD").env("PATH", path).output().unwrap();
    let out = String::from_utf8(done.stdout).unwrap();
    assert_eq!(done.status.code(), Some(1), "{out}");
    let condition = "- `gofmt` would reformat, but printed nothing the gate could read: something else\n";
    assert!(out.contains(condition), "{out}");
}

#[test]
fn an_added_line_ruff_would_reformat_fails_the_gate() {
    let repo = changed("a.py", "x = 1\n", "x = 1\ny=2\n");
    fails_on(&repo, "`a.py:2` error ruff-format: would reformat line 2");
}

#[test]
fn an_older_line_ruff_would_reformat_beside_an_added_one_is_counted() {
    counts_one(&changed("a.py", "x=1\n", "x=1\ny = 2\n"));
}

#[test]
fn a_ruff_rewrite_of_older_and_added_lines_lies_at_the_first_added_one() {
    let repo = changed("a.py", "x = 1\nz=3\n", "x = 1\nz=3\ny=2\n");
    fails_on(&repo, "`a.py:3` error ruff-format: would reformat lines 2 to 3");
}

#[test]
fn ruff_s_formatter_takes_its_rules_from_the_pyproject_toml() {
    // mypy, given rules, takes the files it checks from them.
    let rules = b"[tool.ruff.format]\nquote-style = \"single\"\n\n[tool.mypy]\nfiles = [\"a.py\"]\n";
    let repo = Repo::with(&[("a.py", b"x = 1\n"), ("pyproject.toml", rules)]);
    // By ruff's default rules, the formatter would also rewrite the quotes, in the same hunk, at line 2.
    repo.put("a.py", b"x = 1\ny = 'a'\nz=3\n");
    fails_on(&repo, "`a.py:3` error ruff-format: would reformat line 3");
}

#[test]
fn an_added_line_gofmt_would_rewrite_fails_the_gate() {
    let repo = changed("a.go", "package a\n\nvar x = 1\n", "package a\n\nvar x = 1\n\nvar y=2\n");
    fails_on(&repo, "`a.go:5` error gofmt: would reformat line 5");
}

#[test]
fn an_older_line_gofmt_would_rewrite_beside_an_added_one_is_counted() {
    counts_one(&changed("a.go", "package a\n\nvar x=1\n", "package a\n\nvar x=1\n\nvar y = 2\n"));
}

#[test]
fn a_gofmt_rewrite_of_older_and_added_lines_lies_at_the_first_added_one() {
    let repo = changed("a.go", "package a\n\nvar x=1\n", "package a\n\nvar x=1\nvar y=2\n");
    fails_on(&repo, "`a.go:4` error gofmt: would reformat lines 3 to 4");
}

#[test]
fn a_file_named_like_an_option_does_not_turn_ruff_s_formatter_off() {
    // Given before the other files, an unprotected `--stdin-filename=…` would have ruff format standard input instead.
    let repo = Repo::with(&[("a.py", b"x = 1\n"), ("--stdin-filename=b.py", b"z = 3\n")]);
    repo.put("a.py", b"x = 1\ny=2\n");
    repo.put("--stdin-filename=b.py", b"z = 3\nw = 4\n");
    fails_on(&repo, "`a.py:2` error ruff-format: would reformat line 2");
}

#[test]
fn a_tracked_file_deleted_without_staging_is_given_to_no_linter() {
    let repo = Repo::with(&[("a.rs", b"fn a() {}\n"), ("b.go", b"package b\n"), ("c.py", b"x = 1\n"), ("d.rs", b"")]);
    for gone in ["a.rs", "b.go", "c.py"] {
        std::fs::remove_file(repo.repo.join(gone)).unwrap();
    }
    repo.put("d.rs", b"fn d() {}\n");
    let (exit_code, out) = gate(&repo);
    assert_eq!(exit_code, 0, "{out}");
}

/// A function whose second line rustfmt rewraps but cannot rid of the spaces it ends with, so that it says
/// `error[internal]: left behind trailing whitespace` there and prints no diff.
const RUSTFMT_CANNOT: &str = "fn f() {\n    let _ = a.b().c().d(|x| { x   \n    }).\
                              eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee();\n}\n";

#[test]
fn an_older_line_rustfmt_cannot_format_is_counted() {
    let repo = Repo::with(&[("w.rs", RUSTFMT_CANNOT.as_bytes()), ("a.rs", b"fn a() {}\n")]);
    repo.put("a.rs", b"fn a() {}\nfn b() {}\n");
    counts_one(&repo);
}

#[test]
fn an_added_line_rustfmt_cannot_format_fails_the_gate() {
    let repo = changed("w.rs", "", RUSTFMT_CANNOT);
    fails_on(&repo, "`w.rs:2` error rustfmt: cannot format line 2: left behind trailing whitespace");
}

/// Why a formatter is given no file whose name its output could not give back as it is, as a failed condition ends.
const REFUSED_NAME: &str = ": its name, as it prints it, could name another file";

#[test]
fn a_file_whose_name_holds_a_line_break_is_a_failed_condition() {
    // rustfmt would print its `-->` line for the second file as ` --> <root>/a.rs:1:1:1`, which reads as line 1 of
    // the first, an older line, so that what it cannot format would only be counted (review 64, S2).
    let forged = "a.rs:1:1:1\n.rs";
    let repo = Repo::with(&[("a.rs", b"fn a() {}\n"), (forged, b"")]);
    repo.put(forged, RUSTFMT_CANNOT.as_bytes());
    let (exit_code, out) = gate(&repo);
    assert_eq!(exit_code, 1, "{out}");
    let condition = format!("- `rustfmt` cannot be given `a.rs:1:1:1\\x0a.rs`{REFUSED_NAME}");
    assert!(out.contains(&condition), "{out}");
}

#[test]
fn a_file_whose_name_holds_a_tab_is_a_failed_condition() {
    // ruff's formatter and gofmt print `+++ a.py\t1.py` for the second file, read up to the tab as the first, so that
    // what they would rewrite there lies at an older line of `a.py` and is only counted (review 64, S3).
    let gate_toml: &[u8] = b"[linters]\nruff = []\nmypy = []\n";
    let forged = "a.py\t1.py";
    let repo = Repo::with(&[("gate.toml", gate_toml), ("a.py", b"x = 1\n"), (forged, b"")]);
    repo.put(forged, b"y=2\n");
    let (exit_code, out) = gate(&repo);
    assert_eq!(exit_code, 1, "{out}");
    let condition = format!("- `ruff-format` cannot be given `a.py\t1.py`{REFUSED_NAME}");
    assert!(out.contains(&condition), "{out}");
}

#[test]
fn an_added_line_ruff_would_reformat_in_a_file_whose_name_is_not_utf_8_fails_the_gate() {
    // ruff's formatter prints `+++ a\u{FFFD}.py` for `a\xff.py`, which no other file is named.
    let gate_toml: &[u8] = b"[linters]\nruff = []\nmypy = []\n";
    let repo = Repo::with(&[("gate.toml", gate_toml)]);
    repo.put(std::ffi::OsStr::from_bytes(b"a\xff.py"), b"y=2\n");
    fails_on(&repo, "`a\\xff.py:1` error ruff-format: would reformat line 1");
}

#[test]
fn a_file_whose_name_is_not_utf_8_and_prints_as_another_s_is_a_failed_condition() {
    // ruff's formatter prints `+++ a\u{FFFD}.py` for `a\xff.py`, which names the other file, at an older line, so that
    // what it would rewrite there is only counted (review 64, S4).
    let gate_toml: &[u8] = b"[linters]\nruff = []\nmypy = []\n";
    let repo = Repo::with(&[("gate.toml", gate_toml), ("a\u{FFFD}.py", b"x = 1\n")]);
    repo.put(std::ffi::OsStr::from_bytes(b"a\xff.py"), b"y=2\n");
    let (exit_code, out) = gate(&repo);
    assert_eq!(exit_code, 1, "{out}");
    let condition = format!("- `ruff-format` cannot be given `a\\xff.py`{REFUSED_NAME}");
    assert!(out.contains(&condition), "{out}");
}

#[test]
fn a_rust_file_whose_name_is_not_utf_8_is_a_failed_condition() {
    // rustfmt panics on such a name, failing its run over every other file.
    let repo = Repo::with(&[("a.rs", b"fn a() {}\n")]);
    repo.put(std::ffi::OsStr::from_bytes(b"b\xff.rs"), b"fn b() {}\n");
    let (exit_code, out) = gate(&repo);
    assert_eq!(exit_code, 1, "{out}");
    let condition = "- `rustfmt` cannot be given `b\\xff.rs`: its name is not UTF-8, which it panics on\n";
    assert!(out.contains(condition), "{out}");
}

#[test]
fn a_file_with_added_lines_that_a_test_command_deletes_leaves_the_change_unjudged() {
    // No linter is given a file the working tree no longer holds after the tests (Linter::files), so that it is this,
    // not the linters, that keeps the file's added lines from going unjudged (review 64, R2-2).
    let gate_toml: &[u8] = b"[[test]]\nname = \"rm\"\ncommand = [\"rm\", \"-r\", \"gen\"]\n";
    let repo = Repo::with(&[("gate.toml", gate_toml)]);
    repo.put("gen/x.py", b"y=2\n");
    let done = repo.gate_command("HEAD").output().unwrap();
    let said = String::from_utf8_lossy(&done.stderr);
    assert_eq!(done.status.code(), Some(2), "{said}");
    assert!(said.contains("cannot read gen/x.py, which the change edits"), "{said}");
}

#[test]
fn a_file_rustfmt_would_change_only_the_line_ends_of_is_found_beside_another_s_rewrite() {
    let repo = Repo::with(&[
        ("rustfmt.toml", b"newline_style = \"Unix\"\n"),
        ("old.rs", b"fn  a( ) { }\n"),
        ("mixed.rs", b"fn a() {}\r\nfn b() {}\n"),
    ]);
    repo.put("new.rs", b"fn a() {}\nfn b() {}\r\n");
    // The line added here ends as the configuration says; the one that does not is older.
    repo.put("mixed.rs", b"fn a() {}\r\nfn b() {}\nfn c() {}\n");
    fails_on(&repo, "`new.rs:2` error rustfmt: would change the file's line ends");
    let (_, out) = gate(&repo);
    assert!(out.contains("\n2 other open issues in the project"), "{out}");
}

#[test]
fn a_line_that_ends_against_a_windows_newline_style_is_found_however_the_style_is_written() {
    for style in ["Windows", "windows"] {
        let repo = Repo::with(&[
            ("rustfmt.toml", format!("newline_style = \"{style}\"\n").as_bytes()),
            ("a.rs", b"fn a() {}\r\nfn b() {}\r\n"),
        ]);
        repo.put("a.rs", b"fn a() {}\r\nfn b() {}\r\nfn c() {}\n");
        fails_on(&repo, "`a.rs:3` error rustfmt: would change the file's line ends");
    }
}
