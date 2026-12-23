//! What a Rust file holds that docs name and are: its definitions and re-exports, by their qualified names, its doc
//! comments, and the comments that say a tool generated it.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ffi::OsString;
use std::path::Path;
use std::slice;

use model::{dedented, follow_takes, without_whitespace, Definition, Doc, ModuleNames, NameParts, Take};
use tree_sitter::{Node, Parser, Tree};

use crate::imports::{named_modules, segments, FileModule};
use crate::path_name;
use crate::syntax::{first_held, named, only_in_test_builds, opens_test_only, tokens, unraw, Text};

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

/// Each item at the top of the file whose root node is `root`, and in its inline modules at any depth, a module one
/// too, with the inline modules holding it, outermost first.
fn module_items<'t>(root: Node<'t>, text: Text) -> Vec<(Vec<String>, Node<'t>)> {
    let mut out = vec![];
    let mut todo = vec![(root, vec![])];
    while let Some((holder, scope)) = todo.pop() {
        for item in named(holder) {
            if let Some(own) = module_name(item, text) {
                let scope = [&scope[..], &[own]].concat();
                todo.extend(item.child_by_field_name("body").map(|body| (body, scope)));
            }
            out.push((scope.clone(), item));
        }
    }
    out
}

/// The name of the module the item `item` declares, its body beside it or in a file of its own; None for another item.
fn module_name(item: Node, text: Text) -> Option<String> {
    let name = item.child_by_field_name("name").filter(|_| item.kind() == "mod_item")?;
    Some(unraw(text.of(name)).to_string())
}

/// Whether `node` is a `fn`, with a body or not.
fn is_function(node: Node) -> bool {
    matches!(node.kind(), "function_item" | "function_signature_item")
}

/// Whether `item` is a struct with no braces, `struct Unit;` or `struct Tuple(u8);`, whose name is a value's too.
fn has_constructor(item: Node) -> bool {
    let body = item.child_by_field_name("body");
    item.kind() == "struct_item" && body.is_none_or(|body| body.kind() != "field_declaration_list")
}

