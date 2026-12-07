//! What the checks over a tree's imports (dependency-cycles, import-layers) share: the graph as edges between files,
//! and which of its imports a change added.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};

use model::{Import, ImportGraph};

/// A graph's imports by importing file, then imported file, each pair's imports in the order they are written.
pub(crate) type Edges<'g> = BTreeMap<&'g OsStr, BTreeMap<&'g OsStr, Vec<&'g Import>>>;

/// An import a change added ([`added_imports`]).
pub(crate) struct AddedImport<'g> {
    /// The importing file's path in the working tree, from the tree's top level.
    pub from: &'g OsStr,
    /// The imported file's path in the working tree, from the tree's top level.
    pub to: &'g OsStr,
    /// The first of `from`'s imports of `to` that the change added a line of.
    pub import: &'g Import,
    /// The line a finding on it lies at: the import's own where the change added that, else the first line of its
    /// statement the change added.
    pub line: u32,
}

/// `graph`'s imports between files `exempt` leaves in, as [`Edges`]; an import of a file by itself is none.
pub(crate) fn edges<'g>(graph: &'g ImportGraph, exempt: &dyn Fn(&OsStr) -> bool) -> Edges<'g> {
    let mut out: Edges = BTreeMap::new();
    for (from, imports) in graph.iter().filter(|(path, _)| !exempt(path)) {
        let targets = out.entry(from.as_os_str()).or_default();
        for import in imports.iter().filter(|i| !exempt(&i.module) && i.module != *from) {
            targets.entry(import.module.as_os_str()).or_default().push(import);
        }
    }
    out
}

/// The imports of `now` the change added, by importing file, then imported file: one for each pair of files `now`
/// joins and `base` does not, where the change added a line of the statement of one of its imports. `added` holds the
/// lines the change added to each file of the working tree, `base`'s paths being those the working tree gives them.
/// A second import between two files the base already joined is none, as the dependency was there before.
pub(crate) fn added_imports<'g>(
    base: &Edges,
    now: &Edges<'g>,
    added: &BTreeMap<OsString, BTreeSet<u32>>,
) -> Vec<AddedImport<'g>> {
    let had = |from: &OsStr, to: &OsStr| base.get(from).is_some_and(|targets| targets.contains_key(to));
    let mut out = vec![];
    for (&from, targets) in now {
        let Some(lines) = added.get(from) else { continue };
        for (&to, imports) in targets.iter().filter(|(&to, _)| !had(from, to)) {
            if let Some((import, line)) = imports.iter().find_map(|i| Some((*i, added_line(i, lines)?))) {
                out.push(AddedImport { from, to, import, line });
            }
        }
    }
    out
}

/// The line a finding on `import` lies at, of `added`, the lines the change added to its file: the import's own where
/// it is one of them, else the first of its statement's that is; None where the change added none of its statement.
fn added_line(import: &Import, added: &BTreeSet<u32>) -> Option<u32> {
    if added.contains(&import.line) {
        return Some(import.line);
    }
    added.range(import.statement.clone()).next().copied()
}
