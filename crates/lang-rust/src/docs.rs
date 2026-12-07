//! What a Rust file holds that docs name and are: its definitions, by their qualified names, and its doc comments.

use std::path::Path;

use model::{dedented, Definition, Doc};
use tree_sitter::{Node, Parser, Tree};

use crate::path_name;
use crate::syntax::{named, tokens, unraw, Text};

/// The functions, methods and types the Rust source `source`, the file at `path` from the tree's top level, defines,
/// in the order they start: each `fn`, with a body or not, that no other `fn` holds, and each `struct`, `enum`,
/// `union`, `type` and `trait`, at the file's top or in inline modules, impls and traits. A name's parts are those of
/// the module, as [`module_path`] tells it from `path`, then of the inline modules, the impl's type (`Foo` for
/// `impl<T> Display for Foo<T>`) or the trait holding it. None where `source` is not UTF-8; a file that does not parse
/// gives what tree-sitter placed.
pub fn definitions(path: &Path, source: &[u8]) -> Vec<Definition> {
    let Some(tree) = parse(source) else { return vec![] };
    let text = Text::of_file(source);
    let mut out: Vec<(usize, Definition)> = vec![];
    let mut todo = vec![(tree.root_node(), module_path(path))];
    while let Some((node, holders)) = todo.pop() {
        for child in named(node) {
            let own = child.child_by_field_name("name").map(|n| unraw(text.of(n)).to_string());
            let mut name = holders.clone();
            match (child.kind(), own) {
                ("function_item" | "function_signature_item", Some(own))
                | ("struct_item" | "enum_item" | "union_item" | "type_item", Some(own)) => {
                    name.push(own);
                    out.push((child.start_byte(), definition(child, name, text)));
                }
                ("trait_item", Some(own)) => {
                    name.push(own);
                    out.push((child.start_byte(), definition(child, name.clone(), text)));
                    todo.extend(child.child_by_field_name("body").map(|b| (b, name)));
                }
                ("mod_item", Some(own)) => {
                    name.push(own);
                    todo.extend(child.child_by_field_name("body").map(|b| (b, name)));
                }
                ("impl_item", _) => {
                    let ty = child.child_by_field_name("type").map(|t| text.of(t));
                    name.extend(ty.and_then(path_name));
                    todo.extend(child.child_by_field_name("body").map(|b| (b, name)));
                }
                _ => {}
            }
        }
    }
    out.sort_by_key(|(start, _)| *start);
    out.into_iter().map(|(_, d)| d).collect()
}

/// The definition of `item` named `name`, its body a digest of its tokens but its name's.
fn definition(item: Node, name: Vec<String>, text: Text) -> Definition {
    let own = item.child_by_field_name("name").map(|n| n.id());
    let unnamed = crate::syntax::children(item).into_iter().filter(|c| Some(c.id()) != own);
    let code: Vec<&str> = unnamed.flat_map(|c| tokens(c, text)).collect();
    Definition { name, body: parse_tree::digest(&code.join(" ")) }
}

/// The parts of the module path of the Rust file at `path`: the crate's directory, the one holding `src`, with `-`
/// read as `_`, then the directories below `src` and the file's stem; or, for a file outside any `src`, as an
/// integration test, every directory of its path and its stem, as `tests/common/mod.rs` is `tests::common`. A `lib`,
/// `main` or `mod` stem is left out.
fn module_path(path: &Path) -> Vec<String> {
    let parts: Vec<String> = path.iter().map(|p| p.to_string_lossy().into_owned()).collect();
    let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let file = Some(stem).filter(|s| !matches!(s.as_str(), "lib" | "main" | "mod"));
    let dirs = &parts[..parts.len().saturating_sub(1)];
    let Some(src) = dirs.iter().rposition(|p| p == "src") else { return dirs.iter().cloned().chain(file).collect() };
    let krate = src.checked_sub(1).map(|i| parts[i].replace('-', "_"));
    krate.into_iter().chain(dirs[src + 1..].iter().cloned()).chain(file).collect()
}

/// The doc comments of the Rust source `source`, in the order they start: each run of `///` or of `//!` comments on
/// lines one after the other, and each `/** */` or `/*! */` comment. None where `source` is not UTF-8.
pub fn doc_comments(source: &[u8]) -> Vec<Doc> {
    let Some(tree) = parse(source) else { return vec![] };
    let text = Text::of_file(source);
    // Each doc comment's line, its marker and its text but its marker, in the order they start.
    let mut found: Vec<(u32, &str, &str)> = vec![];
    let mut todo = vec![tree.root_node()];
    while let Some(node) = todo.pop() {
        todo.extend(crate::syntax::children(node).into_iter().rev());
        let written = text.of(node);
        if let Some(marker) = doc_marker(node.kind(), written) {
            let inner = &written[marker.len()..];
            let inner = if marker.starts_with("/*") { inner.strip_suffix("*/").unwrap_or(inner) } else { inner };
            found.push((parse_tree::line(node), marker, inner.trim_end_matches(['\r', '\n'])));
        }
    }
    let mut out: Vec<Doc> = vec![];
    let mut run: Vec<&str> = vec![];
    for (i, &(line, marker, inner)) in found.iter().enumerate() {
        run.push(inner);
        // A line comment joins the next when it is of the same marker and on the next line.
        let joins = found.get(i + 1).is_some_and(|&(next, next_marker, _)| {
            marker.starts_with("//") && next_marker == marker && next == line + 1
        });
        if !joins {
            let first = line + 1 - u32::try_from(run.len()).unwrap_or(1);
            let lines = run.iter().flat_map(|r| r.split('\n'));
            out.push(Doc { line: first, text: dedented(lines) });
            run.clear();
        }
    }
    out
}

/// The marker that opens `written`, a node of kind `kind`, as a doc comment: `///` or `//!` for a line comment but one
/// of four slashes, `/**` or `/*!` for a block comment but `/***` and the empty `/**/`; None for any other.
fn doc_marker(kind: &str, written: &str) -> Option<&'static str> {
    let (markers, not) = match kind {
        "line_comment" => (["///", "//!"], "////"),
        "block_comment" if written.len() > 4 => (["/**", "/*!"], "/***"),
        _ => return None,
    };
    markers.into_iter().find(|m| written.starts_with(m) && !written.starts_with(not))
}

/// `source` parsed as Rust; None where it is not UTF-8.
fn parse(source: &[u8]) -> Option<Tree> {
    std::str::from_utf8(source).ok()?;
    let mut parser = Parser::new();
    parser.set_language(&tree_sitter_rust::LANGUAGE.into()).ok()?;
    parser.parse(source, None)
}
