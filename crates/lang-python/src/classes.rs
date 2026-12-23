//! The classes of a tree's Python files, by what a test method one inherits can be told from.

use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::path::Path;

use tree_sitter::Node;

use crate::bases::{mentioned, Name, Tree};
use crate::imports::module_statements;
use crate::syntax::{below, dotted_name, fields, named, undecorated, Text};
use crate::{decode, tree_of};

/// A class definition of a tree's Python file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Class {
    /// Its file, by its path from the tree's top level.
    pub file: OsString,
    /// Its own name, without those of the classes around it.
    pub name: String,
    /// The classes it may inherit from directly, by their places in what [`classes`] gives, each once, in order.
    pub bases: Vec<usize>,
    /// The methods it surely runs in place of a base's: each its body defines outright, not under an `if` or the like,
    /// in a def that mentions no attribute of that name, as `super().test_get()` or `Base.test_get(self)` would.
    pub replaces: Vec<String>,
}

/// The classes that `files`, every Python file of one tree as (path from the tree's top level, its bytes), define at
/// any depth, those of a file together.
///
/// A base that the tree leaves no doubt of is that class alone: one written as a name, dotted or not, by a class of the
/// module itself, that leads there through imports with one reading each ([`Tree::told`]), as `C` after `from m import
/// C`. Any other base, as one computed, bound twice, or in a function, is told by names: it is every class of the tree
/// whose name its expression mentions, so that `C[T]` and `mixed(C)` have the base `C`, or that an import or
/// assignment brings a mentioned name from ([`Tree::names`]). That gives a base too many rather than one too few.
///
/// Never refuses a file: a byte its encoding or this front end cannot decode is read as U+FFFD, and of a file that does
/// not parse, the classes tree-sitter still makes out are given, one that holds an error with nothing in `replaces`.
pub fn classes(files: &[(OsString, Vec<u8>)]) -> Vec<Class> {
    let mut out = vec![];
    let mut tree = Tree::of(files);
    // The bases of each class of `out` as written, resolved once every module is read.
    let mut written: Vec<Vec<Base>> = vec![];
    for (path, source) in files {
        let decoded = decode::decode(source);
        let decodes = decoded.is_ok();
        let decoded = decoded.unwrap_or_else(|_| String::from_utf8_lossy(source));
        let Ok(parsed) = tree_of(&decoded) else { continue };
        let (root, text) = (parsed.root_node(), Text(&decoded));
        let at_top: HashSet<usize> = module_statements(root, text).iter().map(Node::id).collect();
        let mut numbers = HashMap::new();
        for node in below(root) {
            let Some(name) = node.child_by_field_name("name").filter(|_| node.kind() == "class_definition") else {
                continue;
            };
            numbers.insert(node.id(), out.len());
            let bases = fields(node, "superclasses").into_iter().flat_map(named);
            let of_module = at_top.contains(&node.id());
            let base = |base: Node| Base {
                name: dotted_name(base, text).filter(|_| of_module),
                mentions: mentioned(base, text),
            };
            written.push(bases.map(base).collect());
            let name = text.of(name).to_string();
            out.push(Class { file: path.clone(), name, bases: vec![], replaces: replaced(node, text) });
        }
        tree.add(Path::new(path), root, text, decodes && !root.has_error(), &numbers);
    }
    let mut by_name: HashMap<String, Vec<usize>> = HashMap::new();
    for (k, class) in out.iter().enumerate() {
        by_name.entry(class.name.clone()).or_default().push(k);
    }
    for (class, written) in out.iter_mut().zip(written) {
        let file = Path::new(&class.file);
        for base in written {
            match base.name.and_then(|name| tree.told(file, &name)) {
                Some(told) => class.bases.push(told),
                None => {
                    let names = tree.names(file, base.mentions);
                    class.bases.extend(names.iter().filter_map(|name| by_name.get(name)).flatten());
                }
            }
        }
        class.bases.sort_unstable();
        class.bases.dedup();
    }
    out
}

/// A base as a class's base list writes it.
struct Base {
    /// The name it is, where it is one and the class is a statement of the module itself.
    name: Option<Name>,
    /// Every name in it.
    mentions: Vec<Name>,
}

/// The methods the class definition `class` replaces, as [`Class::replaces`] says.
fn replaced(class: Node, text: Text) -> Vec<String> {
    let methods = fields(class, "body").into_iter().flat_map(named).map(undecorated);
    methods
        .filter(|def| def.kind() == "function_definition" && !class.has_error())
        .filter_map(|def| {
            let method = text.of(def.child_by_field_name("name")?);
            (!reads_attribute(def, method, text)).then(|| method.to_string())
        })
        .collect()
}

