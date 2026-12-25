//! The imports between a tree's Rust files: each path of a `use`, or of code, that starts at `crate`, `self` or
//! `super`, resolved through the tree's module tree to the file that holds the module it names; and the files of that
//! tree that only test code takes in.

use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::ffi::{OsStr, OsString};
use std::ops::{Range, RangeInclusive};
use std::path::{Component, Path, PathBuf};

use model::{Import, ImportGraph};
use tree_sitter::Node;

use crate::may_parametrize;
use crate::syntax::{
    attribute_name, first_held, holds_only_under_test, named, opens_test_only, parse_whole, preceding_attributes,
    unraw, Text,
};

/// The imports between `files`, each Rust file of one tree as (path from the tree's top level, its bytes): every file
/// of `files` keyed, with the imports it makes of the others.
///
/// The files make modules as rustc reads them: a crate root is a file no `mod` declaration of the tree reaches (a
/// `lib.rs`, a `main.rs`, a binary, a test or an example), and `mod x;` in a file is `x.rs` or `x/mod.rs` beside it
/// when the file is a crate root, a `mod.rs` or one a `#[path]` names, below the directory of the file's own name
/// otherwise, below the inline modules it sits in, or the file a `#[path = "..."]` on a declaration outside inline
/// modules names. A file reached from several crate roots, as `tests/common/mod.rs`, is a module of each.
///
/// An import is a path, in a `use` (each of a `use` tree's leaves) or in code, that starts at `crate`, `self` or
/// `super`, of the file of the longest of its prefixes that is a module, an inline module being its file's; it lies at
/// the line of its last segment. Left out are: a path that starts anywhere else, as at another crate; an import of
/// the file's own modules; one between a module and a module it holds, at any depth, as `super::` from a child, so
/// that a crate root takes part in no cycle; and every path in test code, an item marked `#[cfg(test)]` and every file
/// only such items declare. A macro's arguments are not read. No import is [`Import::deferred`].
///
/// A file that is not UTF-8, or does not parse as Rust, makes no imports, and declares no modules.
pub fn imports(files: &[(OsString, Vec<u8>)]) -> ImportGraph {
    let (parsed, tree) = module_tree(files);
    let mut out = ImportGraph::new();
    for (i, (path, _)) in files.iter().enumerate() {
        out.insert(path.clone(), tree.imports(i, parsed[i].as_ref(), files));
    }
    out
}

/// The paths of those of `files`, each Rust file of one tree as [`imports`] takes them, that only test code takes in:
/// the file opens with `#![cfg(test)]`, a crate root's too, or every module the file is of, from each crate root and
/// by each declaration that reaches it, is declared by a `mod name;` that is test code itself, or by one in such a
/// file. A declaration is test code when it, or an item or an inline module it sits in, is marked `#[cfg(test)]` (a
/// `cfg` that needs `test`), or its file opens with `#![cfg(test)]`. A file that does not parse is one when only test
/// code declares it, though it declares no modules of its own.
pub fn test_modules(files: &[(OsString, Vec<u8>)]) -> HashSet<OsString> {
    let (parsed, tree) = module_tree(files);
    let only_tests =
        |i: &usize| parsed[*i].as_ref().is_some_and(|p| p.test_only) || tree.of_file[*i].iter().all(|(_, test)| *test);
    (0..files.len()).filter(only_tests).map(|i| files[i].0.clone()).collect()
}

/// Whether code in one of `files`, each Rust file of one tree as [`imports`] takes them, could ever import another, as
/// [`imports`] reads an import: the returned function, given two paths from the tree's top level, says whether some
/// path written outside test code in the first could be an import of the second. It cannot where the two are modules
/// of no crate in common, where the module of one holds the other's at any depth, or where the first is test code
/// whole (it opens with `#![cfg(test)]`, or only test code declares it) or does not parse. A path not among `files`
/// neither imports nor is imported.
pub fn could_import(files: &[(OsString, Vec<u8>)]) -> impl Fn(&OsStr, &OsStr) -> bool {
    let (parsed, tree) = module_tree(files);
    let readable: Vec<bool> = parsed.iter().map(|p| p.as_ref().is_some_and(|p| !p.test_only)).collect();
    let index: HashMap<OsString, usize> = files.iter().enumerate().map(|(i, (path, _))| (path.clone(), i)).collect();
    move |from: &OsStr, to: &OsStr| {
        let (Some(&from), Some(&to)) = (index.get(from), index.get(to)) else { return false };
        let apart = |own: &Vec<String>, target: &Vec<String>| !(own.starts_with(target) || target.starts_with(own));
        readable[from]
            && tree.of_file[from]
                .iter()
                .filter(|(_, test)| !test)
                .any(|((root, own), _)| tree.of_file[to].iter().any(|((r, target), _)| r == root && apart(own, target)))
    }
}

