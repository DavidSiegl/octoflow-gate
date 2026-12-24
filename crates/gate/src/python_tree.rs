//! The Python files of the working tree, by what a pytest case can be told to have run: what slow-tests needs to know
//! before it takes the time of a case of an inheriting class for the inherited test's.

use std::collections::{HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use crate::change::{under_mutmut_state, Change};
use crate::pytest;
use crate::sources::Sources;
use crate::{git, Unjudged};

/// The Python files of a change's working tree.
pub struct PythonTree<'c> {
    change: &'c Change,
    /// The files the tree tells of, by their paths from its top, in byte order, each once: those the gate judges, and
    /// the Python files among those it does not (git::unjudged_python_files), all outside mutmut's state.
    known: Vec<OsString>,
    /// The classes of the tree's regular files.
    pub classes: Vec<lang_python::Class>,
    /// Each file pytest could collect: its path from the tree's top, by which a symlinked one, or one below a
    /// symlinked directory, goes too, and its dotted module path from there. None when the tree does not tell them
    /// all ([`collectable`]).
    files: Option<Vec<(OsString, String)>>,
    /// The names each file asked about may bind ([`lang_python::module_names`]), by its path; None where it may bind
    /// any.
    names: HashMap<OsString, Option<HashSet<String>>>,
}

impl<'c> PythonTree<'c> {
    /// The working tree of `sources`' change. Errs when one of its judged Python files cannot be read, or git cannot
    /// list its files.
    pub fn read(sources: &Sources<'c>) -> Result<PythonTree<'c>, Unjudged> {
        let classes = lang_python::classes(&sources.tree_now(b".py")?);
        let change = sources.change;
        let mut known = git::unjudged_python_files(&change.root)?;
        known.extend(change.judged.iter().cloned());
        known.retain(|path| !under_mutmut_state(path));
        known.sort();
        known.dedup();
        let with_module = |path: OsString| {
            let module = pytest::junit_case(&path);
            (path, module)
        };
        let files = collectable(change, &known)?.map(|paths| paths.into_iter().map(with_module).collect());
        Ok(PythonTree { change, known, classes, files, names: HashMap::new() })
    }

    /// Whether what ran in the pytest case of the dotted name `case` is surely a def in the class `class`, by its
    /// qualified name, of the file at `path`: whether the one reading of the case the tree leaves
    /// ([`PythonTree::sole_reading`]) is a class of the module itself that runs that def
    /// ([`lang_python::Class::runs`]).
    pub fn surely_ran(&mut self, case: &str, path: &OsStr, class: &str) -> bool {
        let Some((file, named)) = self.sole_reading(case) else { return false };
        let Some((sub, method)) = named.split_once('.') else { return false };
        let is_it = |def: &usize| self.classes[*def].file == path && self.classes[*def].name == class;
        let mut named_so = self.classes.iter().filter(|c| c.file == file && c.name == sub);
        named_so.any(|c| c.runs.get(method).is_some_and(is_it))
    }

    /// The file `case`, the dotted name of a pytest case, is of, and what it names there, dotted; None when that can be
    /// no file of the tree, or can be told in more than one way, or the tree does not tell all of its files.
    ///
    /// The case may open with the last parts of a file's module path, as where pytest ran below the tree's top, or
    /// with the whole of it after directories above that top, so that `b.test_x.TestA.test_f` may be of
    /// `a/b/test_x.py`, `b/test_x.py` or `test_x.py`; but only of a file that may bind the first name after those
    /// parts ([`PythonTree::may_bind`]).
    fn sole_reading<'n>(&mut self, case: &'n str) -> Option<(OsString, &'n str)> {
        let mut fits: Vec<(OsString, &str)> = vec![];
        for (file, module) in self.files.as_ref()? {
            let splits = case.match_indices('.').map(|(k, _)| (&case[..k], &case[k + 1..]));
            let of_file = splits.filter(|(start, _)| ends(module, start) || ends(start, module));
            fits.extend(of_file.map(|(_, named)| (file.clone(), named)));
        }
        fits.retain(|(file, named)| self.may_bind(file, named.split('.').next().unwrap_or(named)));
        if fits.len() > 1 {
            None
        } else {
            fits.pop()
        }
    }

    /// Whether the module at `file` may bind `name`: any name where what it is, every link followed, is no file
    /// the tree tells of or cannot be read.
    fn may_bind(&mut self, file: &OsStr, name: &str) -> bool {
        let names = self.names.entry(file.to_os_string()).or_insert_with(|| {
            let target = target_in_tree(self.change, file)?;
            self.known.binary_search(&target).ok()?;
            lang_python::module_names(&std::fs::read(self.change.root.join(target)).ok()?)
        });
        names.as_ref().is_none_or(|names| names.contains(name))
    }
}

