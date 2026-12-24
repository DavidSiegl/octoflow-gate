//! The doc-names check over real git repositories, through the `gate` binary and its quality.json.

use common::Repo;

mod common;

/// A finding of the check: its path, line and message.
type Found = (String, u32, String);

/// gate.toml turning off every linter the fixtures could start.
const NO_LINTERS: &[u8] =
    b"[linters]\nclippy = []\nrustfmt = []\nruff = []\nmypy = []\npymarkdown = []\ngolangci-lint = []\n";

/// The check's findings on the change from HEAD to the working tree of `repo`, in the order quality.json lists them;
/// each must be a warning, which does not fail the gate.
fn findings(repo: &Repo) -> Vec<Found> {
    let json = repo.outside.join("quality.json");
    let mut command = repo.gate_command("HEAD");
    command.arg("--json").arg(&json).args(["--mutation-budget", "1", "--base-run-budget", "1"]);
    let done = command.output().unwrap();
    assert!(matches!(done.status.code(), Some(0 | 1)), "{}", String::from_utf8_lossy(&done.stderr));
    let quality: serde_json::Value = serde_json::from_slice(&std::fs::read(&json).unwrap()).unwrap();
    let mut out = vec![];
    for f in quality["findings"].as_array().unwrap().iter().filter(|f| f["rule"] == "doc-names") {
        assert_eq!((&f["severity"], &f["fails"]), (&"warning".into(), &false.into()));
        let line = u32::try_from(f["line"].as_u64().unwrap()).unwrap();
        out.push((f["path"].as_str().unwrap().into(), line, f["message"].as_str().unwrap().into()));
    }
    out
}

/// `found`'s places, (path, line).
fn places(found: &[Found]) -> Vec<(&str, u32)> {
    found.iter().map(|(path, line, _)| (path.as_str(), *line)).collect()
}

/// Replaces `from` by `to` in the working tree's file at `path`, which must hold it.
fn edit(repo: &Repo, path: &str, from: &str, to: &str) {
    let text = std::fs::read_to_string(repo.repo.join(path)).unwrap();
    assert!(text.contains(from), "{path} lacks {from:?}");
    repo.put(path, text.replacen(from, to, 1).as_bytes());
}

const CALC_RS: &str = "\
//! Sums: see `Calc::add`, and `Calc::twice`.

/// A calculator.
pub struct Calc;

impl Calc {
    /// Adds.
    pub fn add(&self, a: u32, b: u32) -> u32 {
        a + b + 0
    }

    /// Doubles.
    pub fn twice(&self, a: u32) -> u32 {
        a * 2
    }
}

/// Like `Calc::add`, but `add` alone; a comment's Calc::add is not a doc.
pub fn sum(a: u32) -> u32 {
    // `Calc::add` in an ordinary comment.
    Calc.twice(a)
}
";

/// A Rust crate under crates/calc with src/lib.rs `CALC_RS`, and a README.md naming `calc::Calc` and `Calc::add`.
fn rust_repo() -> Repo {
    Repo::with(&[
        ("gate.toml", NO_LINTERS),
        ("README.md", b"# calc\n\n`calc::Calc` sums with `Calc::add`; Calc::add bare.\n"),
        ("CHANGELOG.md", b"- `Calc::add` added.\n"),
        ("crates/calc/Cargo.toml", b"[package]\nname = \"calc\"\nversion = \"0.1.0\"\nedition = \"2021\"\n"),
        ("crates/calc/src/lib.rs", CALC_RS.as_bytes()),
    ])
}

#[test]
fn a_method_the_change_removed_is_found_where_a_doc_comment_or_markdown_names_it_in_backticks() {
    let repo = rust_repo();
    let add = "    /// Adds.\n    pub fn add(&self, a: u32, b: u32) -> u32 {\n        a + b + 0\n    }\n\n";
    edit(&repo, "crates/calc/src/lib.rs", add, "");
    let found = findings(&repo);
    // The module's doc, sum's, README.md's code span; not the ordinary comment, the bare `add`, the words outside
    // backticks or CHANGELOG.md, which doc-references.exempt leaves alone by default.
    assert_eq!(places(&found), [("README.md", 3), ("crates/calc/src/lib.rs", 1), ("crates/calc/src/lib.rs", 13)]);
    let message = "`Calc::add` names code the change removed. No function, method or type of the working tree is \
                   named `Calc::add` now, so the doc may no longer tell its reader the truth.";
    assert_eq!(found[0].2, message);
}