/// The modules of `files`, each Rust file of one tree as [`imports`] takes them, by the module tree [`imports`]
/// describes: every file of `files` keyed, with each crate root's file it is reached from, by its path in `files`,
/// and its module path from that root, outermost first; a crate root's file is its own, by the empty path. A file
/// declared only by test code is a module all the same, as a test build has it, and a file reached by two paths from
/// one root is placed by one of them.
pub fn modules(files: &[(OsString, Vec<u8>)]) -> HashMap<OsString, Vec<(OsString, Vec<String>)>> {
    let (_, tree) = module_tree(files);
    let root_file = |root: usize| &files[tree.files[&(root, vec![])]].0;
    let places = |i: usize| tree.of_file[i].iter().map(|((root, path), _)| (root_file(*root).clone(), path.clone()));
    (0..files.len()).map(|i| (files[i].0.clone(), places(i).collect())).collect()
}

/// A module or a test fn of a crate, as [`module_places`] and [`test_places`] give it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ItemPlace {
    /// Its crate root's file.
    pub root: OsString,
    /// Its path from the crate root, `::` between its parts, as `calc::tests`.
    pub path: String,
    /// The file it is written in; of a module that is a file of its own, that file.
    pub file: OsString,
    /// The bytes of `file` it takes, from its first outer attribute to its end: all of them for a module that is a
    /// file.
    pub bytes: Range<usize>,
}

/// Each module of `files`, each Rust file of one tree as [`imports`] takes them, from each crate root it is reached
/// from, files named by their paths in `files`: inline modules among them, and each of several that `cfg`s choose from,
/// but no crate root's own module, and none that a macro call's arguments hold.
pub fn module_places(files: &[(OsString, Vec<u8>)]) -> Vec<ItemPlace> {
    let whole = |source: &[u8]| InFile { path: vec![], bytes: 0..source.len() };
    let mut out = item_places(files, |parsed, source| parsed.inline.iter().cloned().chain([whole(source)]).collect());
    out.retain(|module| !module.path.is_empty());
    out
}

/// Each fn of `files`, each Rust file of one tree as [`imports`] takes them, that a test runner may run, from each
/// crate root its file is reached from, files named by their paths in `files`. A fn may be run when it has a
/// `#[test]` or an attribute that may be a macro which makes tests of it, as rstest's, whatever `cfg` may leave it out.
/// Those a macro call's arguments hold are not read.
pub fn test_places(files: &[(OsString, Vec<u8>)]) -> Vec<ItemPlace> {
    item_places(files, |parsed, _| parsed.tests.clone())
}

/// The items `items_of` gives of each of `files`, taken as what [`parse`] reads of it, nothing for one it cannot, and
/// its source, from each crate root the file is reached from.
fn item_places(files: &[(OsString, Vec<u8>)], items_of: impl Fn(&Parsed, &[u8]) -> Vec<InFile>) -> Vec<ItemPlace> {
    let (parsed, tree) = module_tree(files);
    let unread = Parsed::default();
    let mut out = vec![];
    for (i, (file, source)) in files.iter().enumerate() {
        let items = items_of(parsed[i].as_ref().unwrap_or(&unread), source);
        for ((root, own), _) in &tree.of_file[i] {
            let root = &files[tree.files[&(*root, vec![])]].0;
            out.extend(items.iter().map(|item| ItemPlace {
                root: root.clone(),
                path: [&own[..], &item.path].concat().join("::"),
                file: file.clone(),
                bytes: item.bytes.clone(),
            }));
        }
    }
    out
}

/// A module as the file that holds it, by its index among a tree's files, and the inline modules of that file it is,
/// outermost first: none for the file's own module.
pub(crate) type FileModule = (usize, Vec<String>);

