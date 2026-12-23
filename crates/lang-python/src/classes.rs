//! The classes of a tree's Python files, by what a test method one inherits can be told from.

use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use tree_sitter::Node;

use crate::imports::{module_statements, Imported, Resolver};
use crate::syntax::{assigned, dotted_name, fields, named, undecorated, Text};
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
/// A class's bases are what each name in its base list leads to, so that one is found however it is written: `C`,
/// `m.C`, `C[T]` and `mixed(C)` all have the base `C`. A name leads to the class its module defines by it, or on
/// through what binds it there: an import, under another name or not, of a module of the tree and what that binds in
/// turn, or an assignment, to each name on its right side. One bound in several places, as in a `try` and its
/// `except`, leads to what each of them does. Where the tree does not tell what a name is, as for one of a module
/// it lacks or one bound in a function, the bases are all the tree's classes of that name, for an imported one of the
/// name it has where it comes from: rather a base too many than one too few.
///
/// Never refuses a file: a byte its encoding or this front end cannot decode is read as U+FFFD, and of a file that does
/// not parse, the classes tree-sitter still makes out are given, one that holds an error with nothing in `replaces`.
pub fn classes(files: &[(OsString, Vec<u8>)]) -> Vec<Class> {
    let present: HashSet<&Path> = files.iter().map(|(path, _)| Path::new(path)).collect();
    let mut out = vec![];
    // The names each class of `out` mentions in its base list, resolved once every module is read.
    let mut written: Vec<Vec<Name>> = vec![];
    let mut tree = Tree::default();
    for (path, source) in files {
        let decoded = decode::decode(source).unwrap_or_else(|_| String::from_utf8_lossy(source));
        let Ok(parsed) = tree_of(&decoded) else { continue };
        let (root, text) = (parsed.root_node(), Text(&decoded));
        let statements = module_statements(root, text);
        let mut module = Module {
            imported: Imported::by(&statements, text, &Resolver { present: &present, file: Path::new(path) }),
            ..Module::default()
        };
        for (left, right) in statements.iter().filter_map(|s| assigned(s.named_child(0)?)) {
            if left.kind() == "identifier" {
                module.assigned.entry(text.of(left).to_string()).or_default().extend(mentioned(right, text));
            }
        }
        let at_top: HashSet<usize> = statements.iter().map(|s| undecorated(*s).id()).collect();
        for node in below(root) {
            let Some(name) = node.child_by_field_name("name").filter(|_| node.kind() == "class_definition") else {
                continue;
            };
            let name = text.of(name).to_string();
            tree.by_name.entry(name.clone()).or_default().push(out.len());
            if at_top.contains(&node.id()) {
                module.classes.entry(name.clone()).or_default().push(out.len());
            }
            written.push(fields(node, "superclasses").into_iter().flat_map(|list| mentioned(list, text)).collect());
            out.push(Class { file: path.clone(), name, bases: vec![], replaces: replaced(node, text) });
        }
        tree.modules.insert(path.into(), module);
    }
    for (class, names) in out.iter_mut().zip(written) {
        let file = Path::new(&class.file);
        class.bases = names.into_iter().flat_map(|name| tree.classes_of(file, name)).collect();
        class.bases.sort_unstable();
        class.bases.dedup();
    }
    out
}

/// A name as code writes it, by its parts, never none: [`m`, `C`] for `m.C`.
type Name = Vec<String>;

/// What a module's own statements bind, those [`module_statements`] gives.
#[derive(Default)]
struct Module {
    /// The classes it defines by each name, by their places in what [`classes`] gives.
    classes: HashMap<String, Vec<usize>>,
    /// The names on the right side of each name's assignments.
    assigned: HashMap<String, Vec<Name>>,
    imported: Imported,
}

/// What the names in a tree's modules are looked up in.
#[derive(Default)]
struct Tree {
    /// By the module's file.
    modules: HashMap<PathBuf, Module>,
    /// Every class of the tree of each name, at any depth, by their places in what [`classes`] gives.
    by_name: HashMap<String, Vec<usize>>,
}

impl Tree {
    /// The classes `name`, as the module at `file` writes it, may be, as [`classes`] says of a base.
    fn classes_of(&self, file: &Path, name: Name) -> Vec<usize> {
        let named_as = |name: &Name| name.last().and_then(|own| self.by_name.get(own)).into_iter().flatten();
        let mut out = vec![];
        // Names a `*` import may have brought, and did not from the module it reads.
        let mut missed = vec![];
        let mut todo = vec![Lead { module: Some(file.to_path_buf()), name, by_star: false }];
        // Bindings can lead round in a circle. None makes a name longer than the code writes one, so the circle closes.
        let mut seen = HashSet::new();
        while let Some(lead) = todo.pop() {
            if !seen.insert((lead.module.clone(), lead.name.clone())) {
                continue;
            }
            let module = lead.module.and_then(|file| Some((self.modules.get(&file)?, file)));
            let (defined, leads) = module.map(|(module, file)| module.binding(&file, &lead.name)).unwrap_or_default();
            match (defined.is_empty() && leads.is_empty(), lead.by_star) {
                (true, true) => missed.push(lead.name),
                (true, false) => out.extend(named_as(&lead.name)),
                (false, _) => out.extend(defined),
            }
            todo.extend(leads);
        }
        if out.is_empty() {
            out.extend(missed.iter().flat_map(named_as));
        }
        out
    }
}