#[test]
fn a_method_the_change_renamed_is_found_naming_its_new_name() {
    let repo = rust_repo();
    edit(&repo, "crates/calc/src/lib.rs", "pub fn add(", "pub fn plus(");
    let found = findings(&repo);
    assert_eq!(places(&found), [("README.md", 3), ("crates/calc/src/lib.rs", 1), ("crates/calc/src/lib.rs", 18)]);
    let renamed = "`Calc::add` names code the change removed; `Calc::plus`, which it added with the same code, may be \
                   its new name. ";
    assert!(found[0].2.starts_with(renamed), "{found:?}");
}

#[test]
fn a_type_the_change_renamed_is_found_where_markdown_names_it_by_its_module() {
    let repo = rust_repo();
    for from in ["pub struct Calc;", "impl Calc {", "Calc.twice(a)"] {
        edit(&repo, "crates/calc/src/lib.rs", from, &from.replace("Calc", "Sum"));
    }
    let found = findings(&repo);
    // Each (old name, new name) a finding gives, by the message's first and second code spans.
    let pairs: Vec<(&str, &str)> =
        found.iter().filter_map(|(_, _, m)| Some((m.split('`').nth(1)?, m.split('`').nth(3)?))).collect();
    // README.md's `calc::Calc`, then `Calc::add` and `Calc::twice` wherever they are named: their impl is Sum's now.
    assert!(pairs.contains(&("calc::Calc", "calc::Sum")), "{found:?}");
    assert!(pairs.contains(&("Calc::add", "Sum::add")), "{found:?}");
    assert!(pairs.contains(&("Calc::twice", "Sum::twice")), "{found:?}");
}

#[test]
fn a_name_the_working_tree_still_defines_elsewhere_or_a_doc_names_bare_is_no_finding() {
    let repo = rust_repo();
    edit(&repo, "crates/calc/src/lib.rs", "pub fn add(&self, a: u32, b: u32) -> u32 {\n        a + b + 0\n    }\n", "");
    // A second crate that defines a `Calc` with an `add` of its own keeps the name `Calc::add` alive.
    repo.put("crates/other/src/lib.rs", b"pub struct Calc;\n\nimpl Calc {\n    pub fn add(&self) {}\n}\n");
    assert_eq!(findings(&repo), []);
}

#[test]
fn a_name_a_generated_file_still_defines_is_no_finding_and_its_doc_comments_are_not_weighed() {
    let repo = rust_repo();
    // A generated crate that defines its own `Calc::add`, and whose doc comment names `Calc::twice`.
    let generated =
        "// @generated by x\n\n/// See `Calc::twice`.\npub struct Calc;\n\nimpl Calc {\n    pub fn add() {}\n}\n";
    repo.commit(&[("crates/gen/src/lib.rs", generated.as_bytes())], "generate");
    let add = "    /// Adds.\n    pub fn add(&self, a: u32, b: u32) -> u32 {\n        a + b + 0\n    }\n\n";
    edit(&repo, "crates/calc/src/lib.rs", add, "");
    edit(
        &repo,
        "crates/calc/src/lib.rs",
        "    /// Doubles.\n    pub fn twice(&self, a: u32) -> u32 {\n        a * 2\n    }\n",
        "",
    );
    let found = findings(&repo);
    // The module doc's `Calc::twice` alone: the generated crate keeps `Calc::add`, and its own doc is not weighed.
    assert_eq!(places(&found), [("crates/calc/src/lib.rs", 1)], "{found:?}");
    assert!(found[0].2.starts_with("`Calc::twice` names code the change removed. "), "{found:?}");
}

const REPORT_PY: &str = "\
\"\"\"Reports: see `report.markdown`.\"\"\"
# `report.markdown` in an ordinary comment the change keeps

class Report:
    \"\"\"Renders with `Report.render` and `report.markdown()`.

    Indented: `report.markdown` again.
    \"\"\"

    def render(self):
        return 1


def markdown():
    # `report.markdown` in an ordinary comment
    return \"md\"
";

