//! A Go file's code as the duplicated-blocks check compares it: its tokens, normalised, imports left out.

use model::CodeToken;
use parse_tree::TokenKinds;
use tree_sitter::Node;

use crate::syntax::is_literal;

/// The tokens of the Go source `source`'s code, in the order they are written, each a [`CodeToken`]: a literal of a
/// basic type stands for its kind (an interpreted or raw string, a rune, an integer, a float, an imaginary number),
/// any other name tree-sitter gives a kind of its own (an identifier, a type's, a field's or a package's name, `nil`,
/// `true`) for that kind, and a keyword, an operator or a punctuation mark for itself. A composite or function literal
/// is code like any other. Left out are comments, the `package` clause and `import` declarations, a file's header.
///
/// None where `source` is not UTF-8 or does not parse as Go, as [`crate::read`] says: such a file is read by nothing
/// else either.
pub fn code_tokens(source: &[u8]) -> Vec<CodeToken> {
    let Ok((tree, text)) = crate::parse(source) else { return vec![] };
    parse_tree::code_tokens(tree.root_node(), text.0, &Go)
}

/// Go's kinds, as [`parse_tree::code_tokens`] reads them.
struct Go;

impl TokenKinds for Go {
    fn left_out(&self, node: Node) -> bool {
        matches!(node.kind(), "package_clause" | "import_declaration")
    }

    fn is_literal(&self, node: Node) -> bool {
        is_literal(node)
    }
}
