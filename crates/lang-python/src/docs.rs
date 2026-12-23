//! What a Python file holds that docs name and are: its definitions and re-exports, by their qualified names, and its
//! docstrings.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::slice;

use model::{dedented, follow_takes, Definition, Doc, ModuleNames, NameParts, Take};
use tree_sitter::Node;

use crate::binds::{binds, deleted, stored};
use crate::imports::{type_checking, Resolver};
use crate::syntax::{children, declaration, digest_leaving_out, fields, line, named, Text};
use crate::{decode, docstring, parse, STATEMENT_HOLDERS};

/// The functions, methods and classes the Python source `source`, the file at `path` from the tree's top level,
/// defines, in the order they start: each def and class no def holds, at module level, in a class at any depth or
/// under a module-level statement such as an `if`. A name's parts are the module's, the directories of `path` and its
/// stem, an `__init__` left out, then the classes holding it: `["pkg", "report", "Report", "markdown"]` for a method
/// of pkg/report.py. A definition's body leaves out the docstrings in it, its own and those of the defs and classes
/// it holds, concatenated ones too. None where `source` cannot be read as Python ([`crate::read`]).
pub fn definitions(path: &Path, source: &[u8]) -> Vec<Definition> {
    let Ok(decoded) = decode::decode(source) else { return vec![] };
    let Ok(tree) = parse(&decoded) else { return vec![] };
    let text = Text(&decoded);
    let undocumented = |code: &[Node]| digest_leaving_out(code, text, &|n| docstring(n, text));
    let mut out: Vec<(usize, Definition)> = vec![];
    let mut todo = vec![(tree.root_node(), module_path(path))];
    while let Some((node, holders)) = todo.pop() {
        for child in named(node) {
            let own = child.child_by_field_name("name").map(|n| text.of(n).to_string());
            match (child.kind(), own) {
                ("function_definition", Some(own)) => {
                    let name = [holders.clone(), vec![own]].concat();
                    let body = undocumented(&declaration(child));
                    out.push((child.start_byte(), Definition { name, body }));
                }
                ("class_definition", Some(own)) => {
                    let name = [holders.clone(), vec![own]].concat();
                    let own = child.child_by_field_name("name").map(|n| n.id());
                    let unnamed: Vec<Node> = children(child).into_iter().filter(|c| Some(c.id()) != own).collect();
                    let body = undocumented(&unnamed);
                    out.push((child.start_byte(), Definition { name: name.clone(), body }));
                    todo.extend(child.child_by_field_name("body").map(|b| (b, name)));
                }
                (kind, _) if STATEMENT_HOLDERS.contains(&kind) => todo.push((child, holders.clone())),
                _ => {}
            }
        }
    }
    out.sort_by_key(|(start, _)| *start);
    out.into_iter().map(|(_, d)| d).collect()
}

