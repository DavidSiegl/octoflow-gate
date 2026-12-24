//! The `gate` binary's listing of the shellcheck `disable`s a change adds to a workflow's `run:` scripts, in the
//! quality file and quality.json. No linter runs: gate.toml turns off those that would read a workflow.

mod common;

use common::Repo;
use serde_json::{json, Value};

const WORKFLOW: &str = ".github/workflows/ci.yml";

/// The suppressions the gate lists for a change of [`WORKFLOW`] from `base` to `now`, as quality.json holds them, once
/// the quality file is seen to hold the same.
fn listed(base: &str, now: &str) -> Value {
    let settings = b"[linters]\nactionlint = []\ngitleaks = []\n";
    let repo = Repo::with(&[("gate.toml", settings), (WORKFLOW, base.as_bytes())]);
    repo.put(WORKFLOW, now.as_bytes());
    let out = repo.outside.join("quality.md");
    let done = repo.gate("HEAD", &["--out".as_ref(), out.as_os_str()]);
    assert_eq!(done.status.code(), Some(0), "{}", String::from_utf8_lossy(&done.stderr));
    let json: Value = serde_json::from_slice(&std::fs::read(repo.outside.join("quality.json")).unwrap()).unwrap();
    let suppressions = json["suppressions"].clone();
    let quality = std::fs::read_to_string(&out).unwrap();
    let items: Vec<&str> = quality.lines().filter(|line| line.starts_with(&format!("- `{WORKFLOW}:"))).collect();
    let expected: Vec<String> = (suppressions.as_array().unwrap().iter())
        .map(|s| format!("- `{WORKFLOW}:{}` `{}`", s["line"], s["text"].as_str().unwrap()))
        .collect();
    assert_eq!(items, expected, "{quality}");
    suppressions
}

/// A workflow of one job whose steps are `steps`, the first on line 6.
fn workflow(steps: &str) -> String {
    format!("on: push\njobs:\n  j:\n    runs-on: ubuntu-latest\n    steps:\n{steps}")
}

#[test]
fn a_disable_yaml_escapes_or_folds_is_listed_at_the_line_of_its_run() {
    let base = workflow("      - run: ls\n");
    let at_line = |n: u32| json!([{"path": WORKFLOW, "line": n, "text": "# shellcheck disable=SC2086"}]);
    let escaped = "      - run: \"x=$1\\n# shellcheck dis\\x61ble=SC2086\\necho $x\\n\"\n";
    assert_eq!(listed(&base, &format!("{base}{escaped}")), at_line(7));
    let folded = "      - name: x\n        run: >\n          x=$1\n\n          # shellcheck\n          \
                  disable=SC2086\n\n          echo $x\n";
    assert_eq!(listed(&base, &format!("{base}{folded}")), at_line(8));
}

#[test]
fn a_plain_script_s_disable_is_listed_once_and_one_the_base_had_is_not() {
    let base = workflow("      - run: |\n          # shellcheck disable=SC2086\n          echo $1\n");
    let now = format!("{base}          # shellcheck disable=SC2046\n          echo $(ls)\n");
    assert_eq!(listed(&base, &now), json!([{"path": WORKFLOW, "line": 6, "text": "# shellcheck disable=SC2046"}]));
}

#[test]
fn a_disable_only_a_removed_line_brings_about_is_listed() {
    // The change adds no line to the file.
    let base = workflow("      - run: >\n          # shellcheck\n\n          disable=SC2086\n");
    let now = base.replace("shellcheck\n\n", "shellcheck\n");
    assert_eq!(listed(&base, &now), json!([{"path": WORKFLOW, "line": 6, "text": "# shellcheck disable=SC2086"}]));
}

#[test]
fn a_disable_of_the_base_is_not_listed_beside_a_marker_the_change_brings_into_effect() {
    // A python `#!` line has the gate read the workflow as Python too, whose marker counts in the first five lines
    // alone.
    let steps = "      - run: |\n          # shellcheck disable=SC2086\n          echo $1\n";
    let base = format!("#!/usr/bin/env python\n#\n#\n#\n#\n# @generated\n{}", workflow(steps));
    let now = base.replacen("#\n#\n", "", 1);
    assert_eq!(listed(&base, &now), json!([{"path": WORKFLOW, "line": 4, "text": "# @generated"}]));
}

#[test]
fn in_a_workflow_that_does_not_parse_a_disable_is_listed_on_its_own_line() {
    let base = workflow("      - run: ls\n");
    let now = format!("{base}      - run: |\n          # shellcheck disable=SC2086\n          echo $1\nenv: [\n");
    assert_eq!(listed(&base, &now), json!([{"path": WORKFLOW, "line": 8, "text": "# shellcheck disable=SC2086"}]));
}

#[test]
fn a_disable_moved_into_a_folded_script_is_listed() {
    let base = workflow("      - run: |\n          # shellcheck disable=SC2086\n          echo $1\n");
    let folded = "      - run: >\n          # shellcheck\n          disable=SC2086\n\n          echo $2\n";
    let now = workflow(&format!("      - run: |\n          echo \"$1\"\n{folded}"));
    assert_eq!(listed(&base, &now), json!([{"path": WORKFLOW, "line": 8, "text": "# shellcheck disable=SC2086"}]));
    // Joined by a line the change removes, so that no added line writes it.
    let apart = folded.replace("shellcheck\n", "shellcheck\n\n");
    let base = workflow(&format!("{apart}      - run: |\n          # shellcheck disable=SC2086\n          echo $1\n"));
    let now = workflow(folded);
    assert_eq!(listed(&base, &now), json!([{"path": WORKFLOW, "line": 6, "text": "# shellcheck disable=SC2086"}]));
}

#[test]
fn what_a_folded_script_joins_to_a_disable_is_not_quoted() {
    let base = workflow("      - run: ls\n");
    for comment in ["", " # gitleaks:allow"] {
        let now =
            format!("{base}      - run: >\n          curl s3cret{comment}\n          # shellcheck disable=SC2086\n");
        let shown = listed(&base, &now);
        assert_eq!(shown[0], json!({"path": WORKFLOW, "line": 7, "text": "# shellcheck disable=SC2086"}));
        assert!(!shown.to_string().contains("s3cret"), "{shown}");
    }
}
