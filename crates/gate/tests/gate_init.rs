//! `gate init` as its users run it: what it prints, writes and exits with.

mod common;

use std::process::{Command, Output};

use common::Repo;

/// `gate init`, run in `dir`.
fn gate_init(dir: &std::path::Path) -> Output {
    Command::new(env!("CARGO_BIN_EXE_gate")).arg("init").current_dir(dir).output().unwrap()
}

#[test]
fn a_tree_of_every_kind_gets_a_starter_the_gate_then_reads() {
    let repo = Repo::with(&[
        ("Cargo.toml", b"[workspace]\n"),
        ("Cargo.lock", b""),
        ("pyproject.toml", b"[tool.pytest.ini_options]\n"),
        ("uv.lock", b""),
        ("go.mod", b"module example.com/m\n"),
        ("package.json", b"{}\n"),
    ]);
    let done = gate_init(&repo.repo);
    assert_eq!(done.status.code(), Some(0), "{}", String::from_utf8_lossy(&done.stderr));
    assert_eq!(String::from_utf8(done.stdout).unwrap(), "written gate.toml\nwritten .config/nextest.toml\n");
    let text = std::fs::read_to_string(repo.repo.join("gate.toml")).unwrap();
    assert_eq!(text.matches("[[test]]\n").count(), 4, "{text}");
    assert!(text.contains("pytest = true\n") && text.contains("python = \".venv/bin/python\"\n"), "{text}");
    repo.commit(&[], "init");
    // The settings read: the gate gets past them to the report --tests names, which it cannot read.
    let done = repo.gate("HEAD", &["--tests".as_ref(), repo.outside.join("none.xml").as_os_str()]);
    let err = String::from_utf8_lossy(&done.stderr);
    assert!(!err.contains("gate's settings") && err.contains("none.xml"), "{err}");
}

#[test]
fn a_gate_toml_there_is_kept_and_init_exits_1() {
    let repo = Repo::with(&[("gate.toml", b"# mine\n"), ("Cargo.toml", b"")]);
    let done = gate_init(&repo.repo);
    assert_eq!(done.status.code(), Some(1));
    assert_eq!(String::from_utf8(done.stdout).unwrap(), "kept gate.toml\n");
    assert_eq!(repo.git(&["status", "--porcelain", "--ignored"]), "");
}

#[test]
fn a_nextest_toml_there_is_kept_and_named_on_standard_error() {
    let repo = Repo::with(&[("Cargo.toml", b""), (".config/nextest.toml", b"# mine\n")]);
    let done = gate_init(&repo.repo);
    assert_eq!(done.status.code(), Some(0));
    assert_eq!(String::from_utf8(done.stdout).unwrap(), "written gate.toml\nkept .config/nextest.toml\n");
    assert!(String::from_utf8_lossy(&done.stderr).contains("`gate` profile"));
    assert_eq!(std::fs::read_to_string(repo.repo.join(".config/nextest.toml")).unwrap(), "# mine\n");
}

#[test]
fn outside_a_checkout_or_with_arguments_init_exits_2() {
    let repo = Repo::with(&[("README.md", b"")]);
    let done = gate_init(&repo.outside);
    assert_eq!(done.status.code(), Some(2));
    let err = String::from_utf8_lossy(&done.stderr);
    assert!(err.starts_with("gate: error: ") && err.contains("is not in a git work tree"), "{err}");
    assert!(std::fs::read_dir(&repo.outside).unwrap().next().is_none());
    let done = Command::new(env!("CARGO_BIN_EXE_gate")).args(["init", "--force"]).output().unwrap();
    assert_eq!(done.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&done.stderr).contains("gate: error: init takes no arguments, not: --force"));
    let done = Command::new(env!("CARGO_BIN_EXE_gate")).arg("--help").output().unwrap();
    assert_eq!(done.status.code(), Some(0));
    assert!(String::from_utf8(done.stdout).unwrap().contains("gate init"));
}
