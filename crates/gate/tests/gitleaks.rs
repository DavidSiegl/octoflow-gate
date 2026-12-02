//! The `gate` binary with the real gitleaks, over a repository of a text file, with gitleaks' default rules.

use std::path::Path;

use common::Repo;

mod common;

/// An AWS access key ID of the form gitleaks' `aws-access-token` rule matches, made up for these tests.
const KEY: &str = "AKIAJ5XQ2RTVLK7MBW3N";

/// The exit status and standard output of `gate --base HEAD` in `repo`, with `path` as its PATH when given.
fn gate(repo: &Repo, path: Option<&Path>) -> (i32, String) {
    let mut command = repo.gate_command("HEAD");
    if let Some(path) = path {
        command.env("PATH", path);
    }
    let done = command.output().unwrap();
    (done.status.code().unwrap(), String::from_utf8(done.stdout).unwrap())
}

#[test]
fn a_secret_on_an_added_line_is_an_issue_that_does_not_quote_it() {
    let repo = Repo::with(&[("notes.txt", b"a note\n")]);
    repo.put("notes.txt", format!("a note\naws = \"{KEY}\"\n").as_bytes());
    let (exit_code, out) = gate(&repo, None);
    assert_eq!(exit_code, 1, "{out}");
    assert!(out.contains("- 1 findings on lines the change added; each is listed below.\n"), "{out}");
    assert!(out.contains("1. `notes.txt:2` error gitleaks aws-access-token: "), "{out}");
    assert!(!out.contains(KEY), "{out}");
}

#[test]
fn a_secret_on_an_older_line_is_only_counted() {
    let repo = Repo::with(&[("notes.txt", format!("aws = \"{KEY}\"\n").as_bytes())]);
    repo.put("notes.txt", format!("aws = \"{KEY}\"\nanother note\n").as_bytes());
    let (exit_code, out) = gate(&repo, None);
    assert_eq!(exit_code, 0, "{out}");
    assert!(!out.contains("gitleaks aws-access-token"), "{out}");
    assert!(!out.contains(KEY), "{out}");
}

#[test]
fn an_added_gitleaks_allow_is_listed_as_a_suppression_in_any_file() {
    let repo = Repo::with(&[("notes.txt", b"a note\n")]);
    repo.put("notes.txt", format!("a note\naws = \"{KEY}\" gitleaks:allow\n").as_bytes());
    let (exit_code, out) = gate(&repo, None);
    assert_eq!(exit_code, 0, "{out}");
    assert!(out.ends_with(&format!("## Suppressions added\n\n- `notes.txt:2` `aws = \"{KEY}\" gitleaks:allow`\n")), "{out}");
}

#[test]
fn an_edited_gitleaks_toml_is_named_as_its_configuration() {
    let repo = Repo::with(&[("notes.txt", b"a note\n")]);
    repo.put(".gitleaks.toml", b"[extend]\nuseDefault = true\n");
    repo.git(&["add", ".gitleaks.toml"]);
    let (exit_code, out) = gate(&repo, None);
    assert_eq!(exit_code, 0, "{out}");
    assert!(out.contains("`.gitleaks.toml`, which gitleaks takes its rules or the findings it leaves out from"), "{out}");
}

#[test]
fn gitleaks_missing_from_path_is_a_failed_condition() {
    let repo = Repo::with(&[("notes.txt", b"a note\n")]);
    repo.put("notes.txt", b"a note\nanother\n");
    // A PATH that finds git, which the gate needs, and no gitleaks.
    let git = String::from_utf8(std::process::Command::new("which").arg("git").output().unwrap().stdout).unwrap();
    let bin = repo.stub("git", &format!("exec {} \"$@\"", git.trim()));
    let (exit_code, out) = gate(&repo, Some(&bin));
    assert_eq!(exit_code, 1, "{out}");
    assert!(out.contains("- `gitleaks` is not installed: it is not on PATH.\n"), "{out}");
}
