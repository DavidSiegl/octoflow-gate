//! The `gate` binary with the real gitleaks, over a repository of text files, with gitleaks' default rules unless a
//! test gives the repository its own.

use std::path::Path;

use common::Repo;

mod common;

/// An AWS access key ID of the form gitleaks' `aws-access-token` rule matches, made up for these tests.
const KEY: &str = "AKIAJ5XQ2RTVLK7MBW3N"; // gitleaks:allow

/// The exit status and standard output of `gate --base HEAD` in `repo`, with `path` as its PATH when given.
fn gate(repo: &Repo, path: Option<&Path>) -> (i32, String) {
    let mut command = repo.gate_command("HEAD");
    if let Some(path) = path {
        command.env("PATH", path);
    }
    let done = command.output().unwrap();
    (done.status.code().unwrap(), String::from_utf8(done.stdout).unwrap())
}

/// `notes.txt`'s contents with [`KEY`] on its second line, the first being "a note".
fn notes_with_key() -> Vec<u8> {
    format!("a note\naws = \"{KEY}\"\n").into_bytes()
}

#[test]
fn a_secret_on_an_added_line_is_an_issue_that_does_not_quote_it() {
    let repo = Repo::with(&[("notes.txt", b"a note\n")]);
    repo.put("notes.txt", &notes_with_key());
    let (exit_code, out) = gate(&repo, None);
    assert_eq!(exit_code, 1, "{out}");
    assert!(out.contains("- 1 findings on lines the change added; each is listed below.\n"), "{out}");
    assert!(out.contains("1. `notes.txt:2` error gitleaks aws-access-token: "), "{out}");
    assert!(out.contains(" (fingerprint `notes.txt:aws-access-token:2`)"), "{out}");
    assert!(!out.contains(KEY), "{out}");
}

#[test]
fn a_secret_on_an_older_line_is_only_counted() {
    let repo = Repo::with(&[("notes.txt", format!("aws = \"{KEY}\"\n").as_bytes())]);
    repo.put("notes.txt", format!("aws = \"{KEY}\"\nanother note\n").as_bytes());
    let (exit_code, out) = gate(&repo, None);
    assert_eq!(exit_code, 0, "{out}");
    assert!(out.contains("\n1 other open issues in the project are not on lines this change added"), "{out}");
    assert!(!out.contains(KEY), "{out}");
}

#[test]
fn an_added_gitleaks_allow_is_listed_as_a_suppression_in_any_file_without_quoting_its_line() {
    let repo = Repo::with(&[("notes.txt", b"a note\n")]);
    repo.put("notes.txt", format!("a note\naws = \"{KEY}\" gitleaks:allow\n").as_bytes());
    let (exit_code, out) = gate(&repo, None);
    assert_eq!(exit_code, 0, "{out}");
    assert!(out.ends_with("## Suppressions added\n\n- `notes.txt:2` `gitleaks:allow`\n"), "{out}");
    assert!(!out.contains(KEY), "{out}");
}

#[test]
fn the_project_s_gitleaks_toml_gives_the_rules() {
    let allowlist = "[extend]\nuseDefault = true\n\n[allowlist]\npaths = ['''notes\\.txt''']\n";
    let repo =
        Repo::with(&[("notes.txt", b"a note\n"), ("other.txt", b"a note\n"), (".gitleaks.toml", allowlist.as_bytes())]);
    repo.put("notes.txt", &notes_with_key());
    repo.put("other.txt", &notes_with_key());
    let (exit_code, out) = gate(&repo, None);
    assert_eq!(exit_code, 1, "{out}");
    assert!(out.contains("1. `other.txt:2` error gitleaks aws-access-token: "), "{out}");
    assert!(!out.contains("`notes.txt:2` error gitleaks"), "{out}");
}

#[test]
fn a_fingerprint_the_gitleaksignore_lists_is_left_out() {
    let repo = Repo::with(&[
        ("notes.txt", b"a note\n"),
        ("other.txt", b"a note\n"),
        (".gitleaksignore", b"notes.txt:aws-access-token:2\n"),
    ]);
    repo.put("notes.txt", &notes_with_key());
    repo.put("other.txt", &notes_with_key());
    let (exit_code, out) = gate(&repo, None);
    assert_eq!(exit_code, 1, "{out}");
    assert!(out.contains("1. `other.txt:2` error gitleaks aws-access-token: "), "{out}");
    assert!(!out.contains("`notes.txt:2` error gitleaks"), "{out}");
}

