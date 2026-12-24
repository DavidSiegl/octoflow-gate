//! What the checks that run a project's tools share: the copies of a tree they run them in, so that nothing they
//! build or write lands in the tree the gate judges (a scratch directory of the gate's own, a copy of the working
//! tree's files, and a copy of the base with the change's tests in it), and the shape and order of their findings. The
//! budget they run within is budget.rs's.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use crate::change::Change;
use crate::report::Finding;
use crate::scratch_directory::ScratchDirectory;
use crate::{git, text, Unjudged};

/// What a check runs in a copy of a tree, set up before the copy is made: the findings it gives there, in no order.
pub type OnCopy<'a> = Box<dyn FnOnce(&ScratchCopy) -> Vec<Finding> + 'a>;

/// A copy of a tree that a check's runs share, made by [`in_working_tree_copy`] or [`in_base_copy`], which remove it
/// with all it holds once the runs are done. A run may change the copy, so a copy never serves two checks.
pub struct ScratchCopy {
    /// The copy's top.
    pub tree: PathBuf,
    /// A private directory beside the copy, empty when the first run starts, for what the runs write outside the copy:
    /// reports, built tests, configuration. The runs on one copy share it, so each names what it writes there after
    /// its own tool, as `gremlins-0`.
    pub scratch: PathBuf,
}

/// The findings of `runs`, each run in turn on one copy of the files the gate judges in `change`'s working tree
/// (Change::judged), as they are there now: a symbolic link is copied as a link, a submodule, or a directory holding a
/// repository git does not track, as its directory, and a listed file the working tree no longer holds is left out.
/// No copy is made when `runs` is empty.
///
/// The copy is removed afterwards, also when a run panics or the gate is stopped meanwhile. `rule` is the check's own,
/// without its name, for a copy that cannot be made, which is then the one finding, no run having been called: it ends
/// in `unjudged`, a clause saying what was not judged, as "the changed tests were not rerun". A copy that cannot be
/// removed is a `not-removed` finding after the runs'.
pub fn in_working_tree_copy(change: &Change, rule: &str, unjudged: &str, runs: Vec<OnCopy>) -> Vec<Finding> {
    in_copy("working tree", rule, unjudged, runs, |_, tree| copy_working_tree(change, tree).map(|()| vec![]))
}

/// The findings of `runs`, each run in turn on one copy of the base of `change` with each file of the change's that
/// `beside` accepts, a repository path that belongs with the tests rather than with the code they test, as the
/// working tree has it, as [`copy_base_with_tests`] writes them. No copy is made when `runs` is empty.
///
/// Submodules the copy leaves empty are one finding of `rule` before the runs', naming each and why. Otherwise as
/// [`in_working_tree_copy`] says.
pub fn in_base_copy(
    change: &Change,
    beside: impl Fn(&OsStr) -> bool,
    rule: &str,
    unjudged: &str,
    runs: Vec<OnCopy>,
) -> Vec<Finding> {
    in_copy("base", rule, unjudged, runs, |_, tree| {
        let empty = copy_base_with_tests(change, tree, beside)?;
        Ok(submodules_left_empty(&empty, rule).into_iter().collect())
    })
}

/// The findings of `runs`, each run in turn on one copy of the base of `change` alone: every file git tracked there,
/// each submodule's too, as [`copy_commit`] writes them, a submodule it cannot fill left empty without a finding. No
/// copy is made when `runs` is empty. Otherwise as [`in_working_tree_copy`] says.
pub fn in_base_alone_copy(change: &Change, rule: &str, unjudged: &str, runs: Vec<OnCopy>) -> Vec<Finding> {
    in_copy("base", rule, unjudged, runs, |_, tree| {
        std::fs::create_dir(tree).map_err(|e| failed("make", tree, &e))?;
        copy_commit(&change.root, &change.base, tree, "").map(|_| vec![])
    })
}

