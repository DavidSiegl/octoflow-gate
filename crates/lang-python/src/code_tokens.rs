//! A Python file's code as the duplicated-blocks check compares it: its tokens, normalised, imports left out.

use model::CodeToken;
use parse_tree::TokenKinds;
use tree_sitter::Node;

/// The tokens of the Python source `source`'s code, in the order they are written, each a [`CodeToken`]: a literal
/// stands for its kind (a string, adjacent strings and f-strings included, an integer, a float), any other name
/// tree-sitter gives a kind of its own (an identifier, `True`, `None`) for that kind, and a keyword, an operator or a
/// punctuation mark for itself. Left out are comments and `import`, `from ... import` and `from __future__ import`
/// statements. Indentation is no token.
///
/// None where `source` cannot be decoded or does not parse, as [`crate::read`] says: such a file is read by nothing
/// else either.
pub fn code_tokens(source: &[u8]) -> Vec<CodeToken> {
    let Ok(decoded) = crate::decode::decode(source) else { return vec![] };
    let Ok(tree) = crate::parse(&decoded) else { return vec![] };
    parse_tree::code_tokens(tree.root_node(), &decoded, &Python)
}

/// Python's kinds, as [`parse_tree::code_tokens`] reads them.
struct Python;

impl TokenKinds for Python {
    fn left_out(&self, node: Node) -> bool {
        matches!(node.kind(), "import_statement" | "import_from_statement" | "future_import_statement")
    }

    fn is_literal(&self, node: Node) -> bool {
        matches!(node.kind(), "string" | "concatenated_string" | "integer" | "float")
    }
}
