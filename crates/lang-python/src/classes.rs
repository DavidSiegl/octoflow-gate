//! The classes of a tree's Python files, by what a test method one inherits can be told from.

use std::collections::{HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::path::Path;

use tree_sitter::Node;

use crate::bases::{mentioned, Name, Tree};
use crate::binds::{binds, deleted, How};
use crate::imports::module_statements;
use crate::syntax::{below, decorated, dotted_name, fields, named, undecorated, Text};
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
    /// The methods the tree leaves no doubt of when they are called on it, its own and the inherited, each with the
    /// class whose def runs, by its place in what [`classes`] gives. Empty unless the class is what its name in its
    /// module is and it and every class it inherits from, at any depth, have only bases the tree leaves no doubt of. A
    /// method is left out when one of those classes binds its name by anything but one def of its body, as `f = g` or a
    /// def under an `if`, when any file assigns to an attribute of that name, as `C.f = g` or `self.f = g`, or when two
    /// of them define it and neither inherits from the other. Not seen: a name set by a call, as `setattr(C, "f", g)`.
    pub runs: HashMap<String, usize>,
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
    // What each class of `out` binds in its body.
    let mut bound: Vec<HashMap<String, Binding>> = vec![];
    for (path, source) in files {
        let decoded = decode::decode(source);
        let decodes = decoded.is_ok();
        let decoded = decoded.unwrap_or_else(|_| String::from_utf8_lossy(source));
        let Ok(parsed) = tree_of(&decoded) else { continue };
        let (root, text) = (parsed.root_node(), Text(&decoded));
        let mut numbers = HashMap::new();
        for definition in definitions(path, root, text) {
            numbers.insert(definition.node, out.len());
            out.push(definition.class);
            written.push(definition.bases);
            bound.push(definition.bound);
        }
        tree.add(Path::new(path), root, text, decodes && !root.has_error(), &numbers);
    }
    let mut by_name: HashMap<String, Vec<usize>> = HashMap::new();
    for (k, class) in out.iter().enumerate() {
        by_name.entry(class.name.clone()).or_default().push(k);
    }
    // Whether each class of `out` is what its name in its module is, all of its bases being told.
    let mut settled = vec![];
    for (k, (class, written)) in out.iter_mut().zip(written).enumerate() {
        let file = Path::new(&class.file);
        let (bases, all_told) = resolved(&tree, file, written, &by_name);
        class.bases = bases;
        settled.push(all_told && tree.told(file, std::slice::from_ref(&class.name)) == Some(k));
    }
    for k in 0..out.len() {
        let line = line_of(&out, k);
        if line.iter().all(|&class| settled[class]) {
            out[k].runs = runs(&out, &line, &bound);
            out[k].runs.retain(|method, _| !tree.sets_attribute(method));
        }
    }
    out
}

/// A class definition of one file, before its bases are resolved.
struct Definition {
    /// The id of its node.
    node: usize,
    /// The class, its `bases` and `runs` still empty.
    class: Class,
    /// Its bases as written.
    bases: Vec<Base>,
    /// What its body binds, as [`bound_in`] gives it.
    bound: HashMap<String, Binding>,
}

/// The class definitions of the file at `path`, whose tree is `root`, at any depth, in the order they are written.
fn definitions(path: &OsStr, root: Node, text: Text) -> Vec<Definition> {
    let at_top: HashSet<usize> = module_statements(root, text).iter().map(Node::id).collect();
    let definition = |node: Node| {
        let name = node.child_by_field_name("name").filter(|_| node.kind() == "class_definition")?;
        let name = text.of(name).to_string();
        let of_module = at_top.contains(&node.id());
        let base =
            |base: Node| Base { name: dotted_name(base, text).filter(|_| of_module), mentions: mentioned(base, text) };
        let replaces = replaced(node, text);
        Some(Definition {
            node: node.id(),
            class: Class { file: path.to_os_string(), name, bases: vec![], replaces, runs: HashMap::new() },
            bases: fields(node, "superclasses").into_iter().flat_map(named).map(base).collect(),
            bound: bound_in(node, text),
        })
    };
    below(root).into_iter().filter_map(definition).collect()
}

/// [`Class::bases`] of a class of the file at `file` whose base list is `written`, and whether `tree`, every module of
/// it read, leaves no doubt of any of them. `by_name` gives the places of the classes of each name.
fn resolved(tree: &Tree, file: &Path, written: Vec<Base>, by_name: &HashMap<String, Vec<usize>>) -> (Vec<usize>, bool) {
    let (mut bases, mut all_told) = (vec![], true);
    for base in written {
        match base.name.and_then(|name| tree.told(file, &name)) {
            Some(told) => bases.push(told),
            None => {
                all_told = false;
                let names = tree.names(file, base.mentions);
                bases.extend(names.iter().filter_map(|name| by_name.get(name)).flatten());
            }
        }
    }
    bases.sort_unstable();
    bases.dedup();
    (bases, all_told)
}

