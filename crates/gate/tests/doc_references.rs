//! The doc-references check over real git repositories, through the `gate` binary and its quality.json.

use common::Repo;

mod common;

/// A finding of the check: its path, line and message.
type Found = (String, u32, String);

/// The check's findings on the change from HEAD to the working tree of `repo`, in the order quality.json lists them.
fn findings(repo: &Repo) -> Vec<Found> {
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

/// A repository whose docs/guide.md refers to src/calc.sh, src/, docs/other.md and Makefile in the ways Markdown can,
/// and to what does not resolve or is no path of the tree; CHANGELOG.md, which the check leaves alone by default,
/// cites src/calc.sh too.
fn docs_repo() -> Repo {
    // The URL, were it read as a path from docs/, would name src/calc.sh.
    let guide = "# Guide\n\
                 \n\
                 See [the script](../src/calc.sh#usage) and `src/calc.sh`, in `src/`.\n\
                 \n\
                 An [image](/src/calc.sh \"title\"), the [other](other.md) and [a site](https:/../../src/calc.sh).\n\
                 \n\
                 Never there: `src/gone.sh`, [none](none.md), `src/calc.sh:3`.\n\
                 \n\
                 ```sh\n\
                 src/calc.sh\n\
                 ```\n\
                 \n\
                 A [wrapped\n\
                 link](../src/calc.sh).\n\
                 \n\
                 Built by `Makefile`.\n";
    Repo::with(&[
        ("gate.toml", &b"[linters]\npymarkdown = []\nshellcheck = []\n"[..]),
        ("CHANGELOG.md", b"- `src/calc.sh` added.\n"),
        ("Makefile", b"all:\n"),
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
    // The link and the code span on line 3, the image on line 5, the wrapped link at its destination's line; `src/`
    // still holds a file, and the URL, the fenced block, `path:line` and CHANGELOG.md are left out.
    let guide = |line| ("docs/guide.md", line);
    assert_eq!(lines, [guide(3), guide(3), guide(5), guide(14)], "{found:?}");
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
    assert_eq!(on.len(), 6, "{found:?}");
    assert!(on[2].1.starts_with("`src/` named `src`, which the change moved to `lib`"), "{found:?}");
    assert_eq!(on[4], (5, "`other.md` named `docs/other.md`, which the change deleted: the reference leads nowhere."));

    // The script moved and renamed, out of a directory left empty: the directory is gone, not moved.
    let repo = docs_repo();
    std::fs::create_dir(repo.repo.join("lib")).unwrap();
    repo.git(&["mv", "src/calc.sh", "lib/xcalc.sh"]);
    let found = findings(&repo);
    let src = found.iter().find(|(_, _, m)| m.starts_with("`src/`")).map(|(_, _, m)| m.as_str());
    assert_eq!(src, Some("`src/` named `src`, which the change deleted: the reference leads nowhere."), "{found:?}");

    // The guide moved one level down: its relative links lead nowhere, its paths from the top still resolve.
    let repo = docs_repo();
    std::fs::create_dir(repo.repo.join("docs/old")).unwrap();
    repo.git(&["mv", "docs/guide.md", "docs/old/guide.md"]);
    let found = findings(&repo);
    let lines: Vec<(&str, u32)> = found.iter().map(|(path, line, _)| (path.as_str(), *line)).collect();
    let guide = |line| ("docs/old/guide.md", line);
    assert_eq!(lines, [guide(3), guide(5), guide(14)], "{found:?}");
    let moved = "which is still there, but the change moved this file from `docs/guide.md`";
    assert_eq!(found[1].2, format!("`other.md` named `docs/other.md`, {moved}: the reference leads nowhere."));
}

#[test]
fn files_removed_from_the_working_tree_but_not_from_the_index_are_gone() {
    let repo = docs_repo();
    for path in ["src/calc.sh", "docs/other.md", "Makefile"] {
        std::fs::remove_file(repo.repo.join(path)).unwrap();
    }
    let found = findings(&repo);
    let lines: Vec<u32> = found.iter().map(|(_, line, _)| *line).collect();
    // The script on lines 3 (link, path and its emptied directory), 5 and 14; docs/other.md on 5; the Makefile on 16.
    assert_eq!(lines, [3, 3, 3, 5, 5, 14, 16], "{found:?}");
    let makefile = "`Makefile` named `Makefile`, which the change deleted: the reference leads nowhere.";
    assert_eq!(found[6].2, makefile);
}

#[test]
fn a_change_that_breaks_no_reference_has_no_finding() {
    let repo = docs_repo();
    // A reference the change adds to what never was, and an edit beside the others.
    let guide = std::fs::read_to_string(repo.repo.join("docs/guide.md")).unwrap();
    repo.put("docs/guide.md", format!("{guide}\nAlso `src/later.sh` and [this](#guide).\n").as_bytes());
    assert_eq!(findings(&repo), []);
}

#[test]
fn a_file_renamed_in_the_working_tree_alone_is_gone_from_its_old_path() {
    let repo = docs_repo();
    std::fs::rename(repo.repo.join("src/calc.sh"), repo.repo.join("src/sum.sh")).unwrap();
    let found = findings(&repo);
    let lines: Vec<u32> = found.iter().map(|(_, line, _)| *line).collect();
    assert_eq!(lines, [3, 3, 5, 14], "{found:?}");
    let link = "`../src/calc.sh#usage` named `src/calc.sh`, which the change moved to `src/sum.sh`";
    assert_eq!(found[0].2, format!("{link}: the reference leads nowhere."));
}