/// The functions, methods and types the item `item` is or holds, as [`definitions`] lists them, each with its name's
/// parts within the module.
fn defined_by<'t>(item: Node<'t>, text: Text) -> Vec<(Node<'t>, Vec<String>)> {
    let own = |node: Node| node.child_by_field_name("name").map(|n| unraw(text.of(n)).to_string());
    let definition = |node: Node| {
        is_function(node)
            || matches!(node.kind(), "struct_item" | "enum_item" | "union_item" | "type_item" | "trait_item")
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
/// A glob (`*`) binds each name of that visibility the module it reads defines or itself re-exports: a type's with its
/// methods', and those of each module it declares with such a visibility, at any depth, as `["calc", "deeper", "far"]`
/// for `pub use ops::*;` where ops.rs has `pub mod deeper { pub fn far() {} }`; but not a name an item of the module
/// the glob stands in shadows: a function that of a function, a type or a module that of either, a struct with no
/// braces that of all three, a function or a type one the module read has by a `use`, and an item only a test build has
/// none. The module read is one of the tree's: of the same crate, by a path from the module, `crate`, `self` or
/// `super`, or of a crate named as the directory holding its `src/lib.rs`, a `-` read as `_`, every one so named, and
/// then only its `pub` names count. A glob of anything else, as of another library, an enum or a module only a `use`
/// names, binds none, and neither does one in a file that does not parse.
///
/// An `as _` binds none, nor does a private `use` or one marked `pub(self)` or `pub(in self)`, as private. A file that
/// is not UTF-8 has no names.
pub fn re_exports(files: &[(OsString, Vec<u8>)]) -> BTreeSet<NameParts> {
    let read_by = modules_read(files);
    let trees: Vec<Option<Tree>> = files.iter().map(|(_, source)| parse(source)).collect();
    let text = |file: usize| Text::of_file(&files[file].1);
    let opens_test_only =
        |file: &usize| trees[*file].as_ref().is_some_and(|tree| opens_test_only(tree.root_node(), text(*file)));
    let test_files = (0..files.len()).filter(opens_test_only).map(|file| (file, vec![])).collect();
    let mut names = TreeNames::default();
    for (file, tree) in trees.iter().enumerate() {
        let Some(tree) = tree else { continue };
        let items = module_items(tree.root_node(), text(file));
        let (impls, others): (Vec<_>, Vec<_>) = items.into_iter().partition(|(_, item)| item.kind() == "impl_item");
        for (scope, item) in others {
            let read = |path: &[String]| read_by(file, &scope, path);
            names.add_item(&(file, scope.clone()), item, text(file), &read, &test_files);
        }
        for (scope, item) in impls {
            names.add_impl(&(file, scope), item, text(file));
        }
    }
    let within_crate = names.bound().into_iter().filter(|((reach, _), _)| *reach == Reach::Crate);
    let qualified = |((_, (file, scope)), own): (SeenFrom, NameParts)| {
        [module_path(Path::new(&files[file].0)), scope, own].concat()
    };
    within_crate.map(qualified).collect()
}

/// The names the modules of a tree have, and what they take from one another, as the code of each [`Reach`] sees them.
///
/// Rust's two namespaces are apart, since an item hides only what is in its own: a type or a module what is in `types`,
/// a function what is in `functions`, and a struct with no braces, whose name is its constructor's too, both.
#[derive(Default)]
struct TreeNames {
    /// The types, with what they hold.
    types: BTreeMap<SeenFrom, ModuleNames>,
    functions: BTreeMap<SeenFrom, ModuleNames>,
    /// The names a `use` or an `extern crate` binds, of either namespace. A function or a type hides one, but a module
    /// does not, as in `mod sum; pub use sum::*;`, where sum.rs brings the function `sum` by a `use`.
    used: BTreeMap<SeenFrom, ModuleNames>,
    /// The modules each declares, by name, which are in the namespace of types.
    declared: BTreeMap<SeenFrom, Vec<(String, FileModule)>>,
    globs: Vec<Take<'static, SeenFrom>>,
}

impl TreeNames {
    /// Adds what the item `item` of the module `module`, any but an impl, defines, declares, binds and hides there.
    /// `read` gives the modules a path written in `module` names, as [`modules_read`] does, and `test_files` has each
    /// file that opens with `#![cfg(test)]`.
    fn add_item(
        &mut self,
        module: &FileModule,
        item: Node,
        text: Text,
        read: &dyn Fn(&[String]) -> Read,
        test_files: &BTreeSet<FileModule>,
    ) {
        let defined: Vec<NameParts> = defined_by(item, text).into_iter().map(|(_, own)| own).collect();
        let (functions, types) = if is_function(item) { (defined, vec![]) } else { (vec![], defined) };
        let declares = module_name(item, text).map(|name| (read(&["self".to_string(), name.clone()]).1, name));
        let in_test_file = declares.iter().any(|(files, _)| !files.is_empty() && files.is_subset(test_files));
        let hides = !in_test_file && !only_in_test_builds(item, text);
        for reach in Reach::Everywhere.and_narrower().iter().filter(|_| hides) {
            let at = (*reach, module.clone());
            let of_types = types.iter().map(|own| &own[0]).chain(declares.iter().map(|(_, name)| name));
            self.types.entry(at.clone()).or_default().hiding.extend(of_types.cloned());
            let constructors = types.iter().filter(|_| has_constructor(item));
            let of_functions = functions.iter().chain(constructors).map(|own| own[0].clone());
            self.functions.entry(at.clone()).or_default().hiding.extend(of_functions);
            let of_either = functions.iter().chain(&types).map(|own| own[0].clone());
            self.used.entry(at).or_default().hiding.extend(of_either);
        }
        for reach in Reach::of(item, text).into_iter().flat_map(Reach::and_narrower) {
            let at = (*reach, module.clone());
            self.types.entry(at.clone()).or_default().defined.extend(types.iter().cloned());
            self.functions.entry(at.clone()).or_default().defined.extend(functions.iter().cloned());
            let used = self.used.entry(at.clone()).or_default();
            let modules = declares.iter().flat_map(|(files, name)| files.iter().map(|m| (name.clone(), m.clone())));
            self.declared.entry(at.clone()).or_default().extend(modules);
            for bound in bound_by(item, text) {
                match bound {
                    Bound::Name(own) => {
                        used.bound.insert(vec![own]);
                    }
                    Bound::Glob(path) => {
                        let (read_from, modules) = read(&path);
                        self.globs.extend(modules.into_iter().map(|from| Take {
                            from: (read_from.max(*reach), from),
                            into: at.clone(),
                            taken_as: Box::new(|name| Some(name.to_vec())),
                        }));
                    }
                }
            }
        }
    }

    /// Adds what the impl `item` of the module `module` holds, once every other item of the module is added: an impl
    /// has no visibility of its own, and what it holds is reached wherever its type is.
    fn add_impl(&mut self, module: &FileModule, item: Node, text: Text) {
        for reach in Reach::Everywhere.and_narrower() {
            let Some(types) = self.types.get_mut(&(*reach, module.clone())) else { continue };
            let held = defined_by(item, text).into_iter().map(|(_, own)| own);
            let held: Vec<NameParts> = held.filter(|own| types.defined.contains(&own[..1])).collect();
            types.defined.extend(held);
        }
    }

    /// Each name a module binds without defining it, with the module, what its globs bring it included.
    fn bound(mut self) -> Vec<(SeenFrom, NameParts)> {
        for names in [&mut self.types, &mut self.functions, &mut self.used] {
            follow_takes(names, &self.globs);
        }
        // What each module has of the modules it declares, by their names. Followed apart from `types` and not fed back
        // into it: a module whose glob reads the one declaring it holds itself, at every depth, and so has names
        // without end.
        let of_declared = |(module, own): (&SeenFrom, &ModuleNames)| {
            let defined = self.of_declared(module, &mut vec![]);
            (module.clone(), ModuleNames { defined, bound: BTreeSet::new(), hiding: own.hiding.clone() })
        };
        let mut nested: BTreeMap<SeenFrom, ModuleNames> = self.types.iter().map(of_declared).collect();
        follow_takes(&mut nested, &self.globs);
        let each = self.types.into_iter().chain(self.functions).chain(self.used).chain(nested);
        each.flat_map(|(module, names)| names.bound.into_iter().map(move |own| (module.clone(), own))).collect()
    }

    /// The names of the modules `module` declares, at any depth, each by its parts from `module`; `within` has the
    /// modules the search came through, which `#[path]`s can make loop.
    fn of_declared(&self, module: &SeenFrom, within: &mut Vec<SeenFrom>) -> BTreeSet<NameParts> {
        let mut out = BTreeSet::new();
        if within.contains(module) {
            return out;
        }
        within.push(module.clone());
        for (name, held) in self.declared.get(module).into_iter().flatten() {
            let held = (module.0, held.clone());
            let names = [&self.types, &self.functions, &self.used].into_iter().filter_map(|names| names.get(&held));
            let own = names.flat_map(|n| n.defined.iter().chain(&n.bound).cloned());
            let deeper = self.of_declared(&held, within);
            out.extend(own.chain(deeper).map(|own| [slice::from_ref(name), &own[..]].concat()));
        }
        within.pop();
        out
    }
}

/// The code that may name what a module has.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Reach {
    /// Code of its crate: `pub`, and `pub(crate)`, `pub(super)` or `pub(in path)`, which all count as the crate's.
    Crate,
    /// Code of any crate: `pub` alone.
    Everywhere,
}

/// A module, as the code of a [`Reach`] sees it.
type SeenFrom = (Reach, FileModule);

/// The modules a path names, with the reach the code that writes it sees them with.
type Read = (Reach, BTreeSet<FileModule>);

impl Reach {
    /// The widest code the visibility of the item `item` lets name it outside its module; None for an item with none,
    /// `pub(self)` or `pub(in self)`.
    fn of(item: Node, text: Text) -> Option<Reach> {
        let visibility = named(item).into_iter().find(|c| c.kind() == "visibility_modifier")?;
        match without_whitespace(text.of(visibility)).as_str() {
            "pub(self)" | "pub(inself)" => None,
            "pub" => Some(Reach::Everywhere),
            _ => Some(Reach::Crate),
        }
    }

    /// This reach and each narrower one, whose code sees all this one's does.
    fn and_narrower(self) -> &'static [Reach] {
        match self {
            Reach::Crate => &[Reach::Crate],
            Reach::Everywhere => &[Reach::Crate, Reach::Everywhere],
        }
    }
}

