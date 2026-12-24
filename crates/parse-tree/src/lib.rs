//! What the gate's language front ends (crates/lang-rust, lang-python, lang-go) share in reading a tree-sitter tree: a
//! node's children and line, the first node that did not parse, the lines code is on, a digest of code, the tokens the
//! duplicated-blocks check compares, and the `@generated` marker. What differs by language stays in its front end, and
//! [`TokenKinds`] says it here.

use std::collections::BTreeSet;

use model::{token_shape, CodeToken};
use tree_sitter::{Node, Tree};

/// `node`'s children, named and anonymous alike (punctuation and keywords too), comments included, in source order.
pub fn children(node: Node) -> Vec<Node> {
    node.children(&mut node.walk()).collect()
}

/// `node`'s named children, comments included, in source order.
pub fn named(node: Node) -> Vec<Node> {
    node.named_children(&mut node.walk()).collect()
}

/// The children of `node` under `field`, in source order: a parameter declaration's several names, say.
pub fn fields<'n>(node: Node<'n>, field: &str) -> Vec<Node<'n>> {
    node.children_by_field_name(field, &mut node.walk()).collect()
}

/// The line, from 1, that `node` starts on.
pub fn line(node: Node) -> u32 {
    line_of(node.start_position().row)
}

/// The line, from 1, of tree-sitter's row `row`, from 0; `u32::MAX` past it.
pub fn line_of(row: usize) -> u32 {
    u32::try_from(row + 1).unwrap_or(u32::MAX)
}

/// The first node under `root`, `root` included, in the order the file is written, that tree-sitter could not
/// parse: an error, or a token it took to be missing. None where the whole tree parsed.
pub fn first_error(root: Node) -> Option<Node> {
    if !root.has_error() {
        return None;
    }
    let mut at = root;
    loop {
        if at.is_error() || at.is_missing() {
            return Some(at);
        }
        at = children(at).into_iter().find(|c| c.has_error() || c.is_missing())?;
    }
}

/// A digest of `code`, as 16 hexadecimal digits: 64-bit FNV-1a (<http://www.isthe.com/chongo/tech/comp/fnv/>), the
/// hash [`token_shape`] is. What `code` holds, so that two pieces of code that do the same give the same digest, is
/// each front end's choice: its tokens, without comments or layout, joined in a way that no two runs of tokens
/// join alike.
pub fn digest(code: &str) -> String {
    format!("{:016x}", token_shape(code))
}

/// The lines, from 1, that the code under `root` is on: each line a token spans, where the nodes `left_out` takes
/// hold no token, nor does anything under them, and a node `whole` takes is one token, from its first line to its
/// last.
pub fn code_lines(root: Node, left_out: impl Fn(Node) -> bool, whole: impl Fn(Node) -> bool) -> BTreeSet<u32> {
    let mut out = BTreeSet::new();
    // A stack rather than recursion, as deep as the code nests.
    let mut pending = vec![root];
    while let Some(node) = pending.pop() {
        if left_out(node) {
            continue;
        }
        if node.child_count() == 0 || whole(node) {
            out.extend(line(node)..=line_of(node.end_position().row));
            continue;
        }
        pending.extend(children(node));
    }
    out
}

/// What the token walk of [`code_tokens`] needs to know of a language's kinds of node.
pub trait TokenKinds {
    /// Whether `node`, which is no comment, is left out with all it holds, as an import is.
    fn left_out(&self, node: Node) -> bool;

    /// Whether `node` is one literal token, read as its kind rather than its text, though it may have children, as
    /// a string has.
    fn is_literal(&self, node: Node) -> bool;

    /// The children of `node`, neither left out nor a literal, whose tokens are its own; by default all of them.
    fn tokens_in<'n>(&self, node: Node<'n>) -> Vec<Node<'n>> {
        children(node)
    }
}

/// The tokens of the code under `root`, whose tree was parsed from `source`, in the order they are written, each a
/// [`CodeToken`]: a literal of `kinds` stands for its kind, any other name tree-sitter gives a kind of its own (an
/// identifier, a type's name) for that kind, and a keyword, an operator or a punctuation mark for itself. Left out are
/// comments and other extras, and what `kinds` leaves out.
pub fn code_tokens(root: Node, source: &str, kinds: &impl TokenKinds) -> Vec<CodeToken> {
    let mut out = vec![];
    // A stack rather than recursion: an expression a few thousand terms long is that deep.
    let mut pending = vec![root];
    while let Some(node) = pending.pop() {
        if node.is_extra() || kinds.left_out(node) {
            continue;
        }
        let shown = if kinds.is_literal(node) {
            format!("${}", node.kind())
        } else if node.child_count() > 0 {
            pending.extend(kinds.tokens_in(node).into_iter().rev());
            continue;
        } else if node.is_named() {
            format!("${}", node.kind())
        } else {
            source.get(node.byte_range()).unwrap_or_default().to_string()
        };
        out.push(CodeToken { shape: token_shape(&shown), line: line(node) });
    }
    out
}

/// The lines at the top of a file, counted from 1, among which [`generated_markers`] looks for the marker.
const MARKED_LINES: usize = 5;

/// The lines, from 1 and in order, that say a tool generated the file whose bytes are `source`: those among its first
/// 5 on which a line comment starts that opens, after any whitespace, with `@generated` or `This file is
/// @generated`, the word followed by neither letter, digit nor `_`. Those are the forms Meta's tools and prost-build
/// write, as `# @generated by x`, `# @generated SignedSource<<…>>` and `// This file is @generated by prost-build.`, so
/// that prose naming the marker, as `//! # @generated files`, is none, nor is a string or a docstring that holds it.
///
/// `kind` is the kind of a line comment's node, and `openers` what opens one in the language, each before any it starts
/// with, as `///` before `//`. `parse` gives the tree of the text it is handed, None when there is none; it is called
/// only for a source whose first lines hold the word at all. A source that does not parse is read by the comments its
/// tree still has, and one that is not UTF-8 with U+FFFD for what is not.
pub fn generated_markers(
    source: &[u8],
    kind: &str,
    openers: &[&str],
    parse: impl FnOnce(&str) -> Option<Tree>,
) -> Vec<u32> {
    const WORD: &[u8] = b"@generated";
    // The gate asks this of every file of a tree, so that only one that may be marked is parsed.
    let mut top = source.split(|&b| b == b'\n').take(MARKED_LINES);
    if !top.any(|line| line.windows(WORD.len()).any(|w| w == WORD)) {
        return vec![];
    }
    let text = String::from_utf8_lossy(source);
    let Some(tree) = parse(&text) else { return vec![] };
    let mut out = vec![];
    let mut pending = vec![tree.root_node()];
    while let Some(node) = pending.pop() {
        if node.start_position().row >= MARKED_LINES {
            continue;
        }
        if node.kind() == kind {
            let written = text.get(node.byte_range()).unwrap_or_default();
            if openers.iter().find_map(|o| written.strip_prefix(o)).is_some_and(opens_with_marker) {
                out.push(line(node));
            }
            continue;
        }
        pending.extend(children(node).into_iter().rev());
    }
    out
}

/// Whether `comment`, a line comment's text after its opener, opens with the marker, as [`generated_markers`] says.
fn opens_with_marker(comment: &str) -> bool {
    let text = comment.trim_ascii_start();
    let text = text.strip_prefix("This file is ").unwrap_or(text);
    text.strip_prefix("@generated")
        .is_some_and(|rest| !rest.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_'))
}
