//! What a Rust file holds that docs name and are: its definitions and re-exports, by their qualified names, and its
//! doc comments.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ffi::OsString;
use std::path::Path;

use model::{dedented, follow_takes, without_whitespace, Definition, Doc, ModuleNames, NameParts, Take};
use tree_sitter::{Node, Parser, Tree};

use crate::imports::{named_modules, segments, FileModule};
use crate::path_name;
use crate::syntax::{first_held, named, tokens, unraw, Text};

/// The functions, methods and types the Rust source `source`, the file at `path` from the tree's top level, defines,
/// in the order they start: each `fn`, with a body or not, that no other `fn` holds, and each `struct`, `enum`,
/// `union`, `type` and `trait`, at the file's top or in inline modules, impls and traits. A name's parts are those of
/// the module, as [`module_path`] tells it from `path`, then of the inline modules, the impl's type (`Foo` for
/// `impl<T> Display for Foo<T>`) or the trait holding it. None where `source` is not UTF-8; a file that does not parse
/// gives what tree-sitter placed.
pub fn definitions(path: &Path, source: &[u8]) -> Vec<Definition> {
    let Some(tree) = parse(source) else { return vec![] };
    let text = Text::of_file(source);
    let module = module_path(path);
    let mut out: Vec<(usize, Definition)> = vec![];
    for (scope, item) in module_items(tree.root_node(), text) {
        for (node, own) in defined_by(item, text) {
            let name = [&module[..], &scope[..], &own[..]].concat();
            out.push((node.start_byte(), definition(node, name, text)));
        }
    }
    out.sort_by_key(|(start, _)| *start);
    out.into_iter().map(|(_, d)| d).collect()
}

/// Each item at the top of the file whose root node is `root`, and in its inline modules at any depth, with the
/// inline modules holding it, outermost first; an inline module is itself none.
fn module_items<'t>(root: Node<'t>, text: Text) -> Vec<(Vec<String>, Node<'t>)> {
    let mut out = vec![];
    let mut todo = vec![(root, vec![])];
    while let Some((holder, scope)) = todo.pop() {
        for item in named(holder) {
            match (item.kind(), item.child_by_field_name("name")) {
                ("mod_item", Some(own)) => {
                    let scope = [&scope[..], &[unraw(text.of(own)).to_string()]].concat();
                    todo.extend(item.child_by_field_name("body").map(|body| (body, scope)));
                }
                _ => out.push((scope.clone(), item)),
            }
        }
    }
    out
}

/// The functions, methods and types the item `item` is or holds, as [`definitions`] lists them, each with its name's
/// parts within the module.
fn defined_by<'t>(item: Node<'t>, text: Text) -> Vec<(Node<'t>, Vec<String>)> {
    let own = |node: Node| node.child_by_field_name("name").map(|n| unraw(text.of(n)).to_string());
    let definition = |node: Node| {
        matches!(
            node.kind(),
            "function_item"
                | "function_signature_item"
                | "struct_item"
                | "enum_item"
                | "union_item"
                | "type_item"
                | "trait_item"
        )
    };
    let mut out = vec![];
    if definition(item) {
        out.extend(own(item).map(|own| (item, vec![own])));
    }
    let holder = match item.kind() {
        "trait_item" => own(item),
        "impl_item" => item.child_by_field_name("type").and_then(|ty| path_name(text.of(ty))),
        _ => return out,
    };
    for member in item.child_by_field_name("body").map(named).unwrap_or_default() {
        if let Some(own) = own(member).filter(|_| definition(member)) {
            out.push((member, holder.iter().cloned().chain([own]).collect()));
        }
    }
    out
}

/// The names the modules of `files`, each Rust file of one tree as (path from the tree's top level, its bytes), make
/// reachable by their own paths though they define them elsewhere or nowhere: those each binds by a `use` or an
/// `extern crate` with a visibility wider than its module's, as `pub` or `pub(crate)`, at a file's top or in inline
/// modules. A name's parts are those of the module, as [`definitions`] names them, then those within it: an `as` name,
/// the last segment of a path, or for a `self` in a list the segment before the list, as `["geo_lib", "shapes",
/// "markdown"]` for `pub use render::markdown;` in crates/geo-lib/src/shapes.rs.
///
/// A glob (`*`) binds each name of that visibility the module it reads defines or itself re-exports, a type's with
/// its methods', but not the modules that one holds. The module is one of the tree's: of the same crate, by a path
/// from the module, `crate`, `self` or `super`, or of a crate named as the directory holding its `src/lib.rs`, a `-`
/// read as `_`. A glob of anything else, as of another library, an enum or a module only a `use` names, binds none,
/// and neither does one in a file that does not parse.
///
/// An `as _` binds none, nor does a private `use` or one marked `pub(self)` or `pub(in self)`, as private. A file that
/// is not UTF-8 has no names.
pub fn re_exports(files: &[(OsString, Vec<u8>)]) -> BTreeSet<NameParts> {
    let mut modules: BTreeMap<FileModule, ModuleNames> = BTreeMap::new();
    // Each glob, as (its file's index, the inline modules it stands in, the path of the module it reads).
    let mut globs: Vec<(usize, Vec<String>, Vec<String>)> = vec![];
    for (file, (_, source)) in files.iter().enumerate() {
        let Some(tree) = parse(source) else { continue };
        let text = Text::of_file(source);
        let items = module_items(tree.root_node(), text);
        for (scope, item) in items.iter().filter(|(_, item)| exported(*item, text)) {
            let names = modules.entry((file, scope.clone())).or_default();
            names.defined.extend(defined_by(*item, text).into_iter().map(|(_, own)| own));
            for bound in bound_by(*item, text) {
                match bound {
                    Bound::Name(own) => {
                        names.bound.insert(vec![own]);
                    }
                    Bound::Glob(path) => globs.push((file, scope.clone(), path)),
                }
            }
        }
        // An impl has no visibility of its own: what it holds is reached wherever its type is.
        for (scope, item) in items.iter().filter(|(_, item)| item.kind() == "impl_item") {
            let Some(names) = modules.get_mut(&(file, scope.clone())) else { continue };
            for (_, own) in defined_by(*item, text) {
                if names.defined.contains(&own[..1]) {
                    names.defined.insert(own);
                }
            }
        }
    }
    let read_by = modules_read(files);
    let takes: Vec<Take<_>> = globs
        .into_iter()
        .flat_map(|(file, scope, path)| {
            let read = read_by(file, &scope, &path);
            read.into_iter().map(move |from| Take {
                from,
                into: (file, scope.clone()),
                taken_as: Box::new(|name| Some(name.to_vec())),
            })
        })
        .collect();
    follow_takes(&mut modules, &takes);
    let qualified = |((file, scope), names): (FileModule, ModuleNames)| {
        let module = [module_path(Path::new(&files[file].0)), scope].concat();
        names.bound.into_iter().map(move |own| [&module[..], &own[..]].concat())
    };
    modules.into_iter().flat_map(qualified).collect()
}