/// The names the modules of `files`, each Python file of one tree as (path from the tree's top level, its bytes), bind
/// at module level without defining them, so that code reaches them by the module's path: outside every def and class,
/// under a module-level statement such as an `if` or a `try` too, but not in the body of an `if TYPE_CHECKING:`, which
/// never runs. A name's parts are the module's, as [`definitions`] names them, then those within it.
///
/// Each `import` and `from … import` of a module of the tree, found as [`crate::imports`] finds one, binds its `as`
/// name, the first part of a dotted `import a.b`, or the name a `from … import` brings in, whether or not the module
/// has it, as `["pkg", "report", "markdown"]` for `from .render import markdown` in pkg/report.py. So does a relative
/// one of a module the tree lacks, as a compiled one, since it can never be a library's. One of anything else, as of a
/// library, binds none.
///
/// A `from m import *` binds what the module `m` of the tree defines or itself binds here, a class with its methods:
/// the names its `__all__` lists; without one, those that open with no `_`; and every one where `__all__` is not one
/// list or tuple of plain strings that nothing in the module changes. Of a module the tree lacks it binds none.
///
/// An assignment to one name binds it when its right side is a name of the tree, dotted or not: one the file defines
/// or binds, or one that a module of the tree the file imports has, as `markdown = render.markdown` beside `from .
/// import render`. Any other, as of a call, a literal or an attribute of a library, binds none.
///
/// A file that cannot be read as Python ([`crate::read`]) has no names.
pub fn re_exports(files: &[(OsString, Vec<u8>)]) -> BTreeSet<NameParts> {
    let present: HashSet<&Path> = files.iter().map(|(path, _)| Path::new(path)).collect();
    let mut modules: BTreeMap<PathBuf, ModuleNames> = BTreeMap::new();
    // Each `*` import, as (the module it reads, the one it stands in).
    let mut stars: Vec<(PathBuf, PathBuf)> = vec![];
    // Each module that has an `__all__`, with the names it lists; None where they cannot be told.
    let mut listed: HashMap<PathBuf, Option<HashSet<String>>> = HashMap::new();
    let mut takes: Vec<Take<PathBuf>> = vec![];
    for (path, source) in files {
        let Ok(decoded) = decode::decode(source) else { continue };
        let Ok(tree) = parse(&decoded) else { continue };
        let (file, text) = (Path::new(path), Text(&decoded));
        let statements = module_statements(tree.root_node(), text);
        let own_parts = |d: Definition| d.name[module_path(file).len()..].to_vec();
        let Imported { names, modules: imported, stars: read } =
            Imported::by(&statements, text, &Resolver { present: &present, file });
        let names = ModuleNames {
            defined: definitions(file, source).into_iter().map(own_parts).collect(),
            bound: names.into_iter().map(|name| vec![name]).collect(),
            // A star import binds over a def above it, so none hides what one brings.
            hiding: BTreeSet::new(),
        };
        modules.insert(file.to_path_buf(), names);
        stars.extend(read.into_iter().map(|from| (from, file.to_path_buf())));
        listed.extend(all_names(tree.root_node(), text).map(|names| (file.to_path_buf(), names)));
        for (alias, target) in statements.iter().filter_map(|s| alias(*s, text)) {
            let within = |(prefix, module): &(Vec<String>, PathBuf)| {
                let rest = target.strip_prefix(&prefix[..]).filter(|rest| !rest.is_empty())?;
                Some((module.clone(), rest.to_vec()))
            };
            let own = (file.to_path_buf(), target.clone());
            for (from, target) in imported.iter().filter_map(within).chain([own]) {
                let alias = alias.clone();
                let taken_as =
                    move |name: &[String]| Some([slice::from_ref(&alias), name.strip_prefix(&target[..])?].concat());
                takes.push(Take { from, into: file.to_path_buf(), taken_as: Box::new(taken_as) });
            }
        }
    }
    for (from, into) in stars {
        let listed = listed.get(&from);
        let taken_as = move |name: &[String]| {
            let brought = match listed {
                Some(Some(listed)) => listed.contains(&name[0]),
                Some(None) => true,
                None => !name[0].starts_with('_'),
            };
            brought.then(|| name.to_vec())
        };
        takes.push(Take { from, into, taken_as: Box::new(taken_as) });
    }
    follow_takes(&mut modules, &takes);
    let qualified = |(file, names): (PathBuf, ModuleNames)| {
        names.bound.into_iter().map(move |own| [module_path(&file), own].concat())
    };
    modules.into_iter().flat_map(qualified).collect()
}

/// Each statement that runs as the module `root` is loaded, in no set order: those at its top and in the statements
/// there that hold others, but for the body of an `if TYPE_CHECKING:`. A def and a class are one each.
fn module_statements<'t>(root: Node<'t>, text: Text) -> Vec<Node<'t>> {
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
struct Imported {
    /// The names those bind that are of a module of the tree, or relative.
    names: Vec<String>,
    /// Each dotted name by which the module's code then reaches a module of the tree, by its parts, with that
    /// module's file: `render` after `from . import render`, `pkg` and `pkg.render` after `import pkg.render`.
    modules: Vec<(Vec<String>, PathBuf)>,
    /// The file of each module of the tree a `*` reads.
    stars: Vec<PathBuf>,
}

impl Imported {
    /// What the import statements among `statements`, a module's, bring into it, `resolver` being for its file.
    fn by(statements: &[Node], text: Text, resolver: &Resolver) -> Imported {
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
            let from = resolver.imported_from(statement, Some(imported_name(*name, text)), text);
            let bound = bound_by_import(*name, text);
            self.names.extend((relative || from.is_some()).then(|| bound.clone()));
            // Any other file than the module's own is its submodule of that name.
            self.modules.extend(from.filter(|from| Some(from) != module.as_ref()).map(|from| (vec![bound], from)));
        }
        self.stars.extend(module.filter(|_| names.is_empty()));
    }
}

/// The one name the statement `statement` assigns to and the parts of the name, dotted or not, it assigns, as
/// (`markdown`, [`render`, `markdown`]) for `markdown = render.markdown`; None for any other statement.
fn alias(statement: Node, text: Text) -> Option<(String, Vec<String>)> {
    let (left, right) = assigned(statement.named_child(0)?)?;
    let mut parts = vec![];
    let mut node = right;
    while node.kind() == "attribute" {
        parts.push(text.of(node.child_by_field_name("attribute")?).to_string());
        node = node.child_by_field_name("object")?;
    }
    if left.kind() != "identifier" || node.kind() != "identifier" {
        return None;
    }
    parts.push(text.of(node).to_string());
    parts.reverse();
    Some((text.of(left).to_string(), parts))
}

