//! The classes of a Python file, by what a test method one inherits can be told from.

use tree_sitter::Node;

use crate::syntax::{fields, named, undecorated, Text};
use crate::{decode, tree_of};

/// A class definition of a Python file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Class {
    /// Its own name, without those of the classes around it.
    pub name: String,
    /// Each name its base list mentions, so that a base is there however it is written: `C` of `C`, `m.C`, `C[T]`
    /// and `mixed(C)`, beside the `m`, `T` and `mixed`.
    pub bases: Vec<String>,
    /// The methods it surely runs in place of a base's: each its body defines outright, not under an `if` or the like,
    /// in a def that mentions no attribute of that name, as `super().test_get()` or `Base.test_get(self)` would.
    pub replaces: Vec<String>,
    /// Each name a def in it has, at any depth: the methods it may run code of its own for, those of `replaces` among
    /// them.
    pub defines: Vec<String>,
}

/// The classes the Python source `source` defines, at any depth, in no particular order.
///
/// Never refuses a file: a byte its encoding or this front end cannot decode is read as U+FFFD, and of a file that does
/// not parse, the classes tree-sitter still makes out are given, one that holds an error with nothing in `replaces`.
pub fn classes(source: &[u8]) -> Vec<Class> {
    let decoded = decode::decode(source).unwrap_or_else(|_| String::from_utf8_lossy(source));
    let Ok(tree) = tree_of(&decoded) else { return vec![] };
    let text = Text(&decoded);
    let mut out = vec![];
    for node in below(tree.root_node()) {
        let Some(name) = node.child_by_field_name("name").filter(|_| node.kind() == "class_definition") else {
            continue;
        };
        let bases = fields(node, "superclasses").into_iter().flat_map(|list| mentioned(list, text)).collect();
        let methods = fields(node, "body").into_iter().flat_map(named).map(undecorated);
        let replaces = methods
            .filter(|def| def.kind() == "function_definition" && !node.has_error())
            .filter_map(|def| {
                let method = text.of(def.child_by_field_name("name")?);
                (!reads_attribute(def, method, text)).then(|| method.to_string())
            })
            .collect();
        let defs = below(node).into_iter().filter(|n| n.kind() == "function_definition");
        let defines =
            defs.filter_map(|d| d.child_by_field_name("name")).map(|name| text.of(name).to_string()).collect();
        out.push(Class { name: text.of(name).to_string(), bases, replaces, defines });
    }
    out
}

/// `node` and every named node below it, in no particular order.
fn below(node: Node) -> Vec<Node> {
    let mut out = vec![node];
    let mut read = 0;
    while let Some(node) = out.get(read).copied() {
        out.extend(named(node));
        read += 1;
    }
    out
}

/// Each identifier in `node`.
fn mentioned(node: Node, text: Text) -> Vec<String> {
    below(node).into_iter().filter(|n| n.kind() == "identifier").map(|n| text.of(n).to_string()).collect()
}

/// Whether `node` holds an attribute `<anything>.<name>`.
fn reads_attribute(node: Node, name: &str, text: Text) -> bool {
    let attributes = below(node).into_iter().filter(|n| n.kind() == "attribute");
    attributes.filter_map(|n| n.child_by_field_name("attribute")).any(|a| text.of(a) == name)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The class `source` alone defines, as (its bases, sorted, what it replaces).
    fn only(source: &[u8]) -> (Vec<String>, Vec<String>) {
        let [class] = &classes(source)[..] else { panic!("not one class: {source:?}") };
        let mut bases = class.bases.clone();
        bases.sort();
        (bases, class.replaces.clone())
    }

    #[test]
    fn a_base_is_found_however_it_is_written() {
        for (written, bases) in [
            ("C", &["C"][..]),
            ("m.C", &["C", "m"]),
            ("C[T], D", &["C", "D", "T"]),
            ("mixed(C)", &["C", "mixed"]),
            ("\n    C,  # why\n", &["C"]),
        ] {
            assert_eq!(only(format!("class A({written}):\n    pass\n").as_bytes()).0, bases, "{written}");
        }
        assert_eq!(only(b"class A[T](C):\n    pass\n").0, ["C"]);
        assert_eq!(only(b"class A:\n    pass\n").0, Vec::<String>::new());
    }

    #[test]
    fn a_method_is_replaced_only_by_a_def_that_surely_runs_in_its_place() {
        let replaces = |body: &str| only(format!("class A(C):\n{body}").as_bytes()).1;
        assert_eq!(replaces("    @mark\n    async def f(self):\n        self.g()\n"), ["f"]);
        assert!(replaces("    def f(self):\n        with x:\n            super().f()\n").is_empty());
        assert!(replaces("    def f(self):\n        C.f(self)\n").is_empty());
        assert!(replaces("    if x:\n        def f(self):\n            pass\n").is_empty());
        // What a broken class holds cannot be told.
        assert!(replaces("    def f(self):\n        pass\n\n    x = = 1\n").is_empty());
    }

    #[test]
    fn a_class_of_a_file_this_front_end_cannot_decode_is_found() {
        assert_eq!(only(b"# coding: cp1252\nx = '\x80'\n\nclass A(C):\n    pass\n").0, ["C"]);
    }
}