/// The modules a glob reads, as [`re_exports`] says, for the globs of `files`, with the reach it reads them with:
/// [`named_modules`], but that a path which names none in its own crate is read from each crate its first segment
/// names.
fn modules_read(files: &[(OsString, Vec<u8>)]) -> impl Fn(usize, &[String], &[String]) -> Read {
    let mut libraries: HashMap<String, Vec<usize>> = HashMap::new();
    for (file, (path, _)) in files.iter().enumerate() {
        if let ([krate], true) = (&module_path(Path::new(path))[..], Path::new(path).ends_with("src/lib.rs")) {
            libraries.entry(krate.clone()).or_default().push(file);
        }
    }
    let named = named_modules(files);
    move |file, scope, path| {
        let own = named(file, scope, path);
        // A path that opens with `::` has an empty first segment, then the crate's.
        let from_crates = path.strip_prefix(&[String::new()]).unwrap_or(path);
        match from_crates.split_first().and_then(|(krate, rest)| Some((libraries.get(krate)?, rest))) {
            Some((libraries, rest)) if own.is_empty() => {
                let within = [&["crate".to_string()], rest].concat();
                (Reach::Everywhere, libraries.iter().flat_map(|library| named(*library, &[], &within)).collect())
            }
            _ => (Reach::Crate, own),
        }
    }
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

/// The lines, from 1 and in order, that say a tool generated the Rust source `source`, by a `//`, `///` or `//!`
/// comment ([`parse_tree::generated_markers`]).
pub fn generated_markers(source: &[u8]) -> Vec<u32> {
    parse_tree::generated_markers(source, "line_comment", &["//!", "///", "//"], |text| parse(text.as_bytes()))
}

/// `source` parsed as Rust; None where it is not UTF-8.
fn parse(source: &[u8]) -> Option<Tree> {
    std::str::from_utf8(source).ok()?;
    let mut parser = Parser::new();
    parser.set_language(&tree_sitter_rust::LANGUAGE.into()).ok()?;
    parser.parse(source, None)
}