/// The modules a path names, for the paths of `files`, each Rust file of one tree as [`imports`] takes them: the
/// returned function takes the index in `files` of the file a path is written in, the inline modules it sits in,
/// outermost first, and its segments ([`segments`]), and gives each module of the tree the path is. A path is read as
/// the 2018 edition reads a `use`, from the module it is written in unless it opens with `crate`, `self` or `super`,
/// but not through what a `use` binds. It names no module when it leaves the crate, or names an item in a module; it
/// names several when crate roots share the file it is written in, and when several files are declared by one name, as
/// one for each platform.
pub(crate) fn named_modules(
    files: &[(OsString, Vec<u8>)],
) -> impl Fn(usize, &[String], &[String]) -> BTreeSet<FileModule> {
    let (parsed, tree) = module_tree(files);
    // Each module path's modules: several where a `cfg` picks one of several files declared by one name.
    let mut at: HashMap<Module, BTreeSet<FileModule>> = HashMap::new();
    for (file, places) in tree.of_file.iter().enumerate() {
        let inline = parsed[file].iter().flat_map(|p| p.inline.iter().map(|m| m.path.clone()));
        for scope in inline.chain([vec![]]) {
            for ((root, own), _) in places {
                at.entry((*root, [&own[..], &scope[..]].concat())).or_default().insert((file, scope.clone()));
            }
        }
    }
    move |file, scope, segments| {
        let named = |(root, own): &Module| at.get(&(*root, from_root(own, scope, segments)?.0));
        tree.of_file[file].iter().filter_map(|(module, _)| named(module)).flatten().cloned().collect()
    }
}

/// Each of `files`, each Rust file of one tree as [`imports`] takes them, as [`parse`] reads it, in their order, and the
/// modules they make.
fn module_tree(files: &[(OsString, Vec<u8>)]) -> (Vec<Option<Parsed>>, ModuleTree) {
    let parsed: Vec<Option<Parsed>> = files.iter().map(|(_, source)| parse(source)).collect();
    let paths: Vec<PathBuf> = files.iter().map(|(path, _)| normal(Path::new(path))).collect();
    let tree = ModuleTree::of(&paths, &parsed);
    (parsed, tree)
}

/// What [`imports`] reads of one file.
#[derive(Default)]
struct Parsed {
    /// Its `mod x;` declarations, those of inline modules too.
    declarations: Vec<Declaration>,
    /// Its inline modules.
    inline: Vec<InFile>,
    /// The fns [`test_places`] gives.
    tests: Vec<InFile>,
    /// Its paths outside test code that start at `crate`, `self` or `super`.
    paths: Vec<UsedPath>,
    /// Whether it opens with `#![cfg(test)]`, so that the whole of it is test code.
    test_only: bool,
}

impl Parsed {
    /// Adds to [`Parsed::paths`] the path `segments`, written in the inline modules `scope` at `line` of `statement`,
    /// where it starts at `crate`, `self` or `super`, the only paths [`imports`] reads.
    fn add_path(&mut self, scope: &[String], segments: Vec<String>, line: u32, statement: RangeInclusive<u32>) {
        if segments.first().is_some_and(|s| matches!(s.as_str(), "crate" | "self" | "super")) {
            self.paths.push(UsedPath { scope: scope.to_vec(), segments, line, statement });
        }
    }
}

/// An item of a file.
#[derive(Clone)]
struct InFile {
    /// Its path within the file, outermost first; empty for the file's own module.
    path: Vec<String>,
    /// As [`ItemPlace::bytes`].
    bytes: Range<usize>,
}

impl InFile {
    /// The item `node`, whose path within its file is `path`.
    fn of(node: Node, path: Vec<String>) -> InFile {
        let start = preceding_attributes(node).first().unwrap_or(&node).start_byte();
        InFile { path, bytes: start..node.end_byte() }
    }
}

/// A `mod x;` declaration, of a module whose body is another file.
struct Declaration {
    /// The inline modules it sits in, outermost first.
    scope: Vec<String>,
    name: String,
    /// Its `#[path = "..."]`'s file, relative to the declaring file's directory; None without one, or inside an inline
    /// module, where rustc reads it from elsewhere.
    path: Option<String>,
    /// Whether it, or an inline module it sits in, is marked `#[cfg(test)]`.
    test: bool,
}

/// A path as an import names it.
struct UsedPath {
    /// The inline modules it is written in, outermost first.
    scope: Vec<String>,
    /// Its segments, `crate`, `self` or `super` first.
    segments: Vec<String>,
    line: u32,
    /// The lines of the `use` declaration, or of the path in code, that writes it.
    statement: RangeInclusive<u32>,
}

/// The file `source`, read as [`imports`] reads it; None where it is not UTF-8 or does not parse.
fn parse(source: &[u8]) -> Option<Parsed> {
    let tree = parse_whole(source)?;
    let root = tree.root_node();
    let text = Text::of_file(source);
    let test = opens_test_only(root, text);
    let mut out = Parsed { test_only: test, ..Parsed::default() };
    walk(root, text, &mut vec![], test, &mut out);
    Some(out)
}