#[test]
fn python_and_markdown_names_of_a_removed_function_are_found_but_an_ordinary_comment_s_are_not() {
    let repo = Repo::with(&[
        ("gate.toml", NO_LINTERS),
        ("docs/use.md", b"# Use\n\nCall `pkg.report.markdown` or `Report.render`; report.markdown bare.\n"),
        ("pkg/__init__.py", b""),
        ("pkg/report.py", REPORT_PY.as_bytes()),
    ]);
    let markdown = "def markdown():\n    # `report.markdown` in an ordinary comment\n    return \"md\"\n";
    edit(&repo, "pkg/report.py", markdown, "");
    let found = findings(&repo);
    assert_eq!(places(&found), [("docs/use.md", 3), ("pkg/report.py", 1), ("pkg/report.py", 5), ("pkg/report.py", 7)]);
    assert!(found[0].2.starts_with("`pkg.report.markdown` names code the change removed. "), "{found:?}");
}

#[test]
fn a_python_function_renamed_with_its_docstring_edited_is_found_naming_its_new_name() {
    let repo = Repo::with(&[
        ("gate.toml", NO_LINTERS),
        ("docs/use.md", b"# Use\n\nCall `pkg.report.render_markdown`.\n"),
        ("pkg/__init__.py", b""),
        ("pkg/report.py", b"def render_markdown():\n    \"\"\"Renders as Markdown.\"\"\"\n    return \"md\"\n"),
    ]);
    let old = "def render_markdown():\n    \"\"\"Renders as Markdown.\"\"\"\n";
    edit(&repo, "pkg/report.py", old, "def markdown():\n    \"\"\"The report as Markdown.\"\"\"\n");
    let found = findings(&repo);
    assert_eq!(places(&found), [("docs/use.md", 3)]);
    let named = "`pkg.report.render_markdown` names code the change removed; `pkg.report.markdown`, which it added \
                 with the same code, may be its new name. ";
    assert!(found[0].2.starts_with(named), "{found:?}");
}

const CALC_GO: &str = "\
// Package calc sums. See `calc.Add` and `Stack.Push`.
package calc

// Add adds; `Stack.Push` pushes.
func Add(a, b int) int {
\treturn a + b
}

// Stack stacks.
type Stack struct{ items []int }

// Push pushes.
func (s *Stack) Push(n int) {
\ts.items = append(s.items, n)
}

func use() {
\t// `calc.Add` in an ordinary comment
}
";

#[test]
fn go_doc_comments_naming_a_removed_function_are_found_but_an_ordinary_comment_s_are_not() {
    let repo = Repo::with(&[
        ("gate.toml", NO_LINTERS),
        ("go.mod", b"module example.com/calc\n\ngo 1.22\n"),
        ("calc.go", CALC_GO.as_bytes()),
    ]);
    let add = "// Add adds; `Stack.Push` pushes.\nfunc Add(a, b int) int {\n\treturn a + b\n}\n\n";
    edit(&repo, "calc.go", add, "");
    let found = findings(&repo);
    assert_eq!(places(&found), [("calc.go", 1)]);
    assert!(found[0].2.starts_with("`calc.Add` names code the change removed. "), "{found:?}");
}

#[test]
fn a_go_method_the_change_renamed_is_found_naming_its_new_name() {
    let repo = Repo::with(&[
        ("gate.toml", NO_LINTERS),
        ("go.mod", b"module example.com/calc\n\ngo 1.22\n"),
        ("calc.go", CALC_GO.as_bytes()),
    ]);
    edit(&repo, "calc.go", "Push(n int)", "Put(n int)");
    let found = findings(&repo);
    assert_eq!(places(&found), [("calc.go", 1), ("calc.go", 4)]);
    assert!(found[0].2.starts_with("`Stack.Push` names code the change removed; `Stack.Put`, "), "{found:?}");
}

#[test]
fn a_go_method_whose_type_the_change_renamed_is_found_naming_its_new_name() {
    let repo = Repo::with(&[
        ("gate.toml", NO_LINTERS),
        ("go.mod", b"module example.com/calc\n\ngo 1.22\n"),
        ("calc.go", CALC_GO.as_bytes()),
    ]);
    edit(&repo, "calc.go", "type Stack struct", "type Pile struct");
    edit(&repo, "calc.go", "(s *Stack)", "(s *Pile)");
    let found = findings(&repo);
    assert_eq!(places(&found), [("calc.go", 1), ("calc.go", 4)]);
    assert!(found[0].2.starts_with("`Stack.Push` names code the change removed; `Pile.Push`, "), "{found:?}");
}