/// Whether the dotted name `whole` is `part` or ends with it, whole parts of it.
pub fn ends(whole: &str, part: &str) -> bool {
    whole.strip_suffix(part).is_some_and(|before| before.is_empty() || before.ends_with('.'))
}

/// The path of each Python file pytest could collect in `change`'s working tree, of its files `known`
/// ([`PythonTree::known`]): each regular file or symlink named `*.py`, and each of the files in a directory a symlink
/// leads to, by its path through the link. None when the tree does not tell what a symlink leads to, so that any test
/// may lie below it: nothing, a directory outside the tree or with no known file in it, or one that is or holds a
/// repository git does not enter ([`git::enters`]), such a symlink, or one to a directory again, as a link to its own
/// directory does. Errs when git cannot tell whether it enters a repository.
fn collectable(change: &Change, known: &[OsString]) -> Result<Option<Vec<OsString>>, Unjudged> {
    let mut out = vec![];
    for path in known {
        match kind(change, path) {
            Kind::File if is_python(path) => out.push(path.clone()),
            Kind::File | Kind::Directory | Kind::Other => {}
            Kind::LinkToDirectory => match collectable_through(change, known, path)? {
                Some(files) => out.extend(files),
                None => return Ok(None),
            },
        }
    }
    Ok(Some(out))
}

/// The part of [`collectable`] below `link`, a symlink to a directory: the path through the link of each Python file
/// there. None and an error as [`collectable`] says.
fn collectable_through(change: &Change, known: &[OsString], link: &OsStr) -> Result<Option<Vec<OsString>>, Unjudged> {
    let Some(target) = target_in_tree(change, link) else { return Ok(None) };
    let within = |file| Some((file, Path::new(file).strip_prefix(&target).ok()?));
    let below: Vec<(&OsString, &Path)> = known.iter().filter_map(within).collect();
    if below.is_empty() {
        return Ok(None);
    }
    let mut out = vec![];
    for (file, within) in below {
        match kind(change, file) {
            Kind::File if is_python(file) => out.push(Path::new(link).join(within).into_os_string()),
            // One not checked out is empty, and holds no test.
            Kind::Directory if !is_empty(change, file) && !git::enters(&change.root, file)? => return Ok(None),
            Kind::File | Kind::Directory | Kind::Other => {}
            Kind::LinkToDirectory => return Ok(None),
        }
    }
    Ok(Some(out))
}

/// Whether the directory at `path` in `change`'s working tree can be read and holds nothing.
fn is_empty(change: &Change, path: &OsStr) -> bool {
    std::fs::read_dir(change.root.join(path)).is_ok_and(|mut held| held.next().is_none())
}

/// What lies at a path of the working tree, for [`collectable`].
enum Kind {
    /// A regular file, or a symlink to one; or a symlink named `*.py` that leads nowhere, which was a file if anything.
    File,
    /// A symlink to a directory, or one that leads nowhere and so may have led to one.
    LinkToDirectory,
    /// A directory, which git lists as a path of its own when it holds another repository.
    Directory,
    /// Nothing, as for a file the change deletes, or a special file.
    Other,
}

/// The [`Kind`] of what `change`'s working tree holds at `path`.
fn kind(change: &Change, path: &OsStr) -> Kind {
    let full = change.root.join(path);
    let Ok(own) = full.symlink_metadata() else { return Kind::Other };
    let is_link = own.file_type().is_symlink();
    match full.metadata() {
        Ok(target) if target.is_file() => Kind::File,
        Ok(target) if target.is_dir() && is_link => Kind::LinkToDirectory,
        Ok(target) if target.is_dir() => Kind::Directory,
        Err(_) if is_link && !is_python(path) => Kind::LinkToDirectory,
        Err(_) if is_link => Kind::File,
        _ => Kind::Other,
    }
}

/// The path from the tree's top of what `path` is, every symlink on it followed; None where that is nothing or lies
/// outside the tree.
fn target_in_tree(change: &Change, path: &OsStr) -> Option<OsString> {
    let top = change.root.canonicalize().ok()?;
    let target = change.root.join(path).canonicalize().ok()?;
    Some(target.strip_prefix(top).ok()?.as_os_str().to_os_string())
}

/// Whether `path` is named as a Python module.
fn is_python(path: &OsStr) -> bool {
    path.as_bytes().ends_with(b".py")
}