/// The class of `classes` at `class` and every one it may inherit from, at any depth, by their places.
fn line_of(classes: &[Class], class: usize) -> HashSet<usize> {
    let mut line = HashSet::from([class]);
    let mut todo = vec![class];
    while let Some(class) = todo.pop() {
        todo.extend(classes[class].bases.iter().filter(|base| line.insert(**base)));
    }
    line
}

/// [`Class::runs`] of the class whose [`line_of`] is `line`, every base in it told, by what each class of `classes`
/// binds in its body (`bound`), whatever is assigned to their attributes elsewhere.
fn runs(classes: &[Class], line: &HashSet<usize>, bound: &[HashMap<String, Binding>]) -> HashMap<String, usize> {
    // The classes that define each method, None for one bound otherwise too.
    let mut definers: HashMap<&str, Option<Vec<usize>>> = HashMap::new();
    for &class in line {
        for (name, binding) in &bound[class] {
            let of_name = definers.entry(name).or_insert(Some(vec![]));
            match (binding, of_name.as_mut()) {
                (Binding::OneDef, Some(of_name)) => of_name.push(class),
                _ => *of_name = None,
            }
        }
    }
    let mut out = HashMap::new();
    for (name, definers) in definers {
        // Python looks a method up in a class before those it inherits from.
        let first = match &definers.unwrap_or_default()[..] {
            [only] => Some(*only),
            several => several.iter().copied().find(|&class| {
                let line = line_of(classes, class);
                several.iter().all(|other| line.contains(other))
            }),
        };
        out.extend(first.map(|class| (name.to_string(), class)));
    }
    out
}

/// How a class's body binds a name.
#[derive(Clone, Copy)]
enum Binding {
    /// By one def that is a statement of the body itself, and nothing else.
    OneDef,
    /// Any other way, or more than once.
    Otherwise,
}

/// Every name that something in the body of the class definition `class` binds, at any depth: a name of a method's own
/// scope counts too.
fn bound_in(class: Node, text: Text) -> HashMap<String, Binding> {
    let mut out = HashMap::new();
    let Some(body) = class.child_by_field_name("body") else { return out };
    for node in below(body) {
        let is_method = node.kind() == "function_definition" && decorated(node).parent() == Some(body);
        let names = binds(node, text).into_iter().map(|bound| (bound.name, is_method && bound.how == How::Name));
        for (name, by_def) in names.chain(deleted(node, text).into_iter().map(|name| (name, false))) {
            let once = if by_def { Binding::OneDef } else { Binding::Otherwise };
            out.entry(name.to_string()).and_modify(|binding| *binding = Binding::Otherwise).or_insert(once);
        }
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

    /// The class whose `f` the one class `A` of the tree of a t/base.py, whose `C` defines f and `D` and `E(C)` do too,
    /// and a t/test_a.py of `source` surely runs, by its name; None where there is a doubt.
    fn runs_f_of(source: &str) -> Option<String> {
        let f = "    def f(self): pass\n";
        let base = format!("class C:\n{f}class D:\n{f}class E(C):\n{f}class P: pass\n");
        let all = of_tree(&[("t/base.py", &base), ("t/test_a.py", source)]);
        let a = all.iter().find(|c| c.name == "A").unwrap();
        a.runs.get("f").map(|k| all[*k].name.clone())
    }

    #[test]
    fn a_class_runs_the_def_the_tree_leaves_no_doubt_of() {
        for (source, class) in [
            ("from t.base import C\nclass A(C): pass\n", "C"),
            ("from t.base import C as B, P\nclass M(B): pass\nclass A(P, M):\n    def g(self): pass\n", "C"),
            ("from t.base import C\nclass A(C):\n    @mark\n    def f(self): super().f()\n", "A"),
            ("from t.base import C, E\nclass M(C): pass\nclass A(M, E): pass\n", "E"),
        ] {
            assert_eq!(runs_f_of(source).as_deref(), Some(class), "{source}");
        }
    }

    #[test]
    fn a_class_surely_runs_no_method_that_something_else_may_give_it() {
        let import = "from t.base import C, D\n";
        for rest in [
            "class A(C):\n    f = slow\n",
            "class A(C):\n    f, g = slow, 1\n",
            "class A(C):\n    from t.base import f\n",
            "class A(C):\n    if x:\n        def f(self): pass\n",
            "class A(C):\n    def f(self): pass\n    f = slow(f)\n",
            "class A(C):\n    def setup_method(self):\n        self.f = slow\n",
            "class M(C):\n    f = slow\nclass A(M): pass\n",
            "class A(C): pass\nA.f = slow\n",
            "class A(C): pass\nA = made(A)\n",
            "@deco\nclass A(C): pass\n",
            "class A(D, C): pass\n",
            "class A(C, metaclass=M): pass\n",
            "from lib import B\nclass A(C, B): pass\n",
            "from lib import B\nclass M(B): pass\nclass A(C, M): pass\n",
            "class A(C, made()): pass\n",
            "def made():\n    class A(C): pass\n    return A\n",
        ] {
            assert_eq!(runs_f_of(&format!("{import}{rest}")), None, "{rest}");
        }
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
