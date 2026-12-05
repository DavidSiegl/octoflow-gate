//! The packages a change alters in its lock files, as the `gate` binary lists them under the build configuration of
//! quality.json and the quality file, over real git repositories.

use common::{Repo, NO_PYTHON_LINTERS};

mod common;

/// The build configuration items of the gate's report on the change from HEAD to the working tree of `repo`, every
/// file in it tracked, that have packages or are about a lock file, as (files, text, packages) in report order, and
/// the quality file.
fn lock_items(repo: &Repo) -> (Vec<(Vec<String>, String, serde_json::Value)>, String) {
    repo.git(&["add", "-A"]);
    let (json, md) = (
        repo.outside.join("quality.json"),
        repo.outside.join("quality.md"),
    );
    let mut command = repo.gate_command("HEAD");
    command
        .arg("--out")
        .arg(&md)
        .env("PATH", repo.stub_linters());
    let done = command.output().unwrap();
    assert!(
        matches!(done.status.code(), Some(0 | 1)),
        "{}",
        String::from_utf8_lossy(&done.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&std::fs::read(&json).unwrap()).unwrap();
    let items = report["build_config"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|item| {
            let text = item["text"].as_str().unwrap();
            text.starts_with("The change to ")
                || text.contains("whose packages could not be listed")
        });
    let items = items.map(|item| {
        let files = item["files"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| f.as_str().unwrap().to_string())
            .collect();
        (
            files,
            item["text"].as_str().unwrap().to_string(),
            item["packages"].clone(),
        )
    });
    (items.collect(), std::fs::read_to_string(&md).unwrap())
}

const CRATES_IO: &str = "registry+https://github.com/rust-lang/crates.io-index";

fn cargo_lock(packages: &[(&str, &str, bool)]) -> String {
    let mut out = String::from("version = 4\n");
    for (name, version, fetched) in packages {
        out += &format!("\n[[package]]\nname = \"{name}\"\nversion = \"{version}\"\n");
        if *fetched {
            out += &format!("source = \"{CRATES_IO}\"\n");
        }
    }
    out
}

fn uv_lock(packages: &[(&str, &str)]) -> String {
    let mut out = String::from("version = 1\nrequires-python = \">=3.12\"\n");
    out += "\n[[package]]\nname = \"app\"\nversion = \"0.1.0\"\nsource = { editable = \".\" }\n";
    for (name, version) in packages {
        out += &format!("\n[[package]]\nname = \"{name}\"\nversion = \"{version}\"\n");
        out += "source = { registry = \"https://pypi.org/simple\" }\n";
    }
    out
}

fn go_mod(requires: &[(&str, &str)]) -> String {
    let lines: String = requires
        .iter()
        .map(|(m, v)| format!("\t{m} {v}\n"))
        .collect();
    format!("module example.com/svc\n\ngo 1.22\n\nrequire (\n{lines})\n")
}

#[test]
fn each_lock_file_lists_the_packages_the_change_adds_moves_and_removes() {
    let repo = Repo::with(&[
        NO_PYTHON_LINTERS,
        (
            "Cargo.lock",
            cargo_lock(&[
                ("app", "0.1.0", false),
                ("old", "0.3.0", true),
                ("serde", "1.0.1", true),
            ])
            .as_bytes(),
        ),
        ("uv.lock", uv_lock(&[("requests", "2.31.0")]).as_bytes()),
        (
            "svc/go.mod",
            go_mod(&[("example.com/a", "v1.0.0")]).as_bytes(),
        ),
    ]);
    repo.put(
        "Cargo.lock",
        cargo_lock(&[
            ("app", "0.2.0", false),
            ("new", "2.0.0", true),
            ("serde", "1.0.2", true),
        ])
        .as_bytes(),
    );
    repo.put(
        "uv.lock",
        uv_lock(&[("requests", "2.32.0"), ("urllib3", "2.2.0")]).as_bytes(),
    );
    repo.put(
        "svc/go.mod",
        go_mod(&[("example.com/a", "v1.1.0")]).as_bytes(),
    );

    let (items, md) = lock_items(&repo);
    let texts: Vec<&str> = items.iter().map(|(_, text, _)| text.as_str()).collect();
    assert_eq!(texts, [
        "The change to `Cargo.lock` adds `new` 2.0.0, removes `old` 0.3.0 and moves `serde` from 1.0.1 to 1.0.2.",
        "The change to `svc/go.mod` moves `example.com/a` from v1.0.0 to v1.1.0.",
        "The change to `uv.lock` moves `requests` from 2.31.0 to 2.32.0 and adds `urllib3` 2.2.0.",
    ]);
    assert_eq!(items[0].0, ["Cargo.lock"]);
    assert_eq!(
        items[0].2,
        serde_json::json!([
            {"name": "new", "base": [], "head": ["2.0.0"]},
            {"name": "old", "base": ["0.3.0"], "head": []},
            {"name": "serde", "base": ["1.0.1"], "head": ["1.0.2"]},
        ])
    );
    for text in texts {
        assert!(md.contains(&format!("- {text}\n")), "{md}");
    }
}

#[test]
fn a_lock_file_added_or_deleted_lists_every_package_and_one_whose_packages_stay_lists_none() {
    let repo = Repo::with(&[
        NO_PYTHON_LINTERS,
        (
            "Cargo.lock",
            cargo_lock(&[("app", "0.1.0", false), ("serde", "1.0.1", true)]).as_bytes(),
        ),
        ("a/uv.lock", uv_lock(&[("requests", "2.31.0")]).as_bytes()),
    ]);
    // The tree's own crate alone moves.
    repo.put(
        "Cargo.lock",
        cargo_lock(&[("app", "0.2.0", false), ("serde", "1.0.1", true)]).as_bytes(),
    );
    // The added lock file is of another kind, so that git does not take the pair for a move.
    repo.git(&["rm", "--quiet", "a/uv.lock"]);
    repo.put(
        "b/go.mod",
        go_mod(&[("example.com/x", "v1.0.0")]).as_bytes(),
    );

    let (items, _) = lock_items(&repo);
    let texts: Vec<&str> = items.iter().map(|(_, text, _)| text.as_str()).collect();
    assert_eq!(
        texts,
        [
            "The change to `a/uv.lock` removes `requests` 2.31.0.",
            "The change to `b/go.mod` adds `example.com/x` v1.0.0."
        ]
    );
}

#[test]
fn a_lock_file_that_does_not_parse_says_so_and_lists_no_package() {
    let repo = Repo::with(&[
        NO_PYTHON_LINTERS,
        (
            "Cargo.lock",
            cargo_lock(&[("serde", "1.0.1", true)]).as_bytes(),
        ),
    ]);
    repo.put("Cargo.lock", b"<<<<<<< HEAD\n");

    let (items, _) = lock_items(&repo);
    assert_eq!(items.len(), 1);
    let (files, text, packages) = &items[0];
    assert_eq!(files, &["Cargo.lock"]);
    let unparsed =
        "The change edits `Cargo.lock`, whose packages could not be listed: it does not parse: ";
    assert!(text.starts_with(unparsed), "{text}");
    assert!(packages.is_null());
}

#[test]
fn a_lock_file_whose_base_does_not_parse_says_it_is_the_base_s() {
    let repo = Repo::with(&[NO_PYTHON_LINTERS, ("Cargo.lock", b"<<<<<<< HEAD\n")]);
    repo.put(
        "Cargo.lock",
        cargo_lock(&[("serde", "1.0.1", true)]).as_bytes(),
    );

    let (items, _) = lock_items(&repo);
    assert_eq!(items.len(), 1);
    let text = &items[0].1;
    let unparsed =
        "`Cargo.lock`, whose packages could not be listed: it does not parse at the base: ";
    assert!(
        text.starts_with(&format!("The change edits {unparsed}")),
        "{text}"
    );
}

#[test]
fn a_lock_file_made_a_symlink_is_not_read_as_one_with_no_packages() {
    let lock = cargo_lock(&[("serde", "1.0.1", true)]);
    let repo = Repo::with(&[
        NO_PYTHON_LINTERS,
        ("Cargo.lock", lock.as_bytes()),
        ("svc/Cargo.lock", lock.as_bytes()),
    ]);
    std::fs::remove_file(repo.repo.join("svc/Cargo.lock")).unwrap();
    std::os::unix::fs::symlink("../Cargo.lock", repo.repo.join("svc/Cargo.lock")).unwrap();

    let (items, _) = lock_items(&repo);
    let texts: Vec<&str> = items.iter().map(|(_, text, _)| text.as_str()).collect();
    assert_eq!(
        texts,
        ["The change edits `svc/Cargo.lock`, whose packages could not be listed: it is not a regular file in the \
          working tree."]
    );
}

#[test]
fn a_lock_file_renamed_to_another_kind_is_one_deleted_and_one_added() {
    let lock = cargo_lock(&[("serde", "1.0.1", true)]);
    let repo = Repo::with(&[NO_PYTHON_LINTERS, ("Cargo.lock", lock.as_bytes())]);
    // The same bytes, so that git takes the pair for a move.
    repo.git(&["mv", "Cargo.lock", "uv.lock"]);

    let (items, _) = lock_items(&repo);
    let texts: Vec<&str> = items.iter().map(|(_, text, _)| text.as_str()).collect();
    assert_eq!(
        texts,
        [
            "The change to `Cargo.lock` removes `serde` 1.0.1.",
            "The change to `uv.lock` adds `serde` 1.0.1."
        ]
    );
}

#[test]
fn a_lock_file_a_test_command_rewrites_is_listed_as_the_change_left_it() {
    let gate_toml = [NO_PYTHON_LINTERS.1, b"\n[[test]]\nname = \"relock\"\ncommand = [\"cp\", \"relocked\", \"Cargo.lock\"]\n"];
    let repo = Repo::with(&[
        ("gate.toml", &gate_toml.concat()),
        ("Cargo.lock", cargo_lock(&[("serde", "1.0.1", true)]).as_bytes()),
        ("relocked", cargo_lock(&[("serde", "1.0.9", true)]).as_bytes()),
    ]);
    repo.put("Cargo.lock", cargo_lock(&[("serde", "1.0.2", true)]).as_bytes());

    let (items, _) = lock_items(&repo);
    let texts: Vec<&str> = items.iter().map(|(_, text, _)| text.as_str()).collect();
    assert_eq!(texts, ["The change to `Cargo.lock` moves `serde` from 1.0.1 to 1.0.2."]);
}
