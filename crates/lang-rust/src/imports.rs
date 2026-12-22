//! The imports between a tree's Rust files: each path of a `use`, or of code, that starts at `crate`, `self` or
//! `super`, resolved through the tree's module tree to the file that holds the module it names; and the files of that
//! tree that only test code takes in.

use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::ffi::{OsStr, OsString};
use std::ops::RangeInclusive;
use std::path::{Component, Path, PathBuf};

use model::{Import, ImportGraph};
use tree_sitter::Node;

use crate::syntax::{
    first_held, holds_only_under_test, may_leave_out, named, opens_optional, opens_test_only, parse_whole,
    preceding_attributes, unraw, Text,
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
    let parsed: Vec<Option<Parsed>> = files.iter().map(|(_, source)| parse(source)).collect();
    let paths: Vec<PathBuf> = files.iter().map(|(path, _)| normal(Path::new(path))).collect();
    let tree = ModuleTree::of(&paths, &parsed);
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
    let parsed: Vec<Option<Parsed>> = files.iter().map(|(_, source)| parse(source)).collect();
    let paths: Vec<PathBuf> = files.iter().map(|(path, _)| normal(Path::new(path))).collect();
    let tree = ModuleTree::of(&paths, &parsed);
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
    let parsed: Vec<Option<Parsed>> = files.iter().map(|(_, source)| parse(source)).collect();
    let paths: Vec<PathBuf> = files.iter().map(|(path, _)| normal(Path::new(path))).collect();
    let tree = ModuleTree::of(&paths, &parsed);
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
    let parsed: Vec<Option<Parsed>> = files.iter().map(|(_, source)| parse(source)).collect();
    let paths: Vec<PathBuf> = files.iter().map(|(path, _)| normal(Path::new(path))).collect();
    let tree = ModuleTree::of(&paths, &parsed);
    let root_file = |root: usize| &files[tree.files[&(root, vec![])]].0;
    let places = |i: usize| tree.of_file[i].iter().map(|((root, path), _)| (root_file(*root).clone(), path.clone()));
    (0..files.len()).map(|i| (files[i].0.clone(), places(i).collect())).collect()
}

/// The modules of `files`, each Rust file of one tree as [`imports`] takes them, that every test build of their crate
/// holds, inline ones too: each one's crate root's file, by its path in `files`, and its path from that root, outermost
/// first, as [`modules`] gives a file's. A module is left out when it, a module around it or the crate root's file is
/// marked by a `cfg` other than `cfg(test)`, whatever its predicate, or by a `cfg_attr` that can add one.
pub fn always_built_modules(files: &[(OsString, Vec<u8>)]) -> HashSet<(OsString, Vec<String>)> {
    let parsed: Vec<Option<Parsed>> = files.iter().map(|(_, source)| parse(source)).collect();
    let paths: Vec<PathBuf> = files.iter().map(|(path, _)| normal(Path::new(path))).collect();
    let tree = ModuleTree::of(&paths, &parsed);
    let root_file = |root: usize| files[tree.files[&(root, vec![])]].0.clone();
    tree.always_built.iter().map(|(root, path)| (root_file(*root), path.clone())).collect()
}

/// What [`imports`] reads of one file.
#[derive(Default)]
struct Parsed {
    /// Its `mod x;` declarations, those of inline modules too.
    declarations: Vec<Declaration>,
    /// The path within the file, outermost first, of each of its inline modules, with whether a `cfg` in the file may
    /// leave it out ([`Marks::optional`]).
    inline: Vec<(Vec<String>, bool)>,
    /// Its paths outside test code that start at `crate`, `self` or `super`.
    paths: Vec<UsedPath>,
    /// Whether it opens with `#![cfg(test)]`, so that the whole of it is test code.
    test_only: bool,
    /// Whether it opens with another `cfg`, which may leave the whole of it out ([`Marks::optional`]).
    optional: bool,
}