/// The findings of `runs` on a copy of `what`, as "base", that `make(dir, tree)` writes to `tree` in `dir`, a
/// [`ScratchDirectory`], giving its own findings or why it could not, a clause; as [`in_working_tree_copy`] says.
fn in_copy(
    what: &str,
    rule: &str,
    unjudged: &str,
    runs: Vec<OnCopy>,
    make: impl FnOnce(&Path, &Path) -> Result<Vec<Finding>, String>,
) -> Vec<Finding> {
    if runs.is_empty() {
        return vec![];
    }
    let no_room = |e: &dyn std::fmt::Display| {
        let message = format!("could not make a directory to copy the {what} into: {e}; {unjudged}.");
        vec![finding(None, None, rule, message)]
    };
    let dir = match ScratchDirectory::new(&std::env::temp_dir()) {
        Ok(dir) => dir,
        Err(e) => return no_room(&e),
    };
    let copy = ScratchCopy { tree: dir.path().join("tree"), scratch: dir.path().join("scratch") };
    let made = std::fs::create_dir(&copy.scratch).map_err(|e| no_room(&failed("make", &copy.scratch, &e)));
    let copied = made.and_then(|()| {
        make(dir.path(), &copy.tree)
            .map_err(|e| vec![finding(None, None, rule, format!("could not copy the {what}: {e}; {unjudged}."))])
    });
    let mut out = match copied {
        Ok(mut out) => {
            for run in runs {
                out.extend(run(&copy));
            }
            out
        }
        Err(found) => found,
    };
    let path = dir.path().to_path_buf();
    if let Err(e) = dir.remove() {
        let message = format!("could not remove the directory of the copy of the {what}, `{}`: {e}", path.display());
        out.push(finding(None, None, "not-removed", message));
    }
    out
}

/// The finding of `rule` on `empty`, the submodules a copy of the base leaves empty, each with its path and why, as
/// [`copy_base_with_tests`] gives them; None for none.
fn submodules_left_empty(empty: &[(String, String)], rule: &str) -> Option<Finding> {
    let (noun, pronoun) = match empty.len() {
        0 => return None,
        1 => ("a submodule", "it"),
        _ => ("submodules", "one of them"),
    };
    let named: Vec<String> = empty.iter().map(|(path, why)| format!("`{path}`, {why}")).collect();
    let message = format!(
        "the copy of the base leaves {noun} empty, so a changed test that needs {pronoun}, if any does, was not \
         judged: {}.",
        named.join("; ")
    );
    Some(finding(None, None, rule, message))
}

/// Puts `findings` in the order a check gives them: by path and line, a finding on no path or line first.
pub fn sort_by_place(findings: &mut [Finding]) {
    findings.sort_by(|a, b| {
        let key = |f: &Finding| (f.path.clone().unwrap_or_default(), f.line.unwrap_or(0));
        key(a).cmp(&key(b))
    });
}

/// A finding of a check beside the linters, as its find gives it: `rule` its own, without the check's name, which
/// the gate puts before it, and its severity "warning", which the gate replaces with what it does with it.
pub fn finding(path: Option<&OsStr>, line: Option<u32>, rule: &str, message: String) -> Finding {
    Finding { path: path.map(OsStr::to_os_string), line, severity: "warning".into(), rule: rule.into(), message }
}

/// Copies the files the gate judges in `change`'s working tree (Change::judged), as they are there now, to the same
/// paths under `dest`, a directory it makes, with its parents. A symbolic link is copied as a link, and a submodule,
/// or a directory holding a repository git does not track, as its directory; a listed file the working tree no longer
/// holds is left out. Errs, a clause, when `dest` exists or a file cannot be copied; `dest` may then hold part of the
/// copy.
pub(crate) fn copy_working_tree(change: &Change, dest: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dest.parent().unwrap_or(Path::new("/"))).map_err(|e| failed("make", dest, &e))?;
    std::fs::create_dir(dest).map_err(|e| failed("make", dest, &e))?;
    for name in &change.judged {
        let (src, dst) = (change.root.join(name), dest.join(name));
        if src.symlink_metadata().is_err() {
            continue;
        }
        if let Some(parent) = dst.parent() {
            std::fs::create_dir_all(parent).map_err(|e| failed("make", parent, &e))?;
        }
        copy(&src, &dst)?;
    }
    Ok(())
}

