//! What a Python file holds that docs name and are: its definitions and re-exports, by their qualified names, and its
//! docstrings.

use std::path::Path;

use model::{dedented, Definition, Doc};
use tree_sitter::Node;

use crate::imports::type_checking;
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

/// The names the Python source `source`, the file at `path` from the tree's top level, binds by an import at module
/// level, so that code reaches them by the module's path though it defines them nowhere: each `import` and `from …
/// import` outside every def and class, under a module-level statement such as an `if` or a `try` too, but in the body
/// of an `if TYPE_CHECKING:`, which never runs, in the order written. A name's parts are the module's, as
/// [`definitions`] names them, then the name bound: its `as` name, the first part of a dotted `import a.b`, or the name
/// a `from … import` brings in, as `["pkg", "report", "markdown"]` for `from .render import markdown` in pkg/report.py.
/// A name bound twice is listed twice; a `*` import binds none here, since which names it brings in depends on the
/// module it reads. None where `source` cannot be read as Python ([`crate::read`]).
pub fn re_exports(path: &Path, source: &[u8]) -> Vec<Vec<String>> {
    let Ok(decoded) = decode::decode(source) else { return vec![] };
    let Ok(tree) = parse(&decoded) else { return vec![] };
    let text = Text(&decoded);
    let module = module_path(path);
    let mut out = vec![];
    let mut todo = vec![tree.root_node()];
    while let Some(node) = todo.pop() {
        for child in named(node) {
            match child.kind() {
                "import_statement" | "import_from_statement" => {
                    let bound = |n: Node| (n.start_byte(), [module.clone(), vec![bound_by_import(n, text)]].concat());
                    out.extend(fields(child, "name").into_iter().map(bound));
                }
                "if_statement" if type_checking(child, text) => todo.extend(fields(child, "alternative")),
                kind if STATEMENT_HOLDERS.contains(&kind) => todo.push(child),
                _ => {}
            }
        }
    }
    out.sort_by_key(|(start, _)| *start);
    out.into_iter().map(|(_, name)| name).collect()
}

/// The name an import statement's imported name `name` (an `import` or `from … import` statement's field `name`)
/// binds: its `as` name, else the first part of its dotted name.
fn bound_by_import(name: Node, text: Text) -> String {
    let written = match name.child_by_field_name("alias") {
        Some(alias) => text.of(alias),
        None => text.of(name.child_by_field_name("name").unwrap_or(name)),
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