/// What the `cfg`s on an item, and on those around it in its file, say of when it is built.
#[derive(Clone, Copy)]
struct Marks {
    /// Only under `cfg(test)`, so that it is test code.
    test: bool,
    /// Perhaps not in every test build ([`may_leave_out`]).
    optional: bool,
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

/// A `mod x;` declaration, of a module whose body is another file.
struct Declaration {
    /// The inline modules it sits in, outermost first.
    scope: Vec<String>,
    name: String,
    /// Its `#[path = "..."]`'s file, relative to the declaring file's directory; None without one, or inside an inline
    /// module, where rustc reads it from elsewhere.
    path: Option<String>,
    /// Its own `cfg`s and those of what it sits in.
    marks: Marks,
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
    let marks = Marks { test: opens_test_only(root, text), optional: opens_optional(root, text) };
    let mut out = Parsed { test_only: marks.test, optional: marks.optional, ..Parsed::default() };
    walk(root, text, &mut vec![], marks, &mut out);
    Some(out)
}

/// Adds to `out` what `node` and below declare and import, `scope` being the inline modules it sits in and `marks` its
/// `cfg`s.
fn walk(node: Node, text: Text, scope: &mut Vec<String>, marks: Marks, out: &mut Parsed) {
    match node.kind() {
        "mod_item" => {
            let name = node.child_by_field_name("name").map(|n| unraw(text.of(n)).to_string()).unwrap_or_default();
            let Some(body) = node.child_by_field_name("body") else {
                let path = scope.is_empty().then(|| path_attribute(node, text)).flatten();
                out.declarations.push(Declaration { scope: scope.clone(), name, path, marks });
                return;
            };
            let marks = Marks {
                test: marks.test || opens_test_only(body, text),
                optional: marks.optional || opens_optional(body, text),
            };
            scope.push(name);
            out.inline.push((scope.clone(), marks.optional));
            walk(body, text, scope, marks, out);
            scope.pop();
        }
        "use_declaration" if !marks.test => {
            if let Some(argument) = node.child_by_field_name("argument") {
                use_tree(argument, text, &[], &mut |segments, line| out.add_path(scope, segments, line, lines(node)));
            }
        }
        "scoped_identifier" | "scoped_type_identifier" if !marks.test => match segments(node, text) {
            Some(segments) => out.add_path(scope, segments, end_line(node), lines(node)),
            None => walk_children(node, text, scope, marks, out),
        },
        "use_declaration"
        | "scoped_identifier"
        | "scoped_type_identifier"
        | "attribute_item"
        | "inner_attribute_item"
        | "visibility_modifier" => {}
        _ => walk_children(node, text, scope, marks, out),
    }
}

/// [`walk`]s each of `node`'s named children in order, `marks` being `node`'s `cfg`s, to which each child adds those
/// right before it: tree-sitter makes an item's outer attributes its siblings.
fn walk_children(node: Node, text: Text, scope: &mut Vec<String>, marks: Marks, out: &mut Parsed) {
    let mut own = marks;
    for child in named(node) {
        match child.kind() {
            "attribute_item" => {
                own.test |= holds_only_under_test(child, text);
                own.optional |= may_leave_out(child, text);
            }
            "line_comment" | "block_comment" => {}
            _ => {
                walk(child, text, scope, own, out);
                own = marks;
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

/// The segments of the plain path `node`, unraw, outermost first; None for one with a generic or a bracketed type in
/// it, or a macro's metavariable.
fn segments(node: Node, text: Text) -> Option<Vec<String>> {
    match node.kind() {
        "scoped_identifier" | "scoped_type_identifier" => {
            let mut out = segments(node.child_by_field_name("path")?, text)?;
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
    /// Those of `files` no `cfg` may leave out of a test build, as [`always_built_modules`] says.
    always_built: HashSet<Module>,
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
        let mut tree =
            ModuleTree { of_file: vec![vec![]; paths.len()], files: HashMap::new(), always_built: HashSet::new() };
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
        // Each file to take in: its module path, the `cfg`s of the declarations that reach it, and whether its modules
        // lie beside it, which rustc decides by how a file is reached: a crate root, or by a `#[path]`.
        let mut queue = VecDeque::from([(file, vec![], Marks { test: false, optional: false }, true)]);
        // Each file reached, with whether only test code declares it by every path it was taken in at. A file is taken
        // in again only to make it code, so each is taken in twice at most, though `#[path]` declarations loop.
        let mut seen: HashMap<usize, bool> = HashMap::new();
        while let Some((file, path, Marks { test, optional }, beside)) = queue.pop_front() {
            if seen.get(&file).is_some_and(|&only_test| test || !only_test) {
                continue;
            }
            seen.insert(file, test);
            let optional = optional || parsed[file].as_ref().is_some_and(|p| p.optional);
            for (child, d) in declared(file, beside) {
                let mut child_path = path.clone();
                child_path.extend(d.scope.iter().cloned());
                child_path.push(d.name.clone());
                let marks = Marks { test: test || d.marks.test, optional: optional || d.marks.optional };
                queue.push_back((child, child_path, marks, d.path.is_some()));
            }
            for (inline, inline_optional) in parsed[file].iter().flat_map(|p| &p.inline) {
                let mut inline_path = path.clone();
                inline_path.extend(inline.iter().cloned());
                if !inline_optional && !optional {
                    self.always_built.insert((root, inline_path.clone()));
                }
                self.files.insert((root, inline_path), file);
            }
            if !optional {
                self.always_built.insert((root, path.clone()));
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
        let mut path: Vec<String> = own.iter().chain(&used.scope).cloned().collect();
        let mut rest = used.segments.as_slice();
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