#[test]
fn a_removed_definition_whose_code_another_removed_one_shares_is_named_by_no_new_name() {
    let errors = "class ParseError(Exception):\n    pass\n\n\nclass ReadError(Exception):\n    pass\n";
    let repo = Repo::with(&[
        ("gate.toml", NO_LINTERS),
        ("README.md", b"Raises `errors.ParseError`.\n"),
        ("errors.py", errors.as_bytes()),
    ]);
    // Both classes go, and one of the same code comes: which of them it replaces, if either, its code cannot tell.
    repo.put("errors.py", b"class ConfigError(Exception):\n    pass\n");
    let found = findings(&repo);
    assert_eq!(places(&found), [("README.md", 1)]);
    assert!(found[0].2.starts_with("`errors.ParseError` names code the change removed. "), "{found:?}");
}

/// A repo of `rust_repo`'s crate and a Python package pkg with report.py `REPORT_PY`, whose README.md names Python's
/// `report.markdown` and Rust's `calc::sum`; the change moves each function to a module of its own, pkg/render.py and
/// crates/calc/src/ops.rs, `python` and `rust`, statements that may bind it again, standing at its old path.
fn moved_functions(python: &str, rust: &str) -> Repo {
    let repo = Repo::with(&[
        ("gate.toml", NO_LINTERS),
        ("README.md", b"# calc\n\nRender with `report.markdown`, sum with `calc::sum`.\n"),
        ("crates/calc/Cargo.toml", b"[package]\nname = \"calc\"\nversion = \"0.1.0\"\nedition = \"2021\"\n"),
        ("crates/calc/src/lib.rs", CALC_RS.as_bytes()),
        ("pkg/__init__.py", b""),
        ("pkg/report.py", REPORT_PY.as_bytes()),
    ]);
    let markdown = "def markdown():\n    # `report.markdown` in an ordinary comment\n    return \"md\"\n";
    edit(&repo, "pkg/report.py", markdown, "");
    repo.put("pkg/render.py", markdown.as_bytes());
    let sum = "pub fn sum(a: u32) -> u32 {\n    // `Calc::add` in an ordinary comment.\n    Calc.twice(a)\n}\n";
    edit(&repo, "crates/calc/src/lib.rs", sum, "");
    repo.put("crates/calc/src/ops.rs", format!("use crate::Calc;\n\n{sum}").as_bytes());
    edit(&repo, "pkg/report.py", "class Report:", &format!("{python}\n\nclass Report:"));
    edit(&repo, "crates/calc/src/lib.rs", "/// A calculator.", &format!("mod ops;\n{rust}\n/// A calculator."));
    repo
}

#[test]
fn a_python_and_a_rust_function_moved_and_re_exported_at_their_old_path_are_no_finding() {
    for (python, rust) in [
        ("from .render import markdown\n", "pub use ops::sum;\n"),
        ("from .render import *\n", "pub use ops::*;\n"),
        ("from . import render\nmarkdown = render.markdown\n", "pub extern crate sum;\n"),
    ] {
        assert_eq!(findings(&moved_functions(python, rust)), [], "{python}{rust}");
    }
}

/// The names README.md is found to give code by that the working tree of `repo` no longer has.
fn lost_in_readme(repo: &Repo) -> Vec<String> {
    let found = findings(repo);
    let in_readme = found.iter().filter(|(path, _, _)| path == "README.md");
    in_readme.filter_map(|(_, _, m)| m.split('`').nth(1)).map(String::from).collect()
}

#[test]
fn a_python_and_a_rust_function_moved_where_nothing_binds_them_again_are_found() {
    for (python, rust) in [
        ("", ""),
        // Each reads a module that lacks the name.
        ("from .empty import *\n", "mod empty {}\npub use empty::*;\n"),
        ("from . import render\nmarkdown = render.missing\n", "extern crate sum;\n"),
    ] {
        let repo = moved_functions(python, rust);
        repo.put("pkg/empty.py", b"");
        assert_eq!(lost_in_readme(&repo), ["report.markdown", "calc::sum"], "{python}{rust}");
    }
}

#[test]
fn modules_whose_globs_read_each_other_are_judged() {
    let repo = moved_functions("from .render import *\n", "pub use ops::*;\n");
    edit(&repo, "pkg/render.py", "def markdown():", "from .report import *\n\n\ndef markdown():");
    edit(&repo, "crates/calc/src/ops.rs", "use crate::Calc;", "pub use crate::*;");
    assert_eq!(findings(&repo), []);
    edit(&repo, "pkg/render.py", "def markdown():", "def md():");
    edit(&repo, "crates/calc/src/ops.rs", "pub fn sum(", "pub fn total(");
    assert_eq!(lost_in_readme(&repo), ["report.markdown", "calc::sum"]);
}

