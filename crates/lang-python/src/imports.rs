//! The imports between a tree's Python files: each `import` and `from … import` resolved to the file of the tree that
//! Python would load for it.

use std::collections::HashSet;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use model::{Import, ImportGraph};
use tree_sitter::Node;

use crate::syntax::{end_line, fields, line, named, Text};
use crate::STATEMENT_HOLDERS;

/// The directories, from the tree's top level, that an absolute import is looked up from, in order: the top, then
/// `src`, the two layouts a project's own packages take.
const ROOTS: [&str; 2] = ["", "src"];

/// The imports between `files`, each Python file of one tree as (path from the tree's top level, its bytes): every
/// file of `files` keyed, with the imports it makes of the others.
///
/// An absolute import names a module under one of [`ROOTS`], `a.b` being `a/b.py` or `a/b/__init__.py`, the first
/// root that holds one; `import a.b.c` is of the deepest of `a.b.c`, `a.b` and `a` there is a file of. A relative
/// one is read from the importing file's directory, one level up for each dot after the first. `from m import n` is of
/// the submodule `m.n` where there is a file of it, else of `m`. An import that names no file of the tree is a third
/// party's or the standard library's, and none.
///
/// An import inside a function is [`Import::deferred`]; one in the body of `if TYPE_CHECKING:` (or
/// `typing.TYPE_CHECKING`) is none, as it never runs. A file that cannot be decoded, or does not parse as Python, makes
/// no imports.
pub fn imports(files: &[(OsString, Vec<u8>)]) -> ImportGraph {
    let present: HashSet<&Path> = files.iter().map(|(path, _)| Path::new(path)).collect();
    let mut out = ImportGraph::new();
    for (path, source) in files {
        let found = crate::decode::decode(source)
            .ok()
            .and_then(|text| crate::parse(&text).ok().map(|tree| (tree, text)))
            .map(|(tree, text)| {
                let mut found = vec![];
                let resolver = Resolver { present: &present, file: Path::new(path) };
                collect(tree.root_node(), Text(&text), &resolver, false, &mut found);
                found
            });
        out.insert(path.clone(), found.unwrap_or_default());
    }
    out
}

/// What an import is resolved against: the tree's Python files, and the importing one.
pub(crate) struct Resolver<'a> {
    /// Every Python file of the tree, by its path from the tree's top level.
    pub present: &'a HashSet<&'a Path>,
    pub file: &'a Path,
}

impl Resolver<'_> {
    /// The file of the module `segments` names below `dir`: `dir/a/b.py` or `dir/a/b/__init__.py` for `a.b`, and the
    /// package `dir/__init__.py` for none. None where the tree holds neither, or for the importing file itself.
    fn module(&self, dir: &Path, segments: &[&str]) -> Option<PathBuf> {
        let mut package = dir.to_path_buf();
        package.extend(segments);
        let as_file = (!segments.is_empty()).then(|| package.with_extension("py"));
        as_file
            .into_iter()
            .chain([package.join("__init__.py")])
            .find(|candidate| self.present.contains(candidate.as_path()) && candidate != self.file)
    }

    /// The file of the deepest of `dotted` (`a.b.c`) and its prefixes there is one of, looked up from each of
    /// [`ROOTS`] in turn.
    pub fn absolute(&self, dotted: &str) -> Option<PathBuf> {
        let segments: Vec<&str> = dotted.split('.').collect();
        let deepest =
            |root: &&str| (1..=segments.len()).rev().find_map(|n| self.module(Path::new(root), &segments[..n]));
        ROOTS.iter().find_map(deepest)
    }

    /// The file of the module `dotted` (`a.b.c`) names, whole, looked up from each of [`ROOTS`] in turn.
    pub fn whole(&self, dotted: &str) -> Option<PathBuf> {
        let segments: Vec<&str> = dotted.split('.').collect();
        ROOTS.iter().find_map(|root| self.module(Path::new(root), &segments))
    }

    /// The file a `from m import …` statement `node` takes `name` from: that of the submodule `m.name` where there is
    /// one, else that of `m`; that of `m` for no name, as for a `*`.
    pub fn imported_from(&self, node: Node, name: Option<&str>, text: Text) -> Option<PathBuf> {
        let module = node.child_by_field_name("module_name")?;
        // Where the module is looked up from, and its own segments: a relative import's after its dots.
        let (dirs, dotted): (Vec<PathBuf>, &str) = if module.kind() == "relative_import" {
            let written = text.of(module);
            let dots = written.len() - written.trim_start_matches('.').len();
            (self.relative_dir(dots).into_iter().collect(), written[dots..].trim())
        } else {
            (ROOTS.iter().map(PathBuf::from).collect(), text.of(module))
        };
        let segments: Vec<&str> = dotted.split('.').filter(|s| !s.is_empty()).collect();
        let submodule = |dir: &PathBuf| self.module(dir, &[&segments[..], &[name?]].concat());
        dirs.iter().find_map(|dir| submodule(dir).or_else(|| self.module(dir, &segments)))
    }

    /// The directory a relative import of `dots` dots (`.` is one) starts from: the importing file's own, one level up
    /// for each dot after the first. None where it would rise above the tree's top.
    fn relative_dir(&self, dots: usize) -> Option<PathBuf> {
        let mut dir = self.file.parent()?.to_path_buf();
        for _ in 1..dots {
            if dir.as_os_str().is_empty() {
                return None;
            }
            dir = dir.parent()?.to_path_buf();
        }
        Some(dir)
    }
}