/// Adds to `out` what `node` and below declare, test and import, `scope` being the inline modules it sits in and `test`
/// whether it is test code.
fn walk(node: Node, text: Text, scope: &mut Vec<String>, test: bool, out: &mut Parsed) {
    match node.kind() {
        "mod_item" => {
            let name = node.child_by_field_name("name").map(|n| unraw(text.of(n)).to_string()).unwrap_or_default();
            let Some(body) = node.child_by_field_name("body") else {
                let path = scope.is_empty().then(|| path_attribute(node, text)).flatten();
                out.declarations.push(Declaration { scope: scope.clone(), name, path, test });
                return;
            };
            let test = test || opens_test_only(body, text);
            scope.push(name);
            out.inline.push(InFile::of(node, scope.clone()));
            walk(body, text, scope, test, out);
            scope.pop();
        }
        "function_item" => {
            let held_by = node.parent().and_then(|list| list.parent().map_or(Some(list), Some));
            let in_module = held_by.is_none_or(|n| matches!(n.kind(), "mod_item" | "source_file"));
            let names = || preceding_attributes(node).into_iter().filter_map(|a| attribute_name(a, text));
            if in_module && names().any(|name| name == "test" || may_parametrize(&name)) {
                let name = node.child_by_field_name("name").map(|n| unraw(text.of(n)).to_string());
                out.tests.push(InFile::of(node, scope.iter().cloned().chain(name).collect()));
            }
            walk_children(node, text, scope, test, out);
        }
        "use_declaration" if !test => {
            if let Some(argument) = node.child_by_field_name("argument") {
                use_tree(argument, text, &[], &mut |segments, line| out.add_path(scope, segments, line, lines(node)));
            }
        }
        "scoped_identifier" | "scoped_type_identifier" if !test => match segments(node, text) {
            Some(segments) => out.add_path(scope, segments, end_line(node), lines(node)),
            None => walk_children(node, text, scope, test, out),
        },
        "use_declaration"
        | "scoped_identifier"
        | "scoped_type_identifier"
        | "attribute_item"
        | "inner_attribute_item"
        | "visibility_modifier" => {}
        _ => walk_children(node, text, scope, test, out),
    }
}

/// [`walk`]s each of `node`'s named children in order, as test code where `test` or where an attribute right before
/// it holds only under `cfg(test)`: tree-sitter makes an item's outer attributes its siblings.
fn walk_children(node: Node, text: Text, scope: &mut Vec<String>, test: bool, out: &mut Parsed) {
    let mut marked = false;
    for child in named(node) {
        match child.kind() {
            "attribute_item" => marked |= holds_only_under_test(child, text),
            "line_comment" | "block_comment" => {}
            _ => {
                walk(child, text, scope, test || marked, out);
                marked = false;
            }
        }
    }
}

/// Calls `leaf` with each path the `use` tree `node` brings in, `prefix` before it, and the line of the path's last
/// segment. A `self` in a list is the path the list follows; a glob is the path it follows.
fn use_tree(node: Node, text: Text, prefix: &[String], leaf: &mut dyn FnMut(Vec<String>, u32)) {
    let joined = |path: Option<Node>| -> Option<Vec<String>> {
        let mut out = prefix.to_vec();
        out.extend(segments(path?, text)?);
        Some(out)
    };
    match node.kind() {
        "scoped_use_list" => {
            let Some(path) = joined(node.child_by_field_name("path")) else { return };
            if let Some(list) = node.child_by_field_name("list") {
                use_tree(list, text, &path, leaf);
            }
        }
        "use_list" => named(node).into_iter().for_each(|child| use_tree(child, text, prefix, leaf)),
        "use_as_clause" => {
            if let Some(path) = node.child_by_field_name("path") {
                use_tree(path, text, prefix, leaf);
            }
        }
        "use_wildcard" => match first_held(node) {
            Some(path) => use_tree(path, text, prefix, leaf),
            None if !prefix.is_empty() => leaf(prefix.to_vec(), end_line(node)),
            None => {}
        },
        _ => {
            let Some(mut path) = joined(Some(node)) else { return };
            if path.len() > 1 && path.last().is_some_and(|s| s == "self") {
                path.pop();
            }
            leaf(path, end_line(node));
        }
    }
}

