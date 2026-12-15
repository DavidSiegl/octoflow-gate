//! The import-layers check: an import a change adds between two of a project's modules that the project's own rules
//! forbid, as a domain package's import of its web layer.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};

use model::ImportGraph;

use crate::imports::{added_imports, edges};
use crate::Finding;

/// The check's findings, each failing the gate, by path and line: one for each import the change added from one file
/// of another (as dependency-cycles reads an added import, [`crate::cycles::new_cycles`]) that `broken` names a rule
/// for. The finding lies at the import's line where the change added that, else at the first line of its statement
/// it added, and quotes the rule.
///
/// `base` and `now` are one language's graphs of the tree at the base and of the working tree, `base`'s paths already
/// those the files have in the working tree where the change renames them. `added` holds the lines the change added to
/// each file of the working tree. `broken(from, to)` is the rule an import in the file `from` of the file `to` breaks,
/// as a sentence fragment the finding quotes after "breaks", or None where no rule forbids it.
pub fn forbidden_imports(
    base: &ImportGraph,
    now: &ImportGraph,
    added: &BTreeMap<OsString, BTreeSet<u32>>,
    broken: &dyn Fn(&OsStr, &OsStr) -> Option<String>,
) -> Vec<Finding> {
    let none = |_: &OsStr| false;
    let now_edges = edges(now, &none);
    let mut out = vec![];
    for import in added_imports(&edges(base, &none), &now_edges, added) {
        let Some(rule) = broken(import.from, import.to) else { continue };
        let message = format!(
            "this import of `{}` breaks {rule}: the project's layers keep these modules apart.",
            import.to.to_string_lossy()
        );
        out.push(Finding::of("import-layers", "", true, Some(&import.from.to_os_string()), Some(import.line), message));
    }
    out.sort_by(|a, b| (&a.path, a.line).cmp(&(&b.path, b.line)));
    out
}

#[cfg(test)]
mod tests {
    use model::Import;

    use super::*;

    /// A graph of `edges`, each (importing file, imported file, line).
    fn graph(edges: &[(&str, &str, u32)]) -> ImportGraph {
        let mut out = ImportGraph::new();
        for &(from, to, line) in edges {
            let import = Import { module: to.into(), line, statement: line..=line, deferred: false };
            out.entry(from.into()).or_default().push(import);
        }
        out
    }

    /// (path, line, message) of each finding on `now` against `base`, `lines` (file, line) added, where every import
    /// of a file under `b/` from one under `a/` breaks the rule "rule a".
    fn found(base: &ImportGraph, now: &ImportGraph, lines: &[(&str, u32)]) -> Vec<(String, u32, String)> {
        let mut added: BTreeMap<OsString, BTreeSet<u32>> = BTreeMap::new();
        for &(path, line) in lines {
            added.entry(path.into()).or_default().insert(line);
        }
        let under = |path: &OsStr, dir: &str| path.to_string_lossy().starts_with(dir);
        let broken = |from: &OsStr, to: &OsStr| (under(from, "a/") && under(to, "b/")).then(|| "rule a".to_string());
        let at = |f: Finding| (f.path.unwrap().to_string_lossy().into_owned(), f.line.unwrap(), f.message);
        forbidden_imports(base, now, &added, &broken).into_iter().map(at).collect()
    }

    #[test]
    fn an_added_import_a_rule_forbids_is_found_naming_the_rule() {
        let now = graph(&[("a/x.py", "c/z.py", 1), ("a/x.py", "b/y.py", 2)]);
        let found = found(&ImportGraph::new(), &now, &[("a/x.py", 1), ("a/x.py", 2)]);
        let message = "this import of `b/y.py` breaks rule a: the project's layers keep these modules apart.";
        assert_eq!(found, [("a/x.py".into(), 2, message.into())]);
    }

    #[test]
    fn a_forbidden_import_the_base_had_is_not_found_though_the_change_adds_another_of_the_file() {
        let base = graph(&[("a/x.py", "b/y.py", 1)]);
        let now = graph(&[("a/x.py", "b/y.py", 1), ("a/x.py", "b/y.py", 3)]);
        assert_eq!(found(&base, &now, &[("a/x.py", 3)]), []);
    }

    #[test]
    fn a_forbidden_import_on_a_line_the_change_did_not_add_is_not_found() {
        let now = graph(&[("a/x.py", "b/y.py", 1)]);
        assert_eq!(found(&ImportGraph::new(), &now, &[("a/x.py", 2)]), []);
    }

    #[test]
    fn a_finding_lies_at_the_first_added_line_of_the_statement_where_the_import_s_own_is_not() {
        let mut now = ImportGraph::new();
        now.insert(
            "a/x.py".into(),
            vec![Import { module: "b/y.py".into(), line: 4, statement: 2..=4, deferred: true }],
        );
        let found = found(&ImportGraph::new(), &now, &[("a/x.py", 3)]);
        assert_eq!(found.iter().map(|f| f.1).collect::<Vec<_>>(), [3]);
    }
}