/// The modules a glob reads, as [`re_exports`] says, for the globs of `files`: [`named_modules`], but that a path
/// which names none in its own crate is read from the crate its first segment names.
fn modules_read(files: &[(OsString, Vec<u8>)]) -> impl Fn(usize, &[String], &[String]) -> BTreeSet<FileModule> {
    let library = |(file, (path, _)): (usize, &(OsString, Vec<u8>))| match &module_path(Path::new(path))[..] {
        [krate] if Path::new(path).ends_with("src/lib.rs") => Some((krate.clone(), file)),
        _ => None,
    };
    let libraries: HashMap<String, usize> = files.iter().enumerate().filter_map(library).collect();
    let named = named_modules(files);
    move |file, scope, path| {
        let own = named(file, scope, path);
        // A path that opens with `::` has an empty first segment, then the crate's.
        let from_crates = path.strip_prefix(&[String::new()]).unwrap_or(path);
        match from_crates.split_first().and_then(|(krate, rest)| Some((*libraries.get(krate)?, rest))) {
            Some((library, rest)) if own.is_empty() => named(library, &[], &[&["crate".to_string()], rest].concat()),
            _ => own,
        }
    }
}

/// Whether the item `node` has a visibility wider than its module's: any but none, `pub(self)` and `pub(in self)`.
fn exported(node: Node, text: Text) -> bool {
    let private = |c: &Node| matches!(without_whitespace(text.of(*c)).as_str(), "pub(self)" | "pub(inself)");
    named(node).iter().any(|c| c.kind() == "visibility_modifier" && !private(c))
}

/// What a `use` or an `extern crate` binds in its module.
enum Bound {
    /// One name, whatever it is of.
    Name(String),
    /// The names of the module at a path, as [`segments`] gives one.
    Glob(Vec<String>),
}

/// What the item `item` binds, where it is a `use` or an `extern crate`, as [`re_exports`] says; none otherwise.
fn bound_by(item: Node, text: Text) -> Vec<Bound> {
    let mut out = vec![];
    match item.kind() {
        "use_declaration" => {
            if let Some(argument) = item.child_by_field_name("argument") {
                bound_by_use(argument, &[], text, &mut out);
            }
        }
        "extern_crate_declaration" => {
            let own = item.child_by_field_name("alias").or_else(|| item.child_by_field_name("name"));
            let own = own.map(|n| unraw(text.of(n)).to_string());
            out.extend(own.filter(|own| own != "_").map(Bound::Name));
        }
        _ => {}
    }
    out
}

/// Appends to `out` what the `use` tree `node` binds; `prefix` is the path before the list `node` sits in, whose last
/// segment a `self` there binds.
fn bound_by_use(node: Node, prefix: &[String], text: Text, out: &mut Vec<Bound>) {
    let joined = |path: Node| Some([prefix, &segments(path, text)?].concat());
    let bound = match node.kind() {
        "use_as_clause" => node.child_by_field_name("alias").map(|a| unraw(text.of(a)).to_string()),
        "scoped_use_list" => {
            // A list with nothing before its `::` is of the crates, as a path that opens with one.
            let path = node.child_by_field_name("path").map_or(Some(vec![String::new()]), joined);
            if let (Some(path), Some(list)) = (path, node.child_by_field_name("list")) {
                bound_by_use(list, &path, text, out);
            }
            None
        }
        "use_list" => {
            named(node).into_iter().for_each(|child| bound_by_use(child, prefix, text, out));
            None
        }
        "use_wildcard" => {
            let path = first_held(node).map_or(Some(prefix.to_vec()), joined);
            out.extend(path.map(Bound::Glob));
            None
        }
        "self" => prefix.last().cloned(),
        _ => segments(node, text).and_then(|path| path.last().cloned()),
    };
    out.extend(bound.filter(|b| b != "_").map(Bound::Name));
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
