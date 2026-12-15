//! What lang_go lists for the doc-names check: a file's definitions by their qualified names, and its doc comments.
//! What the check decides with them is crates/gate/tests/doc_names.rs's.

use lang_go::{definitions, doc_comments};

const SOURCE: &str = "\
// Package calc sums.
package calc

/* Stack stacks. */
type (
\tStack[T any] struct{ items []T }
\tAlias = Stack[int]
)

// Push pushes.
//
//\tindented
func (s *Stack[T]) Push(v T) {}

// Not a doc: a blank line follows.

func Add(a, b int) int { return a + b }
";

#[test]
fn definitions_are_named_by_package_receiver_and_own_name_in_the_order_they_start() {
    let names: Vec<String> = definitions(SOURCE.as_bytes()).iter().map(|d| d.name.join(".")).collect();
    assert_eq!(names, ["calc.Stack", "calc.Alias", "calc.Stack.Push", "calc.Add"]);
}

#[test]
fn doc_comments_are_the_comments_right_above_a_declaration_without_their_markers() {
    let docs: Vec<(u32, String)> = doc_comments(SOURCE.as_bytes()).into_iter().map(|d| (d.line, d.text)).collect();
    assert_eq!(
        docs,
        [
            (1, "Package calc sums.".to_string()),
            (4, " Stack stacks. ".to_string()),
            (10, "Push pushes.\n\n\tindented".to_string()),
        ]
    );
}

#[test]
fn one_method_on_two_receiver_types_has_one_body_but_two_declaration_digests() {
    let source = "package calc\n\nfunc (s *Stack[T]) Push(v T) { s.n++ }\n\nfunc (s Pile) Push(v T) { s.n++ }\n";
    let bodies: Vec<String> = definitions(source.as_bytes()).into_iter().map(|d| d.body).collect();
    assert_eq!(bodies.len(), 2);
    assert_eq!(bodies[0], bodies[1]);
    // The declaration digests other checks read keep the receiver: a method moved to another type is edited there.
    let declared = lang_go::declarations(source.as_bytes()).unwrap();
    assert_ne!(declared[0].1, declared[1].1, "{declared:?}");
}
