//! What a base of a Python class can be, by what the files of its tree bind its name to: the one class the tree leaves
//! no doubt it is ([`Tree::told`]), or else every name a class it may be goes by ([`Tree::names`]).

use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::path::Path;

use tree_sitter::Node;

use crate::binds::{binds, deleted, stored, How};
use crate::imports::{imported_name, module_path, module_statements, ROOTS};
use crate::syntax::{assigned, below, decorated, dotted_name, fields, named, Text};

/// A name as code writes it, by its parts, never none: [`m`, `C`] for `m.C`.
pub type Name = Vec<String>;

/// Each name in `node`, a dotted one whole; of an attribute of any other expression, as `f().C`, the attribute's own.
pub fn mentioned(node: Node, text: Text) -> Vec<Name> {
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

/// The Python files of a tree, by what their names are bound to.
pub struct Tree<'f> {
    /// What each module read binds ([`Tree::add`]), by its file.
    modules: HashMap<&'f Path, Module>,
    /// Every file of the tree with the parts of its module path, by the last of them. A package's is its directory's.
    files: HashMap<String, Vec<(Name, &'f Path)>>,
    /// Every attribute some file assigns to or deletes, as `C` in `m.C = D`, but those of `self` and `cls`: a module's
    /// own code does not tell what such a name of it is.
    set_as_attributes: HashSet<String>,
    /// Every attribute of `self` or `cls` some file assigns to or deletes: a name of a class, not of a module.
    set_on_classes: HashSet<String>,
}

/// What a module's code binds.
struct Module {
    /// Each binding of a name in the file, in whatever scope: a name bound once is bound so wherever the file reads it.
    bindings: HashMap<String, Vec<Binding>>,
    /// The module each `from … import *` reads; None for one above the tree's top.
    stars: Vec<Option<ModuleName>>,
    /// Whether the whole file could be read, so that `bindings` and `stars` hold all of them.
    whole: bool,
}

/// One binding of a name.
struct Binding {
    to: Bound,
    /// Whether a statement of the module itself makes it, one of [`module_statements`].
    at_top: bool,
}

/// What a binding gives its name.
enum Bound {
    /// The undecorated class of this number, as [`Tree::add`] was given it.
    Class(usize),
    /// `import a.b as name`: the module.
    Module(ModuleName),
    /// `import a.b`, which binds `a`: the module `a.b` is reached by its whole name.
    Package(ModuleName),
    /// `from m import n`, as (m, n), under n or another name; None for an m above the tree's top.
    From(Option<ModuleName>, String),
    /// An assignment to the name alone, by the names on its right side.
    Assigned(Vec<Name>),
    /// Anything else: a def, a decorated class, an assignment to several names or by `:=`, a loop, a parameter, a
    /// `del`.
    Other,
}

/// A module as an import statement names it.
#[derive(Clone)]
struct ModuleName {
    /// The parts of its dotted name, for a relative import after those of the directory it starts from, so that they
    /// are its whole path from the tree's top.
    parts: Name,
    relative: bool,
}

impl ModuleName {
    /// The module `m` of the `from m import …` statement `statement`, in the file at `file`; None for one above the
    /// tree's top.
    fn of_from_import(statement: Node, file: &Path, text: Text) -> Option<ModuleName> {
        let module = statement.child_by_field_name("module_name")?;
        let written = text.of(module);
        let dotted = written.trim_start_matches('.');
        let relative = module.kind() == "relative_import";
        let mut parts: Name = vec![];
        if relative {
            parts.extend(file.parent()?.iter().map(|part| part.to_string_lossy().into_owned()));
            // One dot is the file's own directory.
            let up = (written.len() - dotted.len()).saturating_sub(1);
            parts.truncate(parts.len().checked_sub(up)?);
        }
        parts.extend(dotted.split('.').map(|part| part.trim().to_string()).filter(|part| !part.is_empty()));
        Some(ModuleName { parts, relative })
    }

    /// The module `name` in this one, a package.
    fn within(&self, name: &str) -> ModuleName {
        ModuleName { parts: [&self.parts[..], &[name.to_string()]].concat(), relative: self.relative }
    }
}

impl<'f> Tree<'f> {
    /// The tree of `files`, (path from the tree's top level, bytes) each, no module of it read yet.
    pub fn of(files: &'f [(OsString, Vec<u8>)]) -> Tree<'f> {
        let mut by_last: HashMap<String, Vec<(Name, &Path)>> = HashMap::new();
        for path in files.iter().map(|(path, _)| Path::new(path)) {
            let parts = module_path(path);
            by_last.entry(parts.last().cloned().unwrap_or_default()).or_default().push((parts, path));
        }
        Tree {
            modules: HashMap::new(),
            files: by_last,
            set_as_attributes: HashSet::new(),
            set_on_classes: HashSet::new(),
        }
    }

    /// Reads the module at `file`, whose tree is `root`: `whole` says whether that is all of its code, and `classes`
    /// numbers its class definitions, by the ids of their nodes.
    pub fn add(&mut self, file: &'f Path, root: Node, text: Text, whole: bool, classes: &HashMap<usize, usize>) {
        let at_top: HashSet<usize> = module_statements(root, text).iter().map(Node::id).collect();
        let mut module = Module { bindings: HashMap::new(), stars: vec![], whole };
        for node in below(root) {
            self.note_set_attributes(node, text);
            let at_top = at_top.contains(&node.id());
            let deleted = deleted(node, text).into_iter().map(|name| (name.to_string(), Bound::Other));
            for (name, to) in deleted.chain(bindings(node, file, text, classes)) {
                module.bindings.entry(name).or_default().push(Binding { to, at_top });
            }
            if node.kind() == "import_from_statement" && fields(node, "name").is_empty() {
                module.stars.push(ModuleName::of_from_import(node, file, text));
            }
        }
        self.modules.insert(file, module);
    }

    /// Adds each attribute that `node` itself assigns to or deletes to those the tree sets.
    fn note_set_attributes(&mut self, node: Node, text: Text) {
        for target in stored(node).into_iter().filter(|target| target.kind() == "attribute") {
            let part = |field: &str| target.child_by_field_name(field).map_or("", |part| text.of(part));
            let set = match part("object") {
                "self" | "cls" => &mut self.set_on_classes,
                _ => &mut self.set_as_attributes,
            };
            set.insert(part("attribute").to_string());
        }
    }

    /// The class that `name` is in the statements of the module at `file` itself, where the tree leaves no doubt of
    /// it; else None. There is no doubt where each name on the way is bound once in the whole of its file, by an
    /// undecorated class or an import of the module itself, in a file with no `*` import and all of it read; where
    /// each module imported is one file of the tree's, at its top or in `src`, and no other could be it from another
    /// directory of `sys.path`; and where no file assigns to an attribute of such a name, but one of `self` or `cls`.
    pub fn told(&self, file: &Path, name: &[String]) -> Option<usize> {
        let mut at = (file, name.to_vec());
        // Imports can lead round in a circle.
        let mut seen = HashSet::new();
        while seen.insert(at.clone()) {
            let (file, name) = at;
            let (first, rest) = name.split_first()?;
            let module = self.modules.get(file).filter(|module| module.whole && module.stars.is_empty())?;
            let [Binding { to, at_top: true }] = &module.bindings.get(first)?[..] else { return None };
            if name.iter().any(|part| self.set_as_attributes.contains(part)) {
                return None;
            }
            at = match to {
                Bound::Class(class) => return rest.is_empty().then_some(*class),
                Bound::Module(module) => (self.reached(module)?, rest.to_vec()),
                Bound::Package(module) => (self.reached(module)?, name.strip_prefix(&module.parts[..])?.to_vec()),
                Bound::From(package, own) => {
                    let package = package.as_ref()?;
                    let submodule = package.within(own);
                    if self.may_be(&submodule).is_empty() {
                        (self.sole(package)?, [std::slice::from_ref(own), rest].concat())
                    } else {
                        (self.unbound_in(package, own).then(|| self.sole(&submodule))??, rest.to_vec())
                    }
                }
                Bound::Assigned(_) | Bound::Other => return None,
            };
        }
        None
    }

    /// Whether some file of the tree assigns to or deletes an attribute `name`, whatever it is an attribute of, as
    /// `C.f = g` and `self.f = g` do f.
    pub fn sets_attribute(&self, name: &str) -> bool {
        self.set_as_attributes.contains(name) || self.set_on_classes.contains(name)
    }

    /// Every name by which a class may go that is one of `mentions`, names in a base list of the module at `file`, or
    /// that a call on them gives: the parts of each, and of each name that an import, or an assignment to that name
    /// alone, anywhere in the file binds one from, and so on through every file of the tree that an import may read.
    /// An assignment is followed for the whole of a name, not for an attribute of what it binds.
    pub fn names(&self, file: &'f Path, mentions: Vec<Name>) -> HashSet<String> {
        let mut out = HashSet::new();
        let mut todo: Vec<(&Path, Name)> = mentions.into_iter().map(|name| (file, name)).collect();
        // No lead is longer than a name the code writes, so a circle of bindings closes.
        let mut seen = HashSet::new();
        while let Some((file, name)) = todo.pop() {
            if !seen.insert((file, name.clone())) {
                continue;
            }
            out.extend(name.iter().cloned());
            let (Some(module), Some((first, rest))) = (self.modules.get(file), name.split_first()) else { continue };
            for star in module.stars.iter().flatten() {
                todo.extend(self.leads(star, &name));
            }
            for Binding { to, .. } in module.bindings.get(first).into_iter().flatten() {
                if let Bound::From(_, own) = to {
                    // Where the tree has no such module, the name is still the one its class goes by.
                    out.insert(own.clone());
                }
                todo.extend(self.leads_of_binding(to, file, first, rest));
            }
        }
        out
    }

    /// Where the name `first`, bound by `to` in the module at `file`, may lead when `rest`, the parts after it, are
    /// read of it: files of the tree, each with the name to look up in it.
    fn leads_of_binding(&self, to: &Bound, file: &'f Path, first: &str, rest: &[String]) -> Vec<(&'f Path, Name)> {
        match to {
            Bound::Module(module) => self.leads(module, rest),
            Bound::Package(_) => self.leads(&ModuleName { parts: vec![first.to_string()], relative: false }, rest),
            Bound::From(Some(package), own) => self.leads(package, &[std::slice::from_ref(own), rest].concat()),
            Bound::Assigned(names) if rest.is_empty() => names.iter().map(|name| (file, name.clone())).collect(),
            Bound::From(None, _) | Bound::Class(_) | Bound::Assigned(_) | Bound::Other => vec![],
        }
    }

    /// Where `name`, read as an attribute of `module`, may lead: to that name there, and, as its first parts may be
    /// submodules, to what is left of it in each of those. Each lead is a file of the tree and the name to look up in
    /// it.
    fn leads(&self, module: &ModuleName, name: &[String]) -> Vec<(&'f Path, Name)> {
        let mut module = module.clone();
        let mut out = vec![];
        for (k, part) in name.iter().enumerate() {
            out.extend(self.may_be(&module).into_iter().map(|file| (file, name[k..].to_vec())));
            module = module.within(part);
        }
        out
    }

    /// Every file of the tree that `module` may be: of a relative import, the one at its place, or two, a module and a
    /// package; of an absolute one, each whose path ends as its name, since any directory may be on `sys.path`, as
    /// pytest puts there that of a test file with no package around it.
    fn may_be(&self, module: &ModuleName) -> Vec<&'f Path> {
        let last = module.parts.last().map_or("", String::as_str);
        let named_so = self.files.get(last).into_iter().flatten();
        let is_it = |path: &Name| if module.relative { *path == module.parts } else { path.ends_with(&module.parts) };
        named_so.filter(|(path, _)| is_it(path)).map(|(_, file)| *file).collect()
    }

    /// The file `module` surely is: the only one it may be, which for an absolute import lies below one of [`ROOTS`].
    fn sole(&self, module: &ModuleName) -> Option<&'f Path> {
        let [file] = self.may_be(module)[..] else { return None };
        let path = module_path(file);
        let root = path[..path.len() - module.parts.len()].join("/");
        (module.relative || ROOTS.contains(&&root[..])).then_some(file)
    }

    /// [`Tree::sole`] of `module` as an `import a.b` reaches it, an attribute of each package around it.
    fn reached(&self, module: &ModuleName) -> Option<&'f Path> {
        let mut around = (1..module.parts.len()).map(|n| module.parts.split_at(n));
        let unbound = |(package, own): (&[String], &[String])| {
            self.unbound_in(&ModuleName { parts: package.to_vec(), relative: module.relative }, &own[0])
        };
        around.all(unbound).then(|| self.sole(module))?
    }

    /// Whether no file that `package` may be binds `name`, which would hide its submodule of that name.
    fn unbound_in(&self, package: &ModuleName, name: &str) -> bool {
        self.may_be(package).into_iter().all(|file| {
            let module = self.modules.get(file);
            module.is_some_and(|m| m.whole && m.stars.is_empty() && !m.bindings.contains_key(name))
        }) && !self.set_as_attributes.contains(name)
    }
}