#[test]
fn the_gitleaksignore_applies_when_gate_toml_narrows_gitleaks_to_other_files() {
    let repo = Repo::with(&[
        ("gate.toml", b"[linters]\ngitleaks = [\"src/**\"]\n"),
        ("src/notes.txt", b"a note\n"),
        (".gitleaksignore", b"src/notes.txt:aws-access-token:2\n"),
    ]);
    repo.put("src/notes.txt", &notes_with_key());
    let (exit_code, out) = gate(&repo, None);
    assert_eq!(exit_code, 0, "{out}");
    assert!(!out.contains("gitleaks aws-access-token"), "{out}");
}

#[test]
fn a_tracked_file_the_working_tree_no_longer_holds_is_not_scanned() {
    let repo = Repo::with(&[("notes.txt", b"a note\n"), ("gone.txt", b"gone\n")]);
    std::fs::remove_file(repo.repo.join("gone.txt")).unwrap();
    repo.put("notes.txt", &notes_with_key());
    let (exit_code, out) = gate(&repo, None);
    assert_eq!(exit_code, 1, "{out}");
    assert!(out.contains("1. `notes.txt:2` error gitleaks aws-access-token: "), "{out}");
    assert!(!out.contains("did not run"), "{out}");
}

#[test]
fn gitleaks_given_only_files_the_working_tree_no_longer_holds_scans_nothing() {
    let repo = Repo::with(&[("gate.toml", b"[linters]\ngitleaks = [\"gone.txt\"]\n"), ("gone.txt", b"gone\n")]);
    std::fs::remove_file(repo.repo.join("gone.txt")).unwrap();
    let (exit_code, out) = gate(&repo, None);
    assert_eq!(exit_code, 0, "{out}");
    assert!(!out.contains("`gitleaks`"), "{out}");
}

#[test]
fn an_edited_gitleaks_toml_is_named_as_its_configuration() {
    let repo = Repo::with(&[("notes.txt", b"a note\n")]);
    repo.put(".gitleaks.toml", b"[extend]\nuseDefault = true\n");
    repo.git(&["add", ".gitleaks.toml"]);
    let (exit_code, out) = gate(&repo, None);
    assert_eq!(exit_code, 0, "{out}");
    assert!(
        out.contains("`.gitleaks.toml`, which gitleaks takes its rules or the findings it leaves out from"),
        "{out}"
    );
}

#[test]
fn an_edited_gitleaksignore_is_named_as_its_configuration() {
    let repo = Repo::with(&[("notes.txt", b"a note\n")]);
    repo.put(".gitleaksignore", b"notes.txt:aws-access-token:1\n");
    repo.git(&["add", ".gitleaksignore"]);
    let (exit_code, out) = gate(&repo, None);
    assert_eq!(exit_code, 0, "{out}");
    let noted = "`.gitleaksignore`, which gitleaks takes its rules or the findings it leaves out from";
    assert!(out.contains(noted), "{out}");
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

#[test]
fn a_configuration_that_cannot_be_stat_ed_is_a_failed_condition_and_the_default_rules_do_not_decide() {
    for config in [".gitleaks.toml", ".gitleaksignore"] {
        let repo = Repo::with(&[("notes.txt", b"a note\n")]);
        std::os::unix::fs::symlink(config, repo.repo.join(config)).unwrap();
        repo.commit(&[], "a loop");
        repo.put("notes.txt", &notes_with_key());
        let (exit_code, out) = gate(&repo, None);
        assert_eq!(exit_code, 1, "{out}");
        let condition = format!(
            "- `gitleaks` did not run: could not stat its configuration `{config}`: Too many levels of symbolic links \
             (os error 40).\n"
        );
        assert!(out.contains(&condition), "{out}");
        assert!(!out.contains("gitleaks aws-access-token"), "{out}");
    }
}