/// Copies `src` to `dst`, which must not exist: a symbolic link as a link, a directory with all it holds, a file with
/// its permissions. Errs on anything else, as a named pipe, whose reading could block the gate for good.
pub(crate) fn copy(src: &Path, dst: &Path) -> Result<(), String> {
    let meta = src.symlink_metadata().map_err(|e| failed("read", src, &e))?;
    if meta.file_type().is_symlink() {
        let target = std::fs::read_link(src).map_err(|e| failed("read", src, &e))?;
        std::os::unix::fs::symlink(target, dst).map_err(|e| failed("write", dst, &e))
    } else if meta.is_dir() {
        std::fs::create_dir(dst).map_err(|e| failed("make", dst, &e))?;
        for entry in std::fs::read_dir(src).map_err(|e| failed("read", src, &e))? {
            let entry = entry.map_err(|e| failed("read", src, &e))?;
            copy(&entry.path(), &dst.join(entry.file_name()))?;
        }
        Ok(())
    } else if meta.is_file() {
        std::fs::copy(src, dst).map(|_| ()).map_err(|e| failed("copy", src, &e))
    } else {
        Err(format!("cannot copy {}: it is no regular file, link or directory", text::shown_path(src.as_os_str())))
    }
}

/// Why a file operation failed, as a clause: "cannot `what` `path`: the system's words".
pub fn failed(what: &str, path: &Path, e: &std::io::Error) -> String {
    format!("cannot {what} {}: {e}", text::shown_path(path.as_os_str()))
}

/// Writes every file git tracked at `change.base` to `dest`, a directory it makes, then replaces each file of the
/// change's that `beside` accepts, a repository path that belongs with the tests rather than with the code they test,
/// with the working tree's: removed at its path at the base, and copied, a symbolic link as a link, to its path in
/// the working tree. A symbolic link is written as it is, wherever it points,
/// and no file is written or removed through one: a link on the way to a replaced file is replaced by a directory, as
/// the working tree has one there. A submodule holds the files of the commit the base records for it, as
/// [`copy_commit`] writes them, unless `beside` accepts its path: then it holds those of the commit its checkout in
/// the working tree is at, without what that checkout holds that git does not track there, and is left empty when the
/// working tree has no checkout of it.
///
/// Gives back the submodules left empty, as [`copy_commit`] does, of the base's and of those taken from the working
/// tree. Errs, a clause, when git cannot list or write a commit or refuses it, `dest` exists or a file cannot be
/// written.
fn copy_base_with_tests(
    change: &Change,
    dest: &Path,
    beside: impl Fn(&OsStr) -> bool,
) -> Result<Vec<(String, String)>, String> {
    std::fs::create_dir(dest).map_err(|e| failed("make", dest, &e))?;
    let mut empty = copy_commit(&change.root, &change.base, dest, "")?;
    // A path the base tracks has no link above it there; it is a directory when the base records a submodule there.
    for old in change.files.iter().filter_map(|f| f.before.as_ref()).filter(|p| beside(p)) {
        let gone = dest.join(old);
        remove_entry(&gone).map_err(|e| failed("remove", &gone, &e))?;
        let removed = text::shown_path(old);
        empty.retain(|(name, _)| name != &removed && !name.starts_with(&format!("{removed}/")));
    }
    for new in change.files.iter().filter_map(|f| f.after.as_ref()).filter(|p| beside(p)) {
        let src = change.root.join(new);
        let Ok(meta) = src.symlink_metadata() else { continue };
        let dst = unlinked_path(dest, new)?;
        // A directory the base had where the change has a file or a link: emptied by the removals above, or not.
        remove_entry(&dst).map_err(|e| failed("remove", &dst, &e))?;
        // git tracks files, links and commits, so a directory, not a link to one, is where the change records a
        // submodule's commit. Its checkout's own `.git` would lead nowhere in the copy: it is written as the files of
        // the commit the checkout is at.
        if meta.is_dir() {
            std::fs::create_dir(&dst).map_err(|e| failed("make", &dst, &e))?;
            let name = text::shown_path(new);
            if src.join(".git").symlink_metadata().is_ok() {
                empty.extend(copy_commit(&src, "HEAD", &dst, &format!("{name}/"))?);
            } else {
                empty.push((name, NOT_INITIALISED.to_string()));
            }
        } else {
            copy(&src, &dst)?;
        }
    }
    Ok(empty)
}

