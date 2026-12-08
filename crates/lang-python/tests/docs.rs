//! What lang_python lists for the doc-names check: a file's definitions by their qualified names, and its docstrings.
//! What the check decides with them is crates/gate/tests/doc_names.rs's.

use std::path::Path;

use lang_python::{definitions, doc_comments};

const SOURCE: &str = "\
'''The module.'''

if True:
    class Report:
        \"\"\"Renders.

            Indented more.
        Back.
        \"\"\"

        def render(self):
            def inner():
                'Not listed: a nested def.'
            return 1


def markdown():
    f\"not a docstring\"
";

#[test]
fn definitions_are_named_by_module_classes_and_own_name_in_the_order_they_start() {
    let names: Vec<String> =
        definitions(Path::new("pkg/report.py"), SOURCE.as_bytes()).iter().map(|d| d.name.join(".")).collect();
    assert_eq!(names, ["pkg.report.Report", "pkg.report.Report.render", "pkg.report.markdown"]);
    let package: Vec<String> =
        definitions(Path::new("pkg/__init__.py"), b"def f(): pass\n").iter().map(|d| d.name.join(".")).collect();
    assert_eq!(package, ["pkg.f"]);
}

#[test]
fn docstrings_are_listed_at_their_line_without_quotes_their_shared_indentation_removed() {
    let docs: Vec<(u32, String)> = doc_comments(SOURCE.as_bytes()).into_iter().map(|d| (d.line, d.text)).collect();
    assert_eq!(docs, [
        (1, "The module.".to_string()),
        (5, "Renders.\n\n    Indented more.\nBack.\n".to_string()),
        (13, "Not listed: a nested def.".to_string()),
    ]);
}
