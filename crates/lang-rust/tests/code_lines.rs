//! The lines of a Rust file that lang_rust says hold code: what an edit must touch to edit code.

/// The code lines of `source`, Rust.
fn code_lines(source: &str) -> Vec<u32> {
    let file = lang_rust::read(source.as_bytes(), false).expect("the test's Rust parses");
    file.code_lines.into_iter().collect()
}

#[test]
fn comments_doc_comments_and_blank_lines_hold_no_code() {
    let source = "//! The crate.\n\n/// The function.\nfn f() -> u32 {\n    // a comment\n    /* a block\n    comment */\n    1 // after code\n}\n";
    assert_eq!(code_lines(source), [4, 8, 9]);
}

#[test]
fn a_string_is_code_on_every_line_it_spans() {
    let source = "const A: &str = \"a\nb\";\nconst B: &str = r#\"c\n\nd\"#;\n";
    assert_eq!(code_lines(source), [1, 2, 3, 4, 5]);
}