#[test]
fn a_function_of_a_module_moved_behind_a_glob_is_found_only_where_the_module_has_no_visibility() {
    let deeper = "mod deeper {\n    pub fn far() {}\n}\n";
    let repo = Repo::with(&[
        ("gate.toml", NO_LINTERS),
        ("README.md", b"# calc\n\nGo `calc::deeper::far`.\n"),
        ("crates/calc/Cargo.toml", b"[package]\nname = \"calc\"\nversion = \"0.1.0\"\nedition = \"2021\"\n"),
        ("crates/calc/src/lib.rs", format!("pub {deeper}").as_bytes()),
    ]);
    repo.put("crates/calc/src/lib.rs", b"mod ops;\n\npub use ops::*;\n");
    repo.put("crates/calc/src/ops.rs", format!("pub {deeper}").as_bytes());
    assert_eq!(findings(&repo), []);
    repo.put("crates/calc/src/ops.rs", deeper.as_bytes());
    assert_eq!(lost_in_readme(&repo), ["calc::deeper::far"]);
}

#[test]
fn a_function_whose_name_only_an_import_of_a_library_binds_is_found() {
    for (import, lost) in [
        ("import markdown\n", &["report.markdown", "calc::sum"][..]),
        ("from library import markdown\n", &["report.markdown", "calc::sum"]),
        ("from .render import markdown\n", &["calc::sum"]),
        // The package's own, as one that is compiled, though the tree has no file of it.
        ("from ._native import markdown\n", &["calc::sum"]),
    ] {
        assert_eq!(lost_in_readme(&moved_functions(import, "")), lost, "{import}");
    }
}

#[test]
fn a_name_an_all_that_is_only_read_does_not_list_is_found() {
    for reading in ["for n in __all__:\n    print(n)\n", "assert len(__all__) == 1\n"] {
        let repo = moved_functions("from .render import *\n", "pub use ops::*;\n");
        edit(&repo, "pkg/render.py", "def markdown():", "__all__ = ['html']\n\n\ndef markdown():");
        let render = std::fs::read_to_string(repo.repo.join("pkg/render.py")).unwrap();
        repo.put("pkg/render.py", format!("{render}\n\ndef html():\n    return 1\n\n\n{reading}").as_bytes());
        assert_eq!(lost_in_readme(&repo), ["report.markdown"], "{reading}");
    }
}

/// The names README.md is found to give code by that is gone, of a crate calc whose src/lib.rs holds `item` at the
/// base, and after the change `kept` beside a glob of ops.rs, where `item` then is; README.md names `name`.
fn lost_behind_a_glob(name: &str, item: &str, kept: &str) -> Vec<String> {
    let repo = Repo::with(&[
        ("gate.toml", NO_LINTERS),
        ("README.md", format!("# calc\n\nSee `{name}`.\n").as_bytes()),
        ("crates/calc/Cargo.toml", b"[package]\nname = \"calc\"\nversion = \"0.1.0\"\nedition = \"2021\"\n"),
        ("crates/calc/src/lib.rs", item.as_bytes()),
    ]);
    repo.put("crates/calc/src/lib.rs", format!("mod ops;\n\npub use ops::*;\n\n{kept}").as_bytes());
    repo.put("crates/calc/src/ops.rs", item.as_bytes());
    repo.put("crates/calc/src/testing.rs", b"");
    lost_in_readme(&repo)
}

#[test]
fn a_name_moved_behind_a_glob_is_no_finding_beside_an_item_that_does_not_hide_it() {
    let testing = "pub mod testing {\n    pub fn near() {}\n}\n";
    let button = "pub struct Button;\n\nimpl Button {\n    pub fn click(&self) {}\n}\n";
    for (name, item, kept) in [
        ("calc::sum", "pub fn sum() {}\n", "#[cfg(test)]\nfn sum() {}\n"),
        ("calc::testing::near", testing, "#[cfg(test)]\nmod testing;\n"),
        ("calc::Button::click", button, "#[allow(non_snake_case)]\npub fn Button() {}\n"),
    ] {
        assert_eq!(lost_behind_a_glob(name, item, kept), [""; 0], "{kept}");
    }
    assert_eq!(lost_behind_a_glob("calc::testing::near", testing, "mod testing;\n"), ["calc::testing::near"]);
}