/// Removes what is at `path`, a directory with all it holds, nothing when there is nothing, and never through a link
/// at `path` itself. Errs with the system's error, which does not name `path`, when it cannot.
pub(crate) fn remove_entry(path: &Path) -> std::io::Result<()> {
    match path.symlink_metadata() {
        Ok(meta) if meta.is_dir() => std::fs::remove_dir_all(path),
        Ok(_) => std::fs::remove_file(path),
        Err(_) => Ok(()),
    }
}

/// Why a submodule is left empty when the working tree has no checkout of it.
const NOT_INITIALISED: &str = "which is not initialised in the working tree";

/// Writes every file git tracked at `commit` in the repository whose working tree's top is `repo` to `dest`, an existing
/// empty directory, as [`git::check_out`] does; then fills each submodule's directory the same way, from the
/// submodule's own repository in `repo`'s working tree, at the commit that `commit` records for it, its own submodules
/// too. A submodule that is not initialised there, or whose repository lacks that commit, is left an empty directory.
///
/// A commit with a file that would land outside `dest`, its path leading out or through a link of the commit's own, is
/// refused; a tracked link out of the tree is written as the repository's own.
///
/// Gives back the submodules left empty, each by its path with `prefix` before it, and why, a clause such as "which is
/// not initialised in the working tree". Errs, a clause, when git cannot list or write a commit, or refuses it.
fn copy_commit(repo: &Path, commit: &str, dest: &Path, prefix: &str) -> Result<Vec<(String, String)>, String> {
    let mut empty = vec![];
    for (path, recorded) in git::check_out(repo, commit, dest).map_err(|Unjudged(e)| e)? {
        let name = format!("{prefix}{}", text::shown_path(&path));
        let sub = repo.join(&path);
        // The submodule's directory is the top of a repository of its own only once it is initialised: before, git
        // finds the superproject above it, and names the directory as a prefix within it.
        let own = git::run(&sub, &["rev-parse", "--show-prefix"]).map_err(|Unjudged(e)| e)?;
        if own.status != 0 || own.stdout.iter().any(|&b| b != b'\n') {
            empty.push((name, NOT_INITIALISED.to_string()));
        } else if git::run(&sub, &["cat-file", "-e", &format!("{recorded}^{{commit}}")])
            .map_err(|Unjudged(e)| e)?
            .status
            != 0
        {
            let short: String = recorded.chars().take(12).collect();
            empty.push((name, format!("whose repository in the working tree does not have the base's commit {short}")));
        } else {
            empty.extend(copy_commit(&sub, &recorded, &dest.join(&path), &format!("{name}/"))?);
        }
    }
    Ok(empty)
}

/// `dest`/`path`, `path` a repository path, after making each directory above it in `dest` a real one: a symbolic
/// link there is replaced by an empty directory, and a missing one made. So a file written or removed at it stays in
/// `dest`. Errs, a clause, when one cannot be.
fn unlinked_path(dest: &Path, path: &OsStr) -> Result<PathBuf, String> {
    let path = Path::new(path);
    let mut at = dest.to_path_buf();
    for part in path.parent().into_iter().flat_map(Path::components) {
        at.push(part);
        let meta = at.symlink_metadata();
        if meta.as_ref().is_ok_and(|m| m.file_type().is_symlink()) {
            std::fs::remove_file(&at).map_err(|e| failed("remove", &at, &e))?;
        }
        if !at.is_dir() {
            std::fs::create_dir(&at).map_err(|e| failed("make", &at, &e))?;
        }
    }
    Ok(at.join(path.file_name().unwrap_or_default()))
}