/// The names `node` itself binds in the module at `file`, each with what it is bound to, in the order they are written:
/// none for a `from … import *`, nor for what a `del` deletes. `classes` is as [`Tree::add`] takes it.
fn bindings(node: Node, file: &Path, text: Text, classes: &HashMap<usize, usize>) -> Vec<(String, Bound)> {
    match node.kind() {
        "import_statement" => fields(node, "name").into_iter().map(|name| bound_by_import(name, text)).collect(),
        "import_from_statement" => {
            let bound = |name: Node| {
                let own = imported_name(name, text);
                let to = Bound::From(ModuleName::of_from_import(node, file, text), own.to_string());
                (alias(name, text).unwrap_or(own).to_string(), to)
            };
            fields(node, "name").into_iter().map(bound).collect()
        }
        _ => {
            let class = classes.get(&node.id()).copied();
            // What a plain `name = …` assigns; of `a, b = …` nobody can tell which name gets what.
            let right = assigned(node).filter(|(left, _)| left.kind() == "identifier").map(|(_, right)| right);
            let to = |how: How| match (class, right) {
                // A decorator may give the name something else than the class.
                (Some(class), _) if how == How::Name && decorated(node) == node => Bound::Class(class),
                (_, Some(right)) => Bound::Assigned(mentioned(right, text)),
                (_, None) => Bound::Other,
            };
            let names = binds(node, text).into_iter().filter(|bound| bound.how != How::SelfAttribute);
            names.map(|bound| (bound.name.to_string(), to(bound.how))).collect()
        }
    }
}

/// The name that `name`, one of an `import` statement's, binds, and what to.
fn bound_by_import(name: Node, text: Text) -> (String, Bound) {
    let parts: Name = imported_name(name, text).split('.').map(|p| p.trim().to_string()).collect();
    let first = parts[0].clone();
    let module = ModuleName { parts, relative: false };
    match alias(name, text) {
        Some(alias) => (alias.to_string(), Bound::Module(module)),
        None => (first, Bound::Package(module)),
    }
}

/// The name after `as` in `name`, one of an import's; None without one.
fn alias<'t>(name: Node, text: Text<'t>) -> Option<&'t str> {
    name.child_by_field_name("alias").map(|alias| text.of(alias))
}
