//! The doc-references check over real git repositories, through the `gate` binary and its quality.json.

use common::Repo;

mod common;

/// A finding of the check: its path, line and message.
type Found = (String, u32, String);

/// The check's findings on the change from HEAD to the working tree of `repo`, every file in it tracked, in the order
/// quality.json lists them.
fn findings(repo: &Repo) -> Vec<Found> {
    repo.git(&["add", "-A"]);
    let json = repo.outside.join("quality.json");
    let mut command = repo.gate_command("HEAD");
    command.arg("--json").arg(&json).args(["--mutation-budget", "1", "--base-run-budget", "1"]);
    let done = command.output().unwrap();
    assert!(matches!(done.status.code(), Some(0 | 1)), "{}", String::from_utf8_lossy(&done.stderr));
    let quality: serde_json::Value = serde_json::from_slice(&std::fs::read(&json).unwrap()).unwrap();
    let mut out = vec![];
    for f in quality["findings"].as_array().unwrap().iter().filter(|f| f["rule"] == "doc-references") {
        assert_eq!(f["severity"], "error");
        let line = u32::try_from(f["line"].as_u64().unwrap()).unwrap();
        out.push((f["path"].as_str().unwrap().into(), line, f["message"].as_str().unwrap().into()));
    }
    out
}

/// A repository whose docs/guide.md refers to src/calc.sh, src/ and docs/other.md in the ways Markdown can, and to
/// what does not resolve or is no path of the tree.
fn docs_repo() -> Repo {
    let guide = "# Guide\n\
                 \n\
                 See [the script](../src/calc.sh#usage) and `src/calc.sh`, in `src/`.\n\
                 \n\
                 An [image](/src/calc.sh \"title\"), the [other](other.md) and [a site](https://example.com/x.md).\n\
                 \n\
                 Never there: `src/gone.sh`, [none](none.md), `src/calc.sh:3`.\n\
                 \n\
                 ```sh\n\
                 src/calc.sh\n\
                 ```\n";
    Repo::with(&[
        ("gate.toml", &b"[linters]\npymarkdown = []\nshellcheck = []\n"[..]),
        ("docs/guide.md", guide.as_bytes()),
        ("docs/other.md", b"# Other\n"),
        ("src/calc.sh", b"echo 1\n"),
    ])
}

#[test]
fn a_reference_to_a_file_the_change_renamed_is_found_at_its_line_naming_where_it_went() {
    let repo = docs_repo();
    repo.git(&["mv", "src/calc.sh", "src/sum.sh"]);
    let found = findings(&repo);
    let lines: Vec<(&str, u32)> = found.iter().map(|(path, line, _)| (path.as_str(), *line)).collect();
    // The link and the code span on line 3, the image on line 5; `src/` still holds a file, and the fenced block and
    // `path:line` are left out.
    assert_eq!(lines, [("docs/guide.md", 3), ("docs/guide.md", 3), ("docs/guide.md", 5)], "{found:?}");
    let messages: Vec<&str> = found.iter().map(|(_, _, m)| m.as_str()).collect();
    let link = "`../src/calc.sh#usage` named `src/calc.sh`, which the change moved to `src/sum.sh`";
    assert_eq!(messages[0], format!("{link}: the reference leads nowhere."));
    assert!(messages[1].starts_with("`src/calc.sh` named `src/calc.sh`, which the change moved to"), "{messages:?}");
}

#[test]
fn a_directory_deleted_or_moved_whole_and_a_markdown_file_moved_away_from_its_links_are_found() {
    let repo = docs_repo();
    repo.git(&["mv", "src", "lib"]);
    repo.git(&["rm", "-q", "docs/other.md"]);
    let found = findings(&repo);
    let on: Vec<(u32, &str)> = found.iter().map(|(_, line, m)| (*line, m.as_str())).collect();
    assert_eq!(on.len(), 5, "{found:?}");
    assert!(on[2].1.starts_with("`src/` named `src`, which the change moved to `lib`"), "{found:?}");
    assert_eq!(on[4], (5, "`other.md` named `docs/other.md`, which the change deleted: the reference leads nowhere."));

    // The guide moved one level down: its relative links lead nowhere, its paths from the top still resolve.
    let repo = docs_repo();
    std::fs::create_dir(repo.repo.join("docs/old")).unwrap();
    repo.git(&["mv", "docs/guide.md", "docs/old/guide.md"]);
    let found = findings(&repo);
    let lines: Vec<(&str, u32)> = found.iter().map(|(path, line, _)| (path.as_str(), *line)).collect();
    assert_eq!(lines, [("docs/old/guide.md", 3), ("docs/old/guide.md", 5)], "{found:?}");
}

#[test]
fn a_change_that_breaks_no_reference_has_no_finding() {
    let repo = docs_repo();
    // A reference the change adds to what never was, and an edit beside the others.
    let guide = std::fs::read_to_string(repo.repo.join("docs/guide.md")).unwrap();
    repo.put("docs/guide.md", format!("{guide}\nAlso `src/later.sh` and [this](#guide).\n").as_bytes());
    assert_eq!(findings(&repo), []);
}