/// The rules a tool run on `tree`, a copy of a side of `change`, takes: `rules`, the head's, but where they lie in
/// `change`'s working tree, a copy of them at the same path in `tree`, replacing the file there, so that what they
/// name relative to their own directory, as mypy's `$MYPY_CONFIG_FILE_DIR`, is the copy's. Errs, a clause, when the
/// copy cannot be written, or a link out of `tree`, or a file, lies on the way to that path there ([`within_copy`]).
pub fn rules_in_copy(change: &Change, rules: &Path, tree: &Path) -> Result<PathBuf, String> {
    let Ok(within) = rules.strip_prefix(&change.root) else { return Ok(rules.to_path_buf()) };
    let Some(dest) = within_copy(tree, within)? else {
        return Err(format!(
            "a link out of it or a file lies on the way to {} there",
            text::shown_path(within.as_os_str())
        ));
    };
    remove_entry(&dest).map_err(|e| failed("remove", &dest, &e))?;
    std::fs::copy(rules, &dest).map_err(|e| failed("copy", rules, &e))?;
    Ok(dest)
}

/// `tree`/`within`, `within` a path from the top of the copy `tree`, once each directory above it there is a real
/// one, or a link to one inside `tree`, making those missing; None when a link out of `tree`, or to no directory, or a
/// file is on the way, so that nothing written or removed at the path lands outside the copy, as copy_base_with_tests
/// keeps it. Errs, a clause, when `tree` cannot be resolved or a directory cannot be made.
pub fn within_copy(tree: &Path, within: &Path) -> Result<Option<PathBuf>, String> {
    let top = tree.canonicalize().map_err(|e| failed("resolve", tree, &e))?;
    let mut at = tree.to_path_buf();
    for part in within.parent().into_iter().flat_map(Path::components) {
        at.push(part);
        match at.symlink_metadata() {
            Ok(meta) if meta.is_dir() => {}
            Ok(meta) if meta.file_type().is_symlink() => match at.canonicalize() {
                Ok(real) if real.starts_with(&top) && real.is_dir() => {}
                _ => return Ok(None),
            },
            Ok(_) => return Ok(None),
            Err(_) => std::fs::create_dir(&at).map_err(|e| failed("make", &at, &e))?,
        }
    }
    Ok(Some(tree.join(within)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    use crate::scratch::ScratchDir;

    /// A run on the copy that records the copy's top in `seen` and gives one finding of rule `rule`.
    fn recording<'a>(seen: &'a RefCell<Vec<PathBuf>>, rule: &'a str) -> OnCopy<'a> {
        Box::new(move |copy| {
            seen.borrow_mut().push(copy.tree.clone());
            vec![finding(None, None, rule, "m".into())]
        })
    }

    #[test]
    fn the_runs_share_one_private_copy_that_is_removed_afterwards() {
        use std::os::unix::fs::PermissionsExt;
        let seen = RefCell::new(vec![]);
        let make = |dir: &Path, tree: &Path| {
            assert_eq!(dir.metadata().unwrap().permissions().mode() & 0o777, 0o700);
            assert!(dir.join("scratch").is_dir());
            std::fs::create_dir(tree).unwrap();
            Ok(vec![finding(None, None, "made", "m".into())])
        };
        let runs = vec![recording(&seen, "first"), recording(&seen, "second")];
        let found = in_copy("base", "not-run", "nothing was judged", runs, make);
        let rules: Vec<&str> = found.iter().map(|f| f.rule.as_str()).collect();
        assert_eq!(rules, ["made", "first", "second"]);
        let seen = seen.into_inner();
        assert_eq!(seen.len(), 2);
        assert_eq!(seen[0], seen[1]);
        assert!(!seen[0].parent().unwrap().exists());
    }

    #[test]
    fn a_copy_that_cannot_be_made_is_the_one_finding_and_no_run_is_called() {
        let (seen, dir) = (RefCell::new(vec![]), RefCell::new(None));
        let make = |at: &Path, _: &Path| {
            *dir.borrow_mut() = Some(at.to_path_buf());
            Err("cannot copy x: why".to_string())
        };
        let found = in_copy("base", "not-rerun", "the changed tests were not rerun", vec![recording(&seen, "r")], make);
        assert_eq!(found.len(), 1);
        assert_eq!((found[0].rule.as_str(), found[0].path.as_ref(), found[0].line), ("not-rerun", None, None));
        assert_eq!(found[0].message, "could not copy the base: cannot copy x: why; the changed tests were not rerun.");
        assert!(seen.borrow().is_empty());
        assert!(!dir.into_inner().unwrap().exists());
    }

    #[test]
    fn no_copy_is_made_for_no_run() {
        let made = std::cell::Cell::new(false);
        let found = in_copy("working tree", "not-run", "x", vec![], |_, _| {
            made.set(true);
            Ok(vec![])
        });
        assert!(found.is_empty() && !made.get());
    }

    #[test]
    fn the_copy_is_removed_when_a_run_panics() {
        let dir = RefCell::new(None);
        let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let make = |at: &Path, tree: &Path| {
                *dir.borrow_mut() = Some(at.to_path_buf());
                std::fs::create_dir(tree).map(|()| vec![]).map_err(|e| e.to_string())
            };
            let run: OnCopy = Box::new(|copy| {
                std::fs::write(copy.tree.join("f"), "x").unwrap();
                panic!("a check's bug")
            });
            in_copy("working tree", "not-run", "x", vec![run], make)
        }));
        assert!(panicked.is_err());
        assert!(!dir.into_inner().unwrap().exists());
    }

    #[test]
    fn submodules_left_empty_are_one_finding_worded_by_their_number() {
        assert!(submodules_left_empty(&[], "not-run").is_none());
        let one = [("lib".to_string(), "which is not initialised in the working tree".to_string())];
        let found = submodules_left_empty(&one, "not-run").unwrap();
        assert_eq!(
            found.message,
            "the copy of the base leaves a submodule empty, so a changed test that needs it, if any does, was not \
             judged: `lib`, which is not initialised in the working tree."
        );
        let two = [one[0].clone(), ("vendor/x".to_string(), "why".to_string())];
        let found = submodules_left_empty(&two, "not-run").unwrap();
        assert!(
            found.message.starts_with(
                "the copy of the base leaves submodules empty, so a changed test that needs \
                                           one of them,"
            ),
            "{}",
            found.message
        );
        assert!(found.message.ends_with(": `lib`, which is not initialised in the working tree; `vendor/x`, why."));
    }

    /// The id of the object of `kind` git writes in `repo` for `contents`, a malformed tree's too.
    fn object(repo: &Path, kind: &str, contents: &[u8]) -> String {
        let file = repo.join(".git/object");
        std::fs::write(&file, contents).unwrap();
        let args = ["hash-object", "-w", "--literally", "-t", kind, "--", ".git/object"];
        String::from_utf8(git::output(repo, &args).unwrap()).unwrap().trim_end().to_string()
    }

    /// The id of a commit in `repo` whose tree holds `entries`, (mode, name, object id), whatever they are.
    fn commit_of(repo: &Path, entries: &[(&str, &str, &str)]) -> String {
        let mut tree = vec![];
        for (mode, name, id) in entries {
            tree.extend(format!("{mode} {name}\0").into_bytes());
            tree.extend((0..id.len()).step_by(2).map(|i| u8::from_str_radix(&id[i..i + 2], 16).unwrap()));
        }
        let tree = object(repo, "tree", &tree);
        let by = "t <t@example.com> 0 +0000";
        object(repo, "commit", format!("tree {tree}\nauthor {by}\ncommitter {by}\n\nm\n").as_bytes())
    }

    #[test]
    fn a_commit_with_a_file_that_would_land_outside_the_copy_is_refused() {
        let dir = ScratchDir::new();
        let (repo, outside) = (dir.join("repo"), dir.join("outside"));
        std::fs::create_dir(&outside).unwrap();
        git::output(&dir, &["init", "--quiet", "repo"]).unwrap();
        let file = object(&repo, "blob", b"x\n");
        let link = object(&repo, "blob", outside.as_os_str().as_encoded_bytes());
        let mut held = b"100644 escaped\0".to_vec();
        held.extend((0..file.len()).step_by(2).map(|i| u8::from_str_radix(&file[i..i + 2], 16).unwrap()));
        let below = object(&repo, "tree", &held);
        for (what, entries, why) in [
            ("a directory above", vec![("40000", "..", below.as_str())], "invalid path '../escaped'"),
            ("a path above", vec![("100644", "../escaped", &file)], "invalid path '../escaped'"),
            ("an absolute path", vec![("100644", "/escaped", &file)], "invalid path '/escaped'"),
            (
                "a path through a link",
                vec![("120000", "a", &link), ("40000", "a", &below)],
                "holds `a/escaped` below `a`, which is no directory",
            ),
        ] {
            let dest = dir.join(what);
            std::fs::create_dir(&dest).unwrap();
            let copied = copy_commit(&repo, &commit_of(&repo, &entries), &dest, "");
            assert!(copied.as_ref().is_err_and(|e| e.contains(why)), "{what}: {copied:?}");
            assert!(std::fs::read_dir(&dest).unwrap().next().is_none(), "{what}");
        }
        assert!(std::fs::read_dir(&outside).unwrap().next().is_none());
        assert!(!dir.join("escaped").exists());
    }

    #[test]
    fn a_tracked_link_out_of_the_tree_is_copied_as_that_link() {
        let dir = ScratchDir::new();
        let repo = dir.join("repo");
        git::output(&dir, &["init", "--quiet", "repo"]).unwrap();
        let link = object(&repo, "blob", b"../outside");
        let dest = dir.join("copy");
        std::fs::create_dir(&dest).unwrap();
        let copied = copy_commit(&repo, &commit_of(&repo, &[("120000", "a", &link)]), &dest, "");
        assert_eq!(copied, Ok(vec![]));
        assert_eq!(std::fs::read_link(dest.join("a")).unwrap(), Path::new("../outside"));
    }

    #[test]
    fn a_named_pipe_is_not_copied_but_refused() {
        let dir = ScratchDir::new();
        let made = std::process::Command::new("mkfifo").arg(dir.join("pipe")).status().unwrap();
        assert!(made.success());
        let copied = copy(&dir.join("pipe"), &dir.join("copy"));
        let expected = format!(
            "cannot copy {}: it is no regular file, link or directory",
            text::shown_path(dir.join("pipe").as_os_str())
        );
        assert_eq!(copied, Err(expected));
    }

    #[test]
    fn a_copy_that_cannot_make_its_directory_says_which_and_why() {
        let dir = ScratchDir::new();
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::create_dir_all(dir.join("dst")).unwrap();
        let copied = copy(&dir.join("src"), &dir.join("dst"));
        let why = copied.unwrap_err();
        let expected = format!("cannot make {}: ", text::shown_path(dir.join("dst").as_os_str()));
        assert!(why.starts_with(&expected) && why.contains("exists"), "{why}");
    }

    #[test]
    fn an_unlinked_path_replaces_links_above_it_with_directories() {
        let dir = ScratchDir::new();
        std::fs::create_dir_all(dir.join("outside")).unwrap();
        std::fs::create_dir_all(dir.join("dest")).unwrap();
        std::os::unix::fs::symlink(dir.join("outside"), dir.join("dest/a")).unwrap();
        let at = unlinked_path(&dir.join("dest"), OsStr::new("a/b/c.rs")).unwrap();
        assert_eq!(at, dir.join("dest/a/b/c.rs"));
        assert!(!dir.join("dest/a").symlink_metadata().unwrap().file_type().is_symlink());
        assert!(dir.join("dest/a/b").is_dir());
    }
}
