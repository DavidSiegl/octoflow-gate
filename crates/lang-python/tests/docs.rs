//! What lang_python lists for the doc-names check: a file's definitions and re-exports by their qualified names, and
//! its docstrings.
//! What the check decides with them is crates/gate/tests/doc_names.rs's.

use std::path::Path;

use lang_python::{definitions, doc_comments, re_exports};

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
fn definitions_that_differ_only_in_their_docstrings_have_one_body() {
    let bodies = |source: &str| -> Vec<String> {
        definitions(Path::new("m.py"), source.as_bytes()).into_iter().map(|d| d.body).collect()
    };
    let documented = "\
class Report:
    \"\"\"Renders.\"\"\"

    def render(self):
        'Renders it.'
        return 1


def markdown():
    \"\"\"Markdown.\"\"\"
    return \"md\"
";
    let edited = documented.replace("Renders.", "Draws.").replace("Renders it.", "Draws it.");
    let edited = edited.replace("Markdown.", "MD.");
    let undocumented = "class Report:\n    def render(self):\n        return 1\n\n\n\
                        def markdown():\n    return \"md\"\n";
    assert_eq!(bodies(&edited), bodies(documented));
    assert_eq!(bodies(undocumented), bodies(documented));
    let changed = documented.replace("return \"md\"", "return \"html\"");
    assert_ne!(bodies(&changed)[2], bodies(documented)[2]);
}

#[test]
fn docstrings_are_listed_at_their_line_without_quotes_their_shared_indentation_removed() {
    let docs: Vec<(u32, String)> = doc_comments(SOURCE.as_bytes()).into_iter().map(|d| (d.line, d.text)).collect();
    assert_eq!(
        docs,
        [
            (1, "The module.".to_string()),
            (5, "Renders.\n\n    Indented more.\nBack.\n".to_string()),
            (13, "Not listed: a nested def.".to_string()),
        ]
    );
}

#[test]
fn module_level_imports_are_listed_by_the_name_they_bind_in_the_module_a_glob_or_a_nested_one_by_none() {
    let source = "\
from .render import markdown, html as page
from . import render
import os.path
import json as j, sys
from .all import *
try:
    from fast import Parser
except ImportError:
    from slow import Parser
if TYPE_CHECKING:
    from typing import Never
else:
    from typing_extensions import Never


def f():
    from inner import hidden


class C:
    from attr import field
";
    let names: Vec<String> =
        re_exports(Path::new("pkg/report.py"), source.as_bytes()).iter().map(|n| n.join(".")).collect();
    assert_eq!(
        names,
        [
            "pkg.report.markdown",
            "pkg.report.page",
            "pkg.report.render",
            "pkg.report.os",
            "pkg.report.j",
            "pkg.report.sys",
            "pkg.report.Parser",
            "pkg.report.Parser",
            "pkg.report.Never",
        ]
    );
    let package = re_exports(Path::new("pkg/__init__.py"), b"from .report import markdown\n");
    let package: Vec<String> = package.iter().map(|n| n.join(".")).collect();
    assert_eq!(package, ["pkg.markdown"]);
    assert!(re_exports(Path::new("pkg/bad.py"), b"from .report import (\n").is_empty());
}