/// The names the `__all__` of the module `root` lists. None where it has none; Some(None) where it cannot be told what
/// it lists, as it is imported, or is not one list or tuple of plain strings that nothing else changes as the module is
/// loaded.
fn all_names(root: Node, text: Text) -> Option<Option<HashSet<String>>> {
    let mut changes = vec![];
    let mut todo = vec![root];
    while let Some(node) = todo.pop() {
        if changes_all(node, text) {
            changes.push(node);
        }
        match node.kind() {
            "function_definition" | "class_definition" => {}
            "if_statement" if type_checking(node, text) => todo.extend(fields(node, "alternative")),
            _ => todo.extend(named(node)),
        }
    }
    let string = |node: Node| match &children(node)[..] {
        [_, content, _] if node.kind() == "string" && content.kind() == "string_content" => {
            Some(text.of(*content).to_string())
        }
        _ => None,
    };
    match changes[..] {
        [] => None,
        [only] => Some(
            assigned(only)
                .filter(|(left, right)| left.kind() == "identifier" && matches!(right.kind(), "list" | "tuple"))
                .and_then(|(_, right)| named(right).into_iter().map(string).collect()),
        ),
        _ => Some(None),
    }
}

/// The methods of a list that change which items it holds.
const CHANGING_METHODS: [&str; 6] = ["append", "clear", "extend", "insert", "pop", "remove"];

/// Whether `node` itself, not a node it holds, binds or deletes the name `__all__`, assigns to or deletes an item of
/// it, or names one of its [`CHANGING_METHODS`]. A function it is passed to is taken to leave it as it is.
fn changes_all(node: Node, text: Text) -> bool {
    let of_all = |node: Node, field: &str| {
        node.child_by_field_name(field).is_some_and(|n| n.kind() == "identifier" && text.of(n) == "__all__")
    };
    let method = node.child_by_field_name("attribute").filter(|_| node.kind() == "attribute").map(|n| text.of(n));
    method.is_some_and(|method| of_all(node, "object") && CHANGING_METHODS.contains(&method))
        || stored(node).into_iter().any(|target| target.kind() == "subscript" && of_all(target, "value"))
        || binds(node, text).iter().any(|b| b.name == "__all__")
        || deleted(node, text).contains(&"__all__")
}

/// The (left, right) sides of the assignment `node`; None where it is none, or assigns nothing.
fn assigned(node: Node) -> Option<(Node, Node)> {
    let assignment = Some(node).filter(|a| a.kind() == "assignment")?;
    Some((assignment.child_by_field_name("left")?, assignment.child_by_field_name("right")?))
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

/// The parts of the module path of the Python file at `path`: its directories and its stem, an `__init__` left out.
fn module_path(path: &Path) -> Vec<String> {
    let parts: Vec<String> = path.iter().map(|p| p.to_string_lossy().into_owned()).collect();
    let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let dirs = parts[..parts.len().saturating_sub(1)].iter().cloned();
    dirs.chain(Some(stem).filter(|s| s != "__init__")).collect()
}

/// The docstrings of the Python source `source`, in the order they start: the module's, each class's and each
/// function's, at any depth, as Python takes them; a concatenated one, as `"a" "b"`, is left out. A docstring's text
/// is the string's between its quotes, its escapes as written, its first line as it follows the quotes and its other
/// lines with the indentation they share removed. None where `source` cannot be read as Python ([`crate::read`]).
pub fn doc_comments(source: &[u8]) -> Vec<Doc> {
    let Ok(decoded) = decode::decode(source) else { return vec![] };
    let Ok(tree) = parse(&decoded) else { return vec![] };
    let text = Text(&decoded);
    let mut out = vec![];
    let mut todo = vec![tree.root_node()];
    while let Some(node) = todo.pop() {
        todo.extend(named(node).into_iter().rev());
        let string = node.named_child(0).filter(|s| s.kind() == "string");
        let Some(string) = string.filter(|_| docstring(node, text)) else { continue };
        let written = text.of(string);
        let Some(opening) = written.find(['"', '\'']) else { continue };
        let tripled = ["\"\"\"", "'''"].iter().any(|q| written[opening..].starts_with(q));
        let quote = if tripled { 3 } else { 1 };
        let inner = written.get(opening + quote..written.len().saturating_sub(quote)).unwrap_or_default();
        let mut lines = inner.split('\n');
        let first = lines.next().unwrap_or_default();
        let rest = dedented(lines);
        let text = if inner.contains('\n') { format!("{first}\n{rest}") } else { first.to_string() };
        out.push(Doc { line: line(string), text });
    }
    out
}