/// The segments of the plain path `node`, unraw, outermost first, an empty one first for a path that opens with `::`;
/// None for one with a generic or a bracketed type in it, or a macro's metavariable.
pub(crate) fn segments(node: Node, text: Text) -> Option<Vec<String>> {
    match node.kind() {
        "scoped_identifier" | "scoped_type_identifier" => {
            let mut out = match node.child_by_field_name("path") {
                Some(path) => segments(path, text)?,
                None => vec![String::new()],
            };
            out.push(unraw(text.of(node.child_by_field_name("name")?)).to_string());
            Some(out)
        }
        "identifier" | "type_identifier" | "crate" | "self" | "super" => Some(vec![unraw(text.of(node)).to_string()]),
        _ => None,
    }
}

/// The line, from 1, `node` ends on, where the last segment of a path is.
fn end_line(node: Node) -> u32 {
    parse_tree::line_of(node.end_position().row)
}

/// The lines, from 1, `node` starts and ends on.
fn lines(node: Node) -> RangeInclusive<u32> {
    parse_tree::line(node)..=end_line(node)
}

/// The value of `#[path = "..."]` on the declaration `node`, without its quotes.
fn path_attribute(node: Node, text: Text) -> Option<String> {
    preceding_attributes(node).into_iter().find_map(|item| {
        let attribute = named(item).into_iter().find(|c| c.kind() == "attribute")?;
        let is_path = attribute.named_child(0).is_some_and(|p| text.of(p) == "path");
        let literal = attribute.child_by_field_name("value").filter(|v| is_path && v.kind() == "string_literal")?;
        Some(text.of(literal).trim_matches('"').to_string())
    })
}

