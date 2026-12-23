//! What a Go file holds that docs name and are: its definitions, by their qualified names, its doc comments,
//! and the comments that say a tool generated it.

use model::{Definition, Doc};
use tree_sitter::{Node, Parser, Tree};

use crate::syntax::{digest_but, end_line, line, named, receiver_type, Text};

/// The functions, methods and types the Go source `source` declares at its top level, in the order they start, each
/// named by its package, as its `package` clause gives it, then a method's receiver type: `["calc", "Stack", "Push"]`
/// for `func (s *Stack[T]) Push(...)` in package calc. Each body is a digest of the declaration but its name and a
/// method's receiver, so a method whose type is renamed keeps its body. None where `source` is not UTF-8; a file that
/// does not parse gives what tree-sitter placed.
pub fn definitions(source: &[u8]) -> Vec<Definition> {
    let Some((tree, text)) = parse(source) else { return vec![] };
    let root = tree.root_node();
    let package = named(root).into_iter().find(|n| n.kind() == "package_clause").and_then(|clause| {
        named(clause).into_iter().find(|n| n.kind() == "package_identifier").map(|n| text.of(n).to_string())
    });
    let named_by = |node: Node, holder: Option<String>| {
        let own = node.child_by_field_name("name").map(|n| text.of(n).to_string())?;
        let name = package.iter().cloned().chain(holder).chain(Some(own)).collect();
        Some(Definition { name, body: digest_but(node, &["name", "receiver"], text) })
    };
    let mut out = vec![];
    for node in named(root) {
        match node.kind() {
            "function_declaration" => out.extend(named_by(node, None)),
            "method_declaration" => {
                let receiver = node.child_by_field_name("receiver").and_then(|r| receiver_type(r, text));
                out.extend(receiver.and_then(|ty| named_by(node, Some(ty))));
            }
            "type_declaration" => {
                let specs = named(node).into_iter().filter(|s| matches!(s.kind(), "type_spec" | "type_alias"));
                out.extend(specs.filter_map(|spec| named_by(spec, None)));
            }
            _ => {}
        }
    }
    out
}

/// The doc comments of the Go source `source`, in the order they start: the comments right above a top-level
/// declaration or the `package` clause with no blank line between, as one doc, its `//` or `/*` and `*/` markers
/// removed and the one space Go writes after a `//`, so that a line indented further, which Go's doc comments and
/// Markdown both read as code, stays so. None where `source` is not UTF-8.
pub fn doc_comments(source: &[u8]) -> Vec<Doc> {
    let Some((tree, text)) = parse(source) else { return vec![] };
    let mut out = vec![];
    for node in named(tree.root_node()).into_iter().filter(|n| n.kind() != "comment") {
        let mut comments = vec![];
        let mut below = line(node);
        let mut at = node.prev_sibling();
        while let Some(comment) = at.filter(|c| c.kind() == "comment" && end_line(*c) + 1 == below) {
            below = line(comment);
            comments.push(comment);
            at = comment.prev_sibling();
        }
        let Some(&first) = comments.last() else { continue };
        let lines: Vec<&str> = comments.iter().rev().flat_map(|c| unmarked(text.of(*c)).split('\n')).collect();
        out.push(Doc { line: line(first), text: lines.join("\n") });
    }
    out
}

/// The comment `written` without its markers: the `//` of a line comment and a space after it, the `/*` and `*/` of
/// a block one.
fn unmarked(written: &str) -> &str {
    match written.strip_prefix("/*") {
        Some(inner) => inner.strip_suffix("*/").unwrap_or(inner),
        None => {
            let inner = written.strip_prefix("//").unwrap_or(written).trim_end_matches('\r');
            inner.strip_prefix(' ').unwrap_or(inner)
        }
    }
}

/// The lines, from 1 and in order, that say a tool generated the Go source `source`, by the header
/// <https://go.dev/s/generatedcode> fixes: a line of a comment before the first text that is none, the `package`
/// clause, that is `// Code generated ` and ` DO NOT EDIT.` with any text between, a `\r` before its `\n` allowed. A
/// source that does not parse is read by the comments its tree still has, and one that is not UTF-8 with U+FFFD for
/// what is not.
pub fn generated_markers(source: &[u8]) -> Vec<u32> {
    const START: &str = "// Code generated ";
    const END: &str = " DO NOT EDIT.";
    // The gate asks this of every file of a tree, so that only one that may be marked is parsed.
    if !source.windows(START.len()).any(|w| w == START.as_bytes()) {
        return vec![];
    }
    let source = String::from_utf8_lossy(source);
    let Some((tree, text)) = parse(source.as_bytes()) else { return vec![] };
    let mut out = vec![];
    for comment in named(tree.root_node()).into_iter().take_while(|n| n.kind() == "comment") {
        // The header starts its line, so one that a comment opens further in is none.
        let indented = usize::from(comment.start_position().column > 0);
        for (n, written) in (line(comment)..).zip(text.of(comment).split('\n')).skip(indented) {
            let written = written.strip_suffix('\r').unwrap_or(written);
            if written.strip_prefix(START).is_some_and(|rest| rest.ends_with(END)) {
                out.push(n);
            }
        }
    }
    out
}

/// `source` parsed as Go, with its text; None where it is not UTF-8.
fn parse(source: &[u8]) -> Option<(Tree, Text<'_>)> {
    let text = std::str::from_utf8(source).ok()?;
    let mut parser = Parser::new();
    parser.set_language(&tree_sitter_go::LANGUAGE.into()).ok()?;
    Some((parser.parse(text, None)?, Text(text)))
}
