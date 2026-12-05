//! The lines of a Python file that lang_python says hold code: what an edit must touch to edit code.

use std::path::Path;

/// The code lines of `source`, Python.
fn code_lines(source: &str) -> Vec<u32> {
    let file = lang_python::read(source.as_bytes(), Path::new("m.py"), false).expect("the test's Python parses");
    file.code_lines.into_iter().collect()
}

#[test]
fn comments_blank_lines_and_docstrings_hold_no_code() {
    let source = r#""""The module's
docstring."""
# a comment

import os  # a comment after code


class C:
    # a comment before the docstring
    """The class's docstring."""

    def f(self):
        """The method's
        docstring."""
        return os.sep
"#;
    assert_eq!(code_lines(source), [5, 8, 12, 15]);
}

#[test]
fn a_string_that_documents_nothing_is_code_on_every_line_it_spans() {
    let source = "def f():\n    x = 1\n    \"\"\"Not first in the body.\"\"\"\n    return '''a\nb'''\n";
    assert_eq!(code_lines(source), [1, 2, 3, 4, 5]);
}

#[test]
fn a_string_opening_a_loop_body_is_no_docstring() {
    assert_eq!(code_lines("for x in y:\n    'not a docstring'\n"), [1, 2]);
}

#[test]
fn a_string_with_escapes_is_code_on_every_line_it_spans() {
    assert_eq!(code_lines("x = \"\"\"a\nchanged\nb\\n\"\"\"\n"), [1, 2, 3]);
}

#[test]
fn an_f_string_or_bytes_opening_a_body_is_no_docstring() {
    assert_eq!(code_lines("def f():\n    f\"{g()}\"\n    return 1\n"), [1, 2, 3]);
    assert_eq!(code_lines("def f():\n    b\"raw\"\n    return 1\n"), [1, 2, 3]);
    assert_eq!(code_lines("def f():\n    \"a\" f\"{g()}\"\n    return 1\n"), [1, 2, 3]);
    assert_eq!(code_lines("def f():\n    r\"\"\"Raw\n    doc.\"\"\"\n    return 1\n"), [1, 4]);
}