/// `path` with its `.` components dropped and each `..` taking the one before it away.
fn normal(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

/// A module of the tree: the crate root it is reached from, by its index among the roots, and its path from there,
/// outermost first.
type Module = (usize, Vec<String>);

/// The modules a tree's files make.
struct ModuleTree {
    /// Each file's modules, by the file's index, with whether only test code declares it there; none for a file no
    /// crate root reaches, which only a `mod` declaration that loops back can leave.
    of_file: Vec<Vec<(Module, bool)>>,
    /// The file of each module, inline ones too.
    files: HashMap<Module, usize>,
}

impl ModuleTree {
    /// The modules of `paths`, the files' paths normalized, which `parsed` holds the declarations of, by index.
    fn of(paths: &[PathBuf], parsed: &[Option<Parsed>]) -> ModuleTree {
        let index: HashMap<&Path, usize> = paths.iter().enumerate().map(|(i, p)| (p.as_path(), i)).collect();
        let declared = |i: usize, beside: bool| -> Vec<(usize, &Declaration)> {
            let Some(parsed) = &parsed[i] else { return vec![] };
            parsed.declarations.iter().filter_map(|d| Some((declared_file(&paths[i], beside, d, &index)?, d))).collect()
        };
        // A crate root is a file no declaration reaches, wherever the declaring file has its modules.
        let reached: HashSet<usize> = (0..paths.len())
            .flat_map(|i| [true, false].map(|beside| declared(i, beside)))
            .flatten()
            .map(|(f, _)| f)
            .collect();
        let mut roots: VecDeque<usize> = (0..paths.len()).filter(|i| !reached.contains(i)).collect();
        let mut tree = ModuleTree { of_file: vec![vec![]; paths.len()], files: HashMap::new() };
        let mut root = 0;
        while let Some(file) = roots.pop_front() {
            tree.add_crate(root, file, parsed, &declared);
            root += 1;
            // A file only declarations that loop back reach is a crate root of its own.
            if roots.is_empty() {
                roots.extend((0..paths.len()).find(|&i| tree.of_file[i].is_empty()));
            }
        }
        tree
    }

    /// Adds the modules of crate root `root`, whose file is `file`: each file its `mod` declarations reach, as
    /// `declared` gives a file's (the declared file and the declaration, looked for beside the file when asked),
    /// and each inline module of those, by `parsed`, the files' parses. A file reached twice is a module of the first
    /// path only, unless only test code declares it there and a later path is code: it is then a module of both.
    fn add_crate<'p>(
        &mut self,
        root: usize,
        file: usize,
        parsed: &'p [Option<Parsed>],
        declared: &dyn Fn(usize, bool) -> Vec<(usize, &'p Declaration)>,
    ) {
        // Each file to take in: its module path, whether only test code declares it, and whether its modules lie
        // beside it, which rustc decides by how a file is reached: a crate root, or by a `#[path]`.
        let mut queue = VecDeque::from([(file, vec![], false, true)]);
        // Each file reached, with whether only test code declares it by every path it was taken in at. A file is taken
        // in again only to make it code, so each is taken in twice at most, though `#[path]` declarations loop.
        let mut seen: HashMap<usize, bool> = HashMap::new();
        while let Some((file, path, test, beside)) = queue.pop_front() {
            if seen.get(&file).is_some_and(|&only_test| test || !only_test) {
                continue;
            }
            seen.insert(file, test);
            for (child, d) in declared(file, beside) {
                let mut child_path = path.clone();
                child_path.extend(d.scope.iter().cloned());
                child_path.push(d.name.clone());
                queue.push_back((child, child_path, test || d.test, d.path.is_some()));
            }
            for inline in parsed[file].iter().flat_map(|p| &p.inline) {
                let mut inline_path = path.clone();
                inline_path.extend(inline.path.iter().cloned());
                self.files.insert((root, inline_path), file);
            }
            self.files.insert((root, path.clone()), file);
            self.of_file[file].push(((root, path), test));
        }
    }

    /// The imports of `files[i]`, whose parse is `parsed`, as [`imports`] has them.
    fn imports(&self, i: usize, parsed: Option<&Parsed>, files: &[(OsString, Vec<u8>)]) -> Vec<Import> {
        let Some(parsed) = parsed else { return vec![] };
        let mut found = BTreeSet::new();
        let mut out = vec![];
        for ((root, own), _) in self.of_file[i].iter().filter(|(_, test)| !test) {
            for used in &parsed.paths {
                let Some(target) = self.resolve(*root, own, used) else { continue };
                if found.insert((target, used.line)) {
                    let statement = used.statement.clone();
                    out.push(Import { module: files[target].0.clone(), line: used.line, statement, deferred: false });
                }
            }
        }
        out
    }

    /// The file `used`, a path of the file of module `own` of crate root `root`, imports; None for its own, one it
    /// holds or that holds it, and for a path that names no module of the root.
    fn resolve(&self, root: usize, own: &[String], used: &UsedPath) -> Option<usize> {
        let (path, at) = from_root(own, &used.scope, &used.segments)?;
        let (named, file) = (at..=path.len()).rev().find_map(|n| {
            let named = &path[..n];
            self.files.get(&(root, named.to_vec())).map(|&file| (named, file))
        })?;
        // The target file's module of the root that the path reaches it by, which an inline module the path names
        // lies in: a file taken in by two declarations has two.
        let ((_, target), _) = self.of_file[file].iter().find(|((r, m), _)| *r == root && named.starts_with(m))?;
        let nested = own.starts_with(target) || target.starts_with(own);
        (!nested).then_some(file)
    }
}

/// The path from the crate root of what `segments` names, written in the inline modules `scope` of the module `own`,
/// with how many of its first segments are the module it is read from, `own` and `scope` but for a leading `crate`,
/// `self` or `super`. None where a `super` rises above the crate root.
fn from_root(own: &[String], scope: &[String], segments: &[String]) -> Option<(Vec<String>, usize)> {
    let mut path: Vec<String> = own.iter().chain(scope).cloned().collect();
    let mut rest = segments;
    if rest.first().is_some_and(|s| s == "crate") {
        path.clear();
        rest = &rest[1..];
    }
    while let Some((first, after)) = rest.split_first() {
        match first.as_str() {
            "self" => {}
            "super" => {
                path.pop()?;
            }
            _ => break,
        }
        rest = after;
    }
    let at = path.len();
    path.extend(rest.iter().cloned());
    Some((path, at))
}

/// The index of the file the declaration `d` in the file `path` names, its modules lying beside it when `beside`, as
/// a `mod.rs`'s do whatever it says, and otherwise below the directory of its own name;
/// None when `index`, the tree's files by normalized path, has none.
fn declared_file(path: &Path, beside: bool, d: &Declaration, index: &HashMap<&Path, usize>) -> Option<usize> {
    let parent = path.parent().unwrap_or(Path::new(""));
    if let Some(attribute) = &d.path {
        return index.get(normal(&parent.join(attribute)).as_path()).copied();
    }
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or_default();
    let mut dir = if beside || stem == "mod" { parent.to_path_buf() } else { parent.join(stem) };
    dir.extend(&d.scope);
    [dir.join(format!("{}.rs", d.name)), dir.join(&d.name).join("mod.rs")]
        .iter()
        .find_map(|candidate| index.get(candidate.as_path()).copied())
}
