//! A Rust file's code as the duplicated-blocks check compares it: its tokens, normalised, test code and imports left
//! out.

use model::CodeToken;
use parse_tree::TokenKinds;
use tree_sitter::Node;

use crate::syntax::{children, holds_only_under_test, opens_test_only, parse_whole, Text};

/// The kinds of node that hold their own outer attributes as children, where every other node's are its siblings
/// before it in a list, as tree-sitter-rust 0.24's node-types.json has them.
const HOLDING_ATTRIBUTES: [&str; 3] = ["match_arm", "field_initializer", "shorthand_field_initializer"];

/// The tokens of the Rust source `source`'s code, in the order they are written, each a [`CodeToken`]: a literal
/// stands for its kind (a string, a number, a character, a boolean), any other name tree-sitter gives a kind of its
/// own (an identifier, a type's name, a field's, a primitive type, a lifetime's name) for that kind, and a keyword or
/// a punctuation mark for itself. Left out are comments, `use` and `extern crate` declarations, and test code: every
/// item, match arm, field or argument marked `#[cfg(test)]` (or an `all` that needs `test`), its attributes with it,
/// and the whole of a module or file that opens with `#![cfg(test)]`. A macro's arguments are tokens as written.
///
/// None where `source` is not UTF-8 or does not parse as Rust: such a file is read by nothing else either.
pub fn code_tokens(source: &[u8]) -> Vec<CodeToken> {
    let Ok(text) = std::str::from_utf8(source) else { return vec![] };
    let Some(tree) = parse_whole(source) else { return vec![] };
    parse_tree::code_tokens(tree.root_node(), text, &Rust(Text::of_file(source)))
}

/// Rust's kinds, as [`parse_tree::code_tokens`] reads them, in the file whose text it holds: whether a node is test
/// code turns on its attributes' text.
struct Rust<'t>(Text<'t>);

impl TokenKinds for Rust<'_> {
    fn left_out(&self, node: Node) -> bool {
        matches!(node.kind(), "use_declaration" | "extern_crate_declaration")
    }

    fn is_literal(&self, node: Node) -> bool {
        node.kind().ends_with("_literal")
    }

    /// None of them where `node` is test code as a whole, else all but the items marked as test code.
    fn tokens_in<'n>(&self, node: Node<'n>) -> Vec<Node<'n>> {
        if test_only(node, self.0) {
            return vec![];
        }
        outside_tests(node, self.0)
    }
}

/// `node`'s children, but for each run of attributes that holds an attribute true only under `cfg(test)`, and the
/// item after it: tree-sitter makes an item's outer attributes its siblings.
fn outside_tests<'n>(node: Node<'n>, text: Text) -> Vec<Node<'n>> {
    let mut out = vec![];
    let mut attributes = vec![];
    let mut marked = false;
    for child in children(node) {
        if child.kind() == "attribute_item" {
            marked |= holds_only_under_test(child, text);
            attributes.push(child);
        } else if child.is_extra() {
            out.push(child);
        } else {
            if !marked {
                out.append(&mut attributes);
                out.push(child);
            }
            attributes.clear();
            marked = false;
        }
    }
    out.extend(attributes);
    out
}

/// Whether the whole of `node` is test code by an attribute it holds: a file or a module's body that opens with
/// `#![cfg(test)]`, or a node of [`HOLDING_ATTRIBUTES`] marked `#[cfg(test)]`.
fn test_only(node: Node, text: Text) -> bool {
    match node.kind() {
        "source_file" | "declaration_list" => opens_test_only(node, text),
        kind if HOLDING_ATTRIBUTES.contains(&kind) => {
            children(node).into_iter().any(|c| c.kind() == "attribute_item" && holds_only_under_test(c, text))
        }
        _ => false,
    }
}