/// Appends to `out` the imports in `node` and below, as [`imports`] says, `deferred` when `node` lies in a function.
fn collect(node: Node, text: Text, resolver: &Resolver, deferred: bool, out: &mut Vec<Import>) {
    match node.kind() {
        "import_statement" => {
            for name in fields(node, "name") {
                let dotted = name.child_by_field_name("name").unwrap_or(name);
                if let Some(module) = resolver.absolute(text.of(dotted)) {
                    let statement = line(node)..=end_line(node);
                    out.push(Import { module: module.into(), line: line(name), statement, deferred });
                }
            }
            return;
        }
        "import_from_statement" => {
            from_import(node, text, resolver, deferred, out);
            return;
        }
        "function_definition" | "lambda" => {
            for child in named(node) {
                collect(child, text, resolver, true, out);
            }
            return;
        }
        "if_statement" if type_checking(node, text) => {
            // Only the body never runs; an `else:` or `elif` beside it does.
            for child in fields(node, "alternative") {
                collect(child, text, resolver, deferred, out);
            }
            return;
        }
        _ => {}
    }
    for child in named(node) {
        collect(child, text, resolver, deferred, out);
    }
}

/// Appends to `out` the imports of `from … import …` statement `node`.
fn from_import(node: Node, text: Text, resolver: &Resolver, deferred: bool, out: &mut Vec<Import>) {
    let names = fields(node, "name");
    let named_ones: Vec<(Option<&str>, u32)> = if names.is_empty() {
        vec![(None, line(node))]
    } else {
        names.iter().map(|n| (Some(text.of(n.child_by_field_name("name").unwrap_or(*n))), line(*n))).collect()
    };
    for (name, at) in named_ones {
        if let Some(module) = resolver.imported_from(node, name, text) {
            out.push(Import { module: module.into(), line: at, statement: line(node)..=end_line(node), deferred });
        }
    }
}

/// Each statement that runs as the module `root` is loaded, in no set order: those at its top and in the statements
/// there that hold others, but for the body of an `if TYPE_CHECKING:`. A def and a class are one each.
pub(crate) fn module_statements<'t>(root: Node<'t>, text: Text) -> Vec<Node<'t>> {
    let mut out = vec![];
    let mut todo = vec![root];
    while let Some(node) = todo.pop() {
        for child in named(node) {
            match child.kind() {
                "if_statement" if type_checking(child, text) => todo.extend(fields(child, "alternative")),
                kind if STATEMENT_HOLDERS.contains(&kind) => todo.push(child),
                _ => out.push(child),
            }
        }
    }
    out
}