/// Whether `node` holds an attribute `<anything>.<name>`.
fn reads_attribute(node: Node, name: &str, text: Text) -> bool {
    let attributes = below(node).into_iter().filter(|n| n.kind() == "attribute");
    attributes.filter_map(|n| n.child_by_field_name("attribute")).any(|a| text.of(a) == name)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The classes of the tree of `files`, (path, source) each.
    fn of_tree(files: &[(&str, &str)]) -> Vec<Class> {
        let files: Vec<_> = files.iter().map(|(path, source)| (path.into(), source.as_bytes().to_vec())).collect();
        classes(&files)
    }

    /// The bases of the one class `A` of the tree of `files`, each as `<file>:<name>`, sorted.
    fn bases_of_a(files: &[(&str, &str)]) -> Vec<String> {
        let all = of_tree(files);
        let [a] = &all.iter().filter(|c| c.name == "A").collect::<Vec<_>>()[..] else { panic!("not one A: {all:?}") };
        let shown = |k: &usize| format!("{}:{}", all[*k].file.to_string_lossy(), all[*k].name);
        let mut out: Vec<String> = a.bases.iter().map(shown).collect();
        out.sort();
        out
    }

    #[test]
    fn a_base_is_found_however_it_is_written() {
        for written in ["C", "m.C", "C[T], D", "mixed(C)", "f().C", "\n    C,  # why\n"] {
            let source = format!("class C:\n    pass\n\n\nclass A({written}):\n    pass\n");
            assert_eq!(bases_of_a(&[("m.py", &source)]), ["m.py:C"], "{written}");
        }
        assert_eq!(bases_of_a(&[("m.py", "class C: pass\nclass A[T](C): pass\n")]), ["m.py:C"]);
        assert!(bases_of_a(&[("m.py", "class C: pass\nclass A: pass\n")]).is_empty());
    }

    /// Asserts that `A`, in a t/test_a.py of each source of `cases` beside `tree`, has the bases there.
    fn assert_bases(tree: &[(&str, &str)], cases: &[(&str, &[&str])]) {
        for (source, bases) in cases {
            assert_eq!(bases_of_a(&[tree, &[("t/test_a.py", source)]].concat()), *bases, "{source}");
        }
    }

    /// Two modules that each define a C, in a package that brings in the first under another name.
    const TWO: [(&str, &str); 3] =
        [("t/x.py", "class C: pass\n"), ("t/y.py", "class C: pass\n"), ("t/__init__.py", "from .x import C as D\n")];
    /// The bases that a base the tree leaves a doubt of has there.
    const BOTH: &[&str] = &["t/x.py:C", "t/y.py:C"];

    #[test]
    fn a_base_that_imports_lead_to_without_a_doubt_is_that_class_alone() {
        let (x, y) = (&["t/x.py:C"][..], &["t/y.py:C"][..]);
        assert_bases(
            &TWO,
            &[
                ("from t.x import C as B\nclass A(B): pass\n", x),
                ("from .x import C\nclass A(C): pass\n", x),
                ("import t.y\n@mark\nclass A(t.y.C): pass\n", y),
                ("import t.y as o\nclass A(o.C): pass\n", y),
                ("from t import y as o\nclass A(o.C): pass\n", y),
                ("from . import y\nclass A(y.C): pass\n", y),
                ("from t import D as B\nclass A(B): pass\n", x),
                ("from t.x import C\nclass S:\n    def f(self):\n        self.C = 1\nclass A(C): pass\n", x),
                ("class C: pass\nclass A(C): pass\n", &["t/test_a.py:C"]),
            ],
        );
    }

    #[test]
    fn a_base_whose_name_is_bound_twice_or_not_by_an_import_is_told_by_names() {
        let all = &["t/test_a.py:C", "t/x.py:C", "t/y.py:C"][..];
        assert_bases(
            &TWO,
            &[
                ("class A(C): pass\n", BOTH),
                ("from t.x import C as B\nclass A(B.made('m')): pass\n", BOTH),
                ("from t.x import C as B\nclass A(mixed(B)): pass\n", BOTH),
                ("from t.x import *\nclass A(C): pass\n", BOTH),
                ("from t.x import *\nC = deco(C)\nclass A(C): pass\n", BOTH),
                ("from t.x import *\nclass C(C): pass\nclass A(C): pass\n", all),
                ("@deco\nclass C: pass\nclass A(C): pass\n", all),
                ("from t.x import C\nC = deco(C)\nclass A(C): pass\n", BOTH),
                ("from t.x import C\ndel C\nclass A(C): pass\n", BOTH),
                ("import t.y as o\nB = o.C\nclass A(B): pass\n", BOTH),
                ("import t.x as o\no.C = made()\nclass A(o.C): pass\n", BOTH),
                ("def made():\n    class C: pass\n    return C\nC = made()\nclass A(C): pass\n", all),
                ("from t.x import C as B\nB = mixed(B, D)\nD = B\nclass A(B): pass\n", BOTH),
                ("from t.x import C\nclass A(C): pass\nx = = 1\n", BOTH),
            ],
        );
    }

    #[test]
    fn a_base_of_a_class_in_a_function_or_a_class_is_told_by_names() {
        for holder in ["def f():", "class T:"] {
            for (top, inner) in [
                ("", "from t.x import C as B"),
                ("", "import t.x as B"),
                ("from t.x import C as B", "from t.y import C as B"),
                ("from t.x import C as B", "x = 1"),
            ] {
                let base = if inner == "import t.x as B" { "B.C" } else { "B" };
                let source = format!("{top}\n{holder}\n    {inner}\n    class A({base}): pass\n");
                assert_bases(&TWO, &[(&source, BOTH)]);
            }
        }
        let nested = "from t.x import C\nclass T:\n    class C: pass\n    class A(C): pass\n";
        assert_bases(&TWO, &[(nested, &["t/test_a.py:C", "t/x.py:C", "t/y.py:C"])]);
    }

    #[test]
    fn a_base_whose_module_may_be_two_or_none_of_the_tree_is_told_by_names() {
        assert_bases(
            &TWO,
            &[
                ("from x import C as B\nclass A(B): pass\n", BOTH),
                ("from lib import C as B\nclass A(B): pass\n", BOTH),
                ("from ... import C as B\nclass A(B): pass\n", BOTH),
                ("try:\n    import t.x as o\nexcept E:\n    import y as o\nclass A(o.C): pass\n", BOTH),
                ("if F:\n    import t.x as o\nelse:\n    from t.r import o\nclass A(o.C): pass\n", BOTH),
            ],
        );
        // The x of the tree's top and the one beside the test file, which pytest finds first.
        let beside = [("x.py", "class C: pass\n"), ("t/x.py", "class C: pass\n")];
        assert_bases(&beside, &[("from x import C\nclass A(C): pass\n", &["t/x.py:C", "x.py:C"])]);
        // What the package binds hides its module of the name.
        let hidden = [TWO[0], TWO[1], ("t/__init__.py", "from . import y as x\n")];
        for source in ["from t import x\nclass A(x.C): pass\n", "import t.x\nclass A(t.x.C): pass\n"] {
            assert_bases(&hidden, &[(source, BOTH)]);
        }
    }

    #[test]
    fn a_base_told_by_names_goes_by_those_its_imports_bring_it_from_in_any_file() {
        let tree =
            [("t/x.py", "class C: pass\n"), ("t/r.py", "from t.x import C as D\n"), ("t/s.py", "class B: pass\n")];
        let c = &["t/x.py:C"][..];
        assert_bases(
            &tree,
            &[
                ("from t.r import *\nclass A(D): pass\n", c),
                ("def f():\n    from t.r import D as E\n    class A(E): pass\n", c),
                ("def f():\n    import t.r\n    class A(t.r.D): pass\n", c),
                ("def f():\n    from t import r as o\n    class A(o.D): pass\n", c),
            ],
        );
    }

    #[test]
    fn a_base_told_by_names_is_found_in_a_package_or_any_submodule_the_name_may_lead_to() {
        let tree = [
            ("t/__init__.py", "from .x import C as E\n"),
            ("t/x.py", "class C: pass\n"),
            ("t/r.py", "from t.x import C as D\n"),
            ("t/u/__init__.py", ""),
            ("t/u/v.py", "from t.x import C as F\n"),
        ];
        let c = &["t/x.py:C"][..];
        assert_bases(
            &tree,
            &[
                // `import t.u` binds t, whose own names and other submodules are reached by it too.
                ("import t.u\nclass A(t.E): pass\n", c),
                ("import t.u\nclass A(t.r.D): pass\n", c),
                ("import t as o\nimport t.r\nclass A(o.r.D): pass\n", c),
                ("import t as o\nimport t.u.v\nclass A(o.u.v.F): pass\n", c),
                ("from t import u\nimport t.u.v\nclass A(u.v.F): pass\n", c),
            ],
        );
    }

    #[test]
    fn a_method_is_replaced_only_by_a_def_that_surely_runs_in_its_place() {
        let replaces = |body: &str| of_tree(&[("m.py", &format!("class A(C):\n{body}"))]).remove(0).replaces;
        assert_eq!(replaces("    @mark\n    async def f(self):\n        self.g()\n"), ["f"]);
        assert!(replaces("    def f(self):\n        with x:\n            super().f()\n").is_empty());
        assert!(replaces("    def f(self):\n        C.f(self)\n").is_empty());
        assert!(replaces("    if x:\n        def f(self):\n            pass\n").is_empty());
        // What a broken class holds cannot be told.
        assert!(replaces("    def f(self):\n        pass\n\n    x = = 1\n").is_empty());
    }

    #[test]
    fn a_class_of_a_file_this_front_end_cannot_decode_is_found() {
        let source = b"# coding: cp1252\nx = '\x80'\n\nclass A(C):\n    pass\n\n\nclass C:\n    pass\n";
        let found = classes(&[("m.py".into(), source.to_vec())]);
        assert_eq!(
            found.iter().map(|c| (&c.name[..], &c.bases[..])).collect::<Vec<_>>(),
            [("A", &[1][..]), ("C", &[])]
        );
    }
}
