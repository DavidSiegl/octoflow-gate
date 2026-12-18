//! What a change's edit to the top-level pyproject.toml loosens, as the `gate` binary lists it under the file's
//! build configuration item of quality.json and the quality file, over real git repositories.

use common::{Repo, NO_PYTHON_LINTERS};

mod common;

/// The build configuration item about pyproject.toml in the gate's report on the change from HEAD to the working tree
/// of `repo`, every file in it tracked, and the quality file.
fn pyproject_item(repo: &Repo) -> (serde_json::Value, String) {
    repo.git(&["add", "-A"]);
    let (json, md) = (repo.outside.join("quality.json"), repo.outside.join("quality.md"));
    let mut command = repo.gate_command("HEAD");
    command.arg("--out").arg(&md).env("PATH", repo.stub_linters());
    let done = command.output().unwrap();
    assert!(matches!(done.status.code(), Some(0 | 1)), "{}", String::from_utf8_lossy(&done.stderr));
    let report: serde_json::Value = serde_json::from_slice(&std::fs::read(&json).unwrap()).unwrap();
    let items = report["build_config"].as_array().unwrap();
    let item = items.iter().find(|item| item["files"] == serde_json::json!(["pyproject.toml"]));
    (item.unwrap_or_else(|| panic!("no pyproject.toml item: {report}")).clone(), std::fs::read_to_string(&md).unwrap())
}

const RULES: &str = "[project]\nname = \"app\"\nversion = \"0.1.0\"\n\
                     [tool.ruff.lint]\nselect = [\"E\", \"F\"]\n[tool.mypy]\nstrict = true\n";

#[test]
fn an_edit_that_loosens_ruff_and_mypy_lists_each_loosening_under_the_item() {
    let repo = Repo::with(&[NO_PYTHON_LINTERS, ("pyproject.toml", RULES.as_bytes())]);
    let loosened = "[project]\nname = \"app\"\nversion = \"0.1.0\"\n\
                    [tool.ruff.lint]\nselect = [\"E\"]\nignore = [\"E501\"]\n[tool.mypy]\nstrict = true\n\
                    [[tool.mypy.overrides]]\nmodule = \"legacy.*\"\nignore_errors = true\n";
    repo.put("pyproject.toml", loosened.as_bytes());

    let (item, md) = pyproject_item(&repo);
    let want = [
        "`tool.ruff.lint.select` drops `F`",
        "`tool.ruff.lint.ignore` adds `E501`",
        "`tool.mypy.overrides` for `legacy.*` sets `ignore_errors` to true",
    ];
    assert_eq!(item["loosened"], serde_json::json!(want), "{item}");
    for sentence in want {
        assert!(md.contains(sentence), "{md}");
    }
}

#[test]
fn an_edit_that_only_tightens_lists_nothing_and_one_that_does_not_parse_says_so() {
    let repo = Repo::with(&[NO_PYTHON_LINTERS, ("pyproject.toml", RULES.as_bytes())]);
    repo.put("pyproject.toml", format!("{RULES}warn_unreachable = true\n").as_bytes());
    let (item, _) = pyproject_item(&repo);
    assert!(item.get("loosened").is_none(), "{item}");

    repo.put("pyproject.toml", format!("{RULES}[tool.ruff\n").as_bytes());
    let (item, _) = pyproject_item(&repo);
    assert!(item.get("loosened").is_none(), "{item}");
    let said = "What the edit loosens could not be compared: `pyproject.toml` does not parse in the working tree.";
    assert!(item["text"].as_str().unwrap().ends_with(said), "{item}");
}