/// What the import statements of a module bring into it.
#[derive(Default)]
pub(crate) struct Imported {
    /// The names those bind that are of a module of the tree, or relative.
    pub names: Vec<String>,
    /// Each dotted name by which the module's code then reaches a module of the tree, by its parts, with that
    /// module's file: `render` after `from . import render`, `pkg` and `pkg.render` after `import pkg.render`.
    pub modules: Vec<(Vec<String>, PathBuf)>,
    /// The file of each module of the tree a `*` reads.
    pub stars: Vec<PathBuf>,
    /// Each name a `from … import …` binds.
    pub taken: Vec<Taken>,
}

impl Imported {
    /// What the import statements among `statements`, a module's, bring into it, `resolver` being for its file.
    pub fn by(statements: &[Node], text: Text, resolver: &Resolver) -> Imported {
        let mut out = Imported::default();
        for statement in statements {
            match statement.kind() {
                "import_statement" => out.add_import(*statement, text, resolver),
                "import_from_statement" => out.add_from_import(*statement, text, resolver),
                _ => {}
            }
        }
        out
    }

    /// Adds what the `import …` statement `statement` brings in.
    fn add_import(&mut self, statement: Node, text: Text, resolver: &Resolver) {
        for name in fields(statement, "name") {
            let (dotted, bound) = (imported_name(name, text), bound_by_import(name, text));
            self.names.extend(resolver.absolute(dotted).map(|_| bound.clone()));
            if name.child_by_field_name("alias").is_some() {
                self.modules.extend(resolver.whole(dotted).map(|m| (vec![bound], m)));
                continue;
            }
            let ends = dotted.match_indices('.').map(|(end, _)| end).chain([dotted.len()]);
            for prefix in ends.map(|end| &dotted[..end]) {
                let parts = prefix.split('.').map(String::from).collect();
                self.modules.extend(resolver.whole(prefix).map(|m| (parts, m)));
            }
        }
    }

    /// Adds what the `from … import …` statement `statement` brings in.
    fn add_from_import(&mut self, statement: Node, text: Text, resolver: &Resolver) {
        let module = resolver.imported_from(statement, None, text);
        let relative = statement.child_by_field_name("module_name").is_some_and(|m| m.kind() == "relative_import");
        let names = fields(statement, "name");
        for name in &names {
            let written = imported_name(*name, text);
            let from = resolver.imported_from(statement, Some(written), text);
            let bound = bound_by_import(*name, text);
            self.taken.push(Taken { bound: bound.clone(), module: module.clone(), name: written.to_string() });
            self.names.extend((relative || from.is_some()).then(|| bound.clone()));
            // Any other file than the module's own is its submodule of that name.
            self.modules.extend(from.filter(|from| Some(from) != module.as_ref()).map(|from| (vec![bound], from)));
        }
        self.stars.extend(module.filter(|_| names.is_empty()));
    }
}

/// A name a `from … import …` binds, as `Base` in `from m import C as Base`.
pub(crate) struct Taken {
    pub bound: String,
    /// The file of the module `m`; None for one the tree lacks.
    pub module: Option<PathBuf>,
    /// The name of what is bound in `m`: `C`.
    pub name: String,
}

/// What an import statement's imported name `name` (its field `name`) is called where it comes from, dotted or not.
fn imported_name<'t>(name: Node, text: Text<'t>) -> &'t str {
    text.of(name.child_by_field_name("name").unwrap_or(name))
}

/// The name an import statement's imported name `name` (an `import` or `from … import` statement's field `name`)
/// binds: its `as` name, else the first part of its dotted name.
fn bound_by_import(name: Node, text: Text) -> String {
    let written = match name.child_by_field_name("alias") {
        Some(alias) => text.of(alias),
        None => imported_name(name, text),
    };
    written.split('.').next().unwrap_or(written).to_string()
}

/// Whether `if_statement` `node` tests `TYPE_CHECKING` or `typing.TYPE_CHECKING`, alone.
pub(crate) fn type_checking(node: Node, text: Text) -> bool {
    node.child_by_field_name("condition")
        .is_some_and(|c| matches!(text.of(c), "TYPE_CHECKING" | "typing.TYPE_CHECKING"))
}