/// Where a binding says to look a name up next.
struct Lead {
    /// The file of the module to look in; None for one the tree lacks.
    module: Option<PathBuf>,
    /// The name there.
    name: Name,
    /// Whether a `*` import leads there, which does not say that the module has the name.
    by_star: bool,
}

impl Module {
    /// What `name` is in this module, the one at `file`: the classes defined by it, and where else its bindings lead.
    /// Neither where they do not tell, as for an attribute of a class or of what an assignment binds.
    fn binding(&self, file: &Path, name: &[String]) -> (&[usize], Vec<Lead>) {
        let Some((first, rest)) = name.split_first() else { return (&[], vec![]) };
        let lead =
            |module: Option<&Path>, name: Name| Lead { module: module.map(Path::to_path_buf), name, by_star: false };
        // An attribute of a module is that module's name: of `pkg.sub` rather than `pkg` where both are imported.
        let within = |prefix: &Name| name.strip_prefix(&prefix[..]).filter(|rest| !rest.is_empty());
        let modules = self.imported.modules.iter().filter_map(|(prefix, module)| Some((module, within(prefix)?)));
        let modules: Vec<(&PathBuf, &[String])> = modules.collect();
        if let Some(shortest) = modules.iter().map(|(_, rest)| rest.len()).min() {
            let deepest = modules.into_iter().filter(|(_, rest)| rest.len() == shortest);
            return (&[], deepest.map(|(module, rest)| lead(Some(module), rest.to_vec())).collect());
        }
        let taken = self.imported.taken.iter().filter(|taken| taken.bound == *first);
        let mut leads: Vec<Lead> = taken
            .map(|taken| lead(taken.module.as_deref(), [std::slice::from_ref(&taken.name), rest].concat()))
            .collect();
        let mut defined: &[usize] = &[];
        if rest.is_empty() {
            defined = self.classes.get(first).map_or(&[], |classes| &classes[..]);
            let assigned = self.assigned.get(first).into_iter().flatten();
            leads.extend(assigned.map(|name| lead(Some(file), name.clone())));
        }
        if defined.is_empty() && leads.is_empty() {
            let stars = self.imported.stars.iter();
            leads.extend(stars.map(|module| Lead { by_star: true, ..lead(Some(module), name.to_vec()) }));
        }
        (defined, leads)
    }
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

/// Each name in `node`, a dotted one whole; of an attribute of any other expression, as `f().C`, the attribute's own.
fn mentioned(node: Node, text: Text) -> Vec<Name> {
    let mut out = vec![];
    let mut todo = vec![node];
    while let Some(node) = todo.pop() {
        match dotted_name(node, text) {
            Some(name) => out.push(name),
            None => todo.extend(named(node)),
        }
    }
    out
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

    #[test]
    fn a_base_is_the_class_its_module_binds_the_name_to() {
        // Two modules define a C, and t/__init__.py brings in one of them.
        let tree =
            [("t/x.py", "class C: pass\n"), ("t/y.py", "class C: pass\n"), ("t/__init__.py", "from .x import C\n")];
        for (source, bases) in [
            ("from t.x import C as B\nclass A(B): pass\n", &["t/x.py:C"][..]),
            ("from .x import C as B\nclass A(B): pass\n", &["t/x.py:C"]),
            ("import t.x\nclass A(t.x.C): pass\n", &["t/x.py:C"]),
            ("import t.x as o\nclass A(o.C): pass\n", &["t/x.py:C"]),
            ("from t import y as o\nclass A(o.C): pass\n", &["t/y.py:C"]),
            ("from t import C as B\nclass A(B): pass\n", &["t/x.py:C"]),
            ("import t\nclass A(t.C): pass\n", &["t/x.py:C"]),
            ("from t.y import *\nclass A(C): pass\n", &["t/y.py:C"]),
            ("from t.x import C\nB = mixed(C)\nclass A(B): pass\n", &["t/x.py:C"]),
            ("import t.y as o\nB = o.C\nclass A(B): pass\n", &["t/y.py:C"]),
            (
                "try:\n    from t.x import C\nexcept E:\n    from t.y import C\nclass A(C): pass\n",
                &["t/x.py:C", "t/y.py:C"],
            ),
            ("class C: pass\nclass A(C): pass\n", &["t/test_a.py:C"]),
            // A circle of names ends.
            ("from t.x import C as B\nB = mixed(B, D)\nD = B\nclass A(B): pass\n", &["t/x.py:C"]),
        ] {
            assert_eq!(bases_of_a(&[&tree[..], &[("t/test_a.py", source)]].concat()), bases, "{source}");
        }
    }

    #[test]
    fn a_base_the_tree_does_not_tell_is_every_class_of_the_name_it_has_where_it_comes_from() {
        let tree = [("t/x.py", "class C: pass\n"), ("t/y.py", "class C: pass\n"), ("t/z.py", "class B: pass\n")];
        for source in [
            "class A(C): pass\n",
            "from x import C as B\nclass A(B): pass\n",
            "import x as o\nclass A(o.C): pass\n",
            "from t.z import C as B\nclass A(B): pass\n",
            "from t.z import *\nclass A(C): pass\n",
            "def f():\n    from t.x import C\n    class A(C): pass\n",
        ] {
            let bases = bases_of_a(&[&tree[..], &[("t/test_a.py", source)]].concat());
            assert_eq!(bases, ["t/x.py:C", "t/y.py:C"], "{source}");
        }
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
