//! The lines of a Go file that lang_go says hold code: what an edit must touch to edit code.

/// The code lines of `source`, Go.
fn code_lines(source: &str) -> Vec<u32> {
    let file = lang_go::read(source.as_bytes(), false).expect("the test's Go parses");
    file.code_lines.into_iter().collect()
}

#[test]
fn comments_and_blank_lines_hold_no_code() {
    let source = "// Package p.\npackage p\n\n/* a block\ncomment */\nfunc f() int {\n\t// a comment\n\treturn 1 // after code\n}\n";
    assert_eq!(code_lines(source), [2, 6, 8, 9]);
}

#[test]
fn a_raw_string_is_code_on_every_line_it_spans() {
    let source = "package p\n\nconst s = `a\n\nb`\n";
    assert_eq!(code_lines(source), [1, 3, 4, 5]);
}
