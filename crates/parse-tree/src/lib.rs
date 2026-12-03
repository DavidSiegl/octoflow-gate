//! What the gate's language front ends (crates/lang-rust, lang-python, lang-go) share in reading a tree-sitter tree:
//! a node's children and line, the first node that did not parse, a digest of code, and the tokens the
//! duplicated-blocks check compares. What differs by language stays in its front end, and [`Language`] says it here.

use model::{token_shape, CodeToken};
use tree_sitter::Node;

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

/// What the token walk of [`code_tokens`] needs to know of a language.
pub trait Language {
    /// Whether `node`, which is no comment, is left out with all it holds, as an import is.
    fn left_out(&self, node: Node) -> bool;

    /// Whether `node` is one literal token, read as its kind rather than its text, though it may have children, as
    /// a string has.
    fn is_literal(&self, node: Node) -> bool;

    /// The children of `node`, neither left out nor a literal, whose tokens are its own; by default all of them.
    /// `source` is the text the tree was parsed from.
    fn tokens_in<'n>(&self, node: Node<'n>, source: &str) -> Vec<Node<'n>> {
        let _ = source;
        children(node)
    }
}

/// The tokens of the code under `root`, whose tree was parsed from `source`, in the order they are written, each a
/// [`CodeToken`]: a literal of `language` stands for its kind, any other name tree-sitter gives a kind of its own (an
/// identifier, a type's name) for that kind, and a keyword, an operator or a punctuation mark for itself. Left out are
/// comments and other extras, and what `language` leaves out.
pub fn code_tokens(root: Node, source: &str, language: &impl Language) -> Vec<CodeToken> {
    let mut out = vec![];
    // A stack rather than recursion: an expression a few thousand terms long is that deep.
    let mut pending = vec![root];
    while let Some(node) = pending.pop() {
        if node.is_extra() || language.left_out(node) {
            continue;
        }
        let shown = if language.is_literal(node) {
            format!("${}", node.kind())
        } else if node.child_count() > 0 {
            pending.extend(language.tokens_in(node, source).into_iter().rev());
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
