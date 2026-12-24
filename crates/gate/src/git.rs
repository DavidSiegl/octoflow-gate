//! git, as the gate asks it about the tree it judges.

use std::collections::{BTreeMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::process::{self, Extras, Finished};
use crate::scratch_directory::ScratchDirectory;
use crate::text;
use crate::Unjudged;

/// Seconds a git command may take before the gate gives up judging the change; a command that reads several objects
/// may take this long for each.
const TIMEOUT: u64 = 60;

/// `git -C cwd args`, run as [`process::run`] runs a program, for a command whose failure the caller interprets: its
/// exit status and what it printed, as git printed it. Errs when git cannot be started or runs longer than a minute.
pub fn run<S: AsRef<OsStr>>(cwd: &Path, args: &[S]) -> Result<Finished, Unjudged> {
    run_fed(cwd, args, &Fed::default())
}

/// The variable that names the index git reads and writes in place of the repository's own, by a path git resolves in
/// the directory it runs in.
const INDEX: &str = "GIT_INDEX_FILE";

/// What a git command [`run_fed`] runs takes beside its arguments.
struct Fed<'a> {
    /// What git reads on its standard input; empty for nothing.
    input: &'a [u8],
    /// Variables set for git beside those every tool gets, as [`INDEX`].
    env: &'a [(&'a str, &'a OsStr)],
    /// Seconds the command may take.
    seconds: u64,
}

impl Default for Fed<'_> {
    fn default() -> Self {
        Fed { input: &[], env: &[], seconds: TIMEOUT }
    }
}

/// [`run`] with what `fed` says in place of its nothing on standard input, no variables and a minute.
fn run_fed<S: AsRef<OsStr>>(cwd: &Path, args: &[S], fed: &Fed) -> Result<Finished, Unjudged> {
    let mut argv: Vec<&OsStr> = vec![OsStr::new("git"), OsStr::new("-C"), cwd.as_os_str()];
    argv.extend(args.iter().map(AsRef::as_ref));
    let Fed { input, env, seconds } = *fed;
    let extras = Extras { input, env, ..Extras::default() };
    match process::run_with(&argv, Path::new("."), Duration::from_secs(seconds), &extras) {
        Err(e) => Err(Unjudged(format!("{}: {e}", command(cwd, args)))),
        Ok(done) if done.stopped => {
            Err(Unjudged(format!("{}: did not finish within {seconds} seconds", command(cwd, args))))
        }
        Ok(done) => Ok(done),
    }
}

/// The standard output of `git -C cwd args`, as git printed it. Errs as [`run`] does, and when git exits with a
/// status other than 0.
pub fn output<S: AsRef<OsStr>>(cwd: &Path, args: &[S]) -> Result<Vec<u8>, Unjudged> {
    output_fed(cwd, args, &Fed::default())
}

/// [`output`] as [`run_fed`] runs git.
fn output_fed<S: AsRef<OsStr>>(cwd: &Path, args: &[S], fed: &Fed) -> Result<Vec<u8>, Unjudged> {
    let done = run_fed(cwd, args, fed)?;
    if done.status != 0 {
        let said = text::lossless(&done.stderr);
        return Err(Unjudged(format!("{} failed: {}", command(cwd, args), text::py_strip(&said))));
    }
    Ok(done.stdout)
}

/// The contents of the objects of the repository at `cwd` that `ids`, their full object ids in hex, name, in the
/// order given, all read by one `git cat-file --batch`, which may take a minute for each object, as long as a git
/// command per object would have: a partial clone fetches each missing object from its remote in turn. Errs as
/// [`output`] does, and when the repository has no object of one of the ids.
pub fn objects(cwd: &Path, ids: &[&[u8]]) -> Result<Vec<Vec<u8>>, Unjudged> {
    if ids.is_empty() {
        return Ok(vec![]);
    }
    let args = ["cat-file", "--batch"];
    let input: Vec<u8> = ids.iter().flat_map(|id| [*id, b"\n"]).flatten().copied().collect();
    let seconds = TIMEOUT.saturating_mul(ids.len() as u64);
    let printed = output_fed(cwd, &args, &Fed { input: &input, seconds, ..Fed::default() })?;
    let failed = |why: String| Unjudged(format!("{}: {why}", command(cwd, &args)));
    let mut rest = printed.as_slice();
    let mut out = Vec::with_capacity(ids.len());
    for id in ids {
        // Each object is printed as `<id> <type> <size>\n<contents>\n`, one git does not have as `<id> missing\n`.
        let end = rest.iter().position(|&b| b == b'\n').unwrap_or(rest.len());
        let header = &rest[..end];
        let size = header.rsplit(|&b| b == b' ').next().and_then(|n| std::str::from_utf8(n).ok()?.parse().ok());
        let contents = size.filter(|_| header.starts_with(id)).and_then(|n: usize| rest.get(end + 1..end + 1 + n));
        let Some(contents) = contents else {
            return Err(failed(format!("printed `{}` for {}", text::lossless(header), text::lossless(id))));
        };
        out.push(contents.to_vec());
        rest = rest.get(end + 2 + contents.len()..).unwrap_or_default();
    }
    Ok(out)
}

/// The files of the working tree at `root`, a repository's top level, that the gate judges, by their paths from
/// `root` in byte order, each once: those git tracks, whether or not the working tree still holds them, and those it
/// neither tracks nor ignores ([`untracked_files`]), so that a change judged before it is committed is judged whole.
/// Errs as [`output`] does.
pub fn judged_files(root: &Path) -> Result<Vec<OsString>, Unjudged> {
    let listed = output(root, &["ls-files", "-z", "--cached", "--others", "--exclude-standard"])?;
    let mut out = names(&listed);
    out.sort();
    out.dedup();
    Ok(out)
}

/// The files of the working tree at `root`, a repository's top level, that git neither tracks nor ignores, by their
/// paths from `root`, in git's order: the files git would add for `git add --all`, but that a directory holding a
/// repository of its own is the one path `<dir>/`, for all it holds. Errs as [`output`] does.
pub fn untracked_files(root: &Path) -> Result<Vec<OsString>, Unjudged> {
    Ok(names(&output(root, &["ls-files", "-z", "--others", "--exclude-standard"])?))
}

/// The files named `*.py` of the working tree at `root`, a repository's top level, that [`judged_files`] leaves out, by
/// their paths from `root`, in no set order, one perhaps twice: those git ignores, and those a checked-out submodule
/// tracks. A repository in the tree that is no submodule gives none. Errs as [`output`] does.
pub fn unjudged_python_files(root: &Path) -> Result<Vec<OsString>, Unjudged> {
    let ignored = ["ls-files", "-z", "--others", "--ignored", "--exclude-standard", "--", "*.py"];
    let mut out = names(&output(root, &ignored)?);
    out.extend(names(&output(root, &["ls-files", "-z", "--cached", "--recurse-submodules", "--", "*.py"])?));
    Ok(out)
}

/// Whether git lists the files in the directory `dir` of the working tree at `root`, a repository's top level, one that
/// [`judged_files`] gives as a path of its own: true for a submodule, false for another repository, untracked or
/// tracked as a commit alone, and for a submodule that is not checked out. Errs as [`output`] does.
pub fn enters(root: &Path, dir: &OsStr) -> Result<bool, Unjudged> {
    let args = ["--literal-pathspecs", "ls-files", "-z", "--cached", "--recurse-submodules", "--"].map(OsStr::new);
    let listed = names(&output(root, &[&args[..], &[dir]].concat())?);
    Ok(!listed.is_empty() && listed != [dir])
}

/// The paths of a `git ls-files -z`'s output, `listed`, in its order.
fn names(listed: &[u8]) -> Vec<OsString> {
    listed.split(|&b| b == 0).filter(|n| !n.is_empty()).map(|n| OsString::from_vec(n.to_vec())).collect()
}

/// The working tree of a repository as git sees it once each of its [`untracked_files`] is added with `git add
/// --intent-to-add`: a command [`UntrackedAdded::output`] runs, such as `git diff`, takes those files for added ones,
/// beside what git tracks, and no others. A directory holding a repository of its own stays untracked. The
/// repository's own index is never written: the commands read a copy of it, which goes when this value does.
pub struct UntrackedAdded {
    root: PathBuf,
    /// The copy of the repository's index with the untracked files added, and the directory of the gate's own that
    /// holds it; None when the working tree has no file to add, and the commands read the repository's own.
    index: Option<(OsString, ScratchDirectory)>,
}

impl UntrackedAdded {
    /// The working tree of the repository whose top level is `root`, as it is now. Errs when git cannot find or add
    /// the files, or, when there are some, the index cannot be copied to a directory of the gate's own in the
    /// system's temporary one.
    pub fn new(root: &Path) -> Result<UntrackedAdded, Unjudged> {
        let added: Vec<OsString> =
            untracked_files(root)?.into_iter().filter(|n| !n.as_bytes().ends_with(b"/")).collect();
        if added.is_empty() {
            return Ok(UntrackedAdded { root: root.to_path_buf(), index: None });
        }
        let dir = ScratchDirectory::new(&std::env::temp_dir())
            .map_err(|e| Unjudged(format!("could not make a directory for a copy of git's index: {e}")))?;
        let index = dir.path().join("index").into_os_string();
        let own = root.join(OsString::from_vec(first_line(output(root, &["rev-parse", "--git-path", "index"])?)));
        copy_index(&own, Path::new(&index))?;
        let input: Vec<u8> = added.iter().flat_map(|n| [n.as_bytes(), b"\0"]).flatten().copied().collect();
        // --sparse: outside a sparse checkout's cone git lists untracked files but refuses to add them without it.
        let args = [
            "--literal-pathspecs",
            "add",
            "--intent-to-add",
            "--sparse",
            "--pathspec-from-file=-",
            "--pathspec-file-nul",
        ];
        output_fed(root, &args, &Fed { input: &input, env: &[(INDEX, &index)], ..Fed::default() })?;
        Ok(UntrackedAdded { root: root.to_path_buf(), index: Some((index, dir)) })
    }

    /// The standard output of `git -C root args`, `root` the top level [`UntrackedAdded::new`] was given, run on its
    /// working tree with the untracked files added. Errs as [`output`] does.
    pub fn output<S: AsRef<OsStr>>(&self, args: &[S]) -> Result<Vec<u8>, Unjudged> {
        let env: Vec<(&str, &OsStr)> = self.index.iter().map(|(index, _)| (INDEX, index.as_os_str())).collect();
        output_fed(&self.root, args, &Fed { env: &env, ..Fed::default() })
    }
}

/// Writes every file git tracks at `commit` in the repository whose working tree's top is `root` to `dest`, an existing
/// empty directory, as a checkout of it would: with the line ends and filters the commit's own attributes ask for, each
/// filter started at `root`, a symbolic link as a link, wherever it points, and a submodule as an empty directory.
/// `export-ignore` and `export-subst`, which are for archives, change nothing. git itself writes nothing to the
/// repository, its index or its working tree, and runs none of its hooks; a filter may write where it starts, in the
/// working tree.
///
/// Gives back the submodules, each by its path and the commit recorded for it, in git's order. Errs as [`output`]
/// does, but that writing the files may take [`process::TOOL_TIMEOUT`]; when a file would land outside `dest`, its
/// path leading out of it or through a link of the commit's own; and when no directory for a scratch index can be
/// made in the system's temporary one. `dest` may then hold part of the files.
pub fn check_out(root: &Path, commit: &str, dest: &Path) -> Result<Vec<(OsString, String)>, Unjudged> {
    let listed = output(root, &["ls-tree", "-r", "-z", commit])?;
    // Each entry is `<mode> <type> <object>\t<path>`; a submodule's mode is 160000 and its object the commit.
    let entries: Vec<(&[u8], &OsStr)> =
        entries_split_at(&listed, b'\t').map(|(meta, path)| (meta, OsStr::from_bytes(path))).collect();
    // A malformed tree may hold a link and, by the same name, a directory: git would keep one of them without a word.
    let paths: HashSet<&Path> = entries.iter().map(|(_, path)| Path::new(path)).collect();
    if let Some((below, above)) =
        paths.iter().find_map(|path| Some((path, path.ancestors().skip(1).find(|a| paths.contains(a))?)))
    {
        let (below, above) = (text::shown_path(below.as_os_str()), text::shown_path(above.as_os_str()));
        return Err(Unjudged(format!("the commit {commit} holds `{below}` below `{above}`, which is no directory")));
    }

    let failed = |e| Unjudged(format!("could not make a directory for an index of the commit {commit}: {e}"));
    let dir = ScratchDirectory::new(&std::env::temp_dir()).map_err(failed)?;
    // git enters `dest` before it opens the index, and takes an index it does not find there, as by a path relative to
    // the gate's own directory, for an empty one: it would write nothing and succeed.
    let index = std::path::absolute(dir.path().join("index")).map_err(failed)?;
    let dest = std::path::absolute(dest).map_err(failed)?;
    // The repository's own settings would have the index leave out what a sparse checkout does, keep part of itself in
    // the repository, and call a hook once written.
    let settings = ["-c", "core.sparseCheckout=false", "-c", "core.splitIndex=false", "-c", "core.hooksPath=/dev/null"];
    // Refuses a path that leads out of the tree, or into `.git`.
    output_fed(
        root,
        &[&settings[..], &["read-tree", commit]].concat(),
        &Fed { env: &[(INDEX, index.as_os_str())], ..Fed::default() },
    )?;

    // The copy is git's work tree, as git reads the attributes of the one it has before the index's, and so the
    // commit's. But git starts filters at the work tree's top, where one named by a relative path is not there yet.
    let top = std::path::absolute(root).map_err(failed)?;
    let filters = filters_started_at_top(root)?;
    let mut env = vec![(INDEX, index.as_os_str()), (FILTERS_TOP, top.as_os_str())];
    env.extend(filters.iter().map(|f| (f.variable.as_str(), f.command.as_os_str())));
    let mut work_tree = OsString::from("--work-tree=");
    work_tree.push(dest);
    let mut args: Vec<&OsStr> = settings.iter().map(OsStr::new).collect();
    args.extend(filters.iter().map(|f| f.option.as_os_str()));
    args.extend([&work_tree, OsStr::new("checkout-index"), OsStr::new("--all")]);
    output_fed(root, &args, &Fed { env: &env, seconds: process::TOOL_TIMEOUT, ..Fed::default() })?;

    let submodules = entries.iter().filter(|(meta, _)| meta.starts_with(b"160000 "));
    let recorded = |meta: &[u8]| text::lossless(meta.rsplit(|&b| b == b' ').next().unwrap_or_default());
    Ok(submodules.map(|(meta, path)| (path.to_os_string(), recorded(meta))).collect())
}

/// The variable that holds the absolute path of the directory a [`Filter`]'s command starts in.
const FILTERS_TOP: &str = "GATE_FILTERS_TOP";

/// One of the commands git's configuration gives a filter for writing files, made to start in [`FILTERS_TOP`].
struct Filter {
    /// The variable to set to `command`, which `option` names.
    variable: String,
    /// The shell command.
    command: OsString,
    /// The option of git that has it run `command` in place of the configured one.
    option: OsString,
}

/// The [`Filter`]s of the configuration git reads in the repository at `root`, but for those set to nothing, which are
/// off. Errs as [`output`] does.
fn filters_started_at_top(root: &Path) -> Result<Vec<Filter>, Unjudged> {
    let listed = output(root, &["config", "-z", "--list"])?;
    // Each entry is `<key>\n<value>`; of a key set more than once the last counts.
    let configured: BTreeMap<&[u8], &[u8]> = entries_split_at(&listed, b'\n').collect();
    let writes = |key: &[u8]| key.starts_with(b"filter.") && (key.ends_with(b".smudge") || key.ends_with(b".process"));
    let on = configured.into_iter().filter(|(key, command)| writes(key) && !command.is_empty());
    let started_at_top = |(n, (key, configured)): (usize, (&[u8], &[u8]))| {
        let variable = format!("GATE_FILTER_{n}");
        let mut command = OsString::from(format!("cd \"${FILTERS_TOP}\" || exit\n"));
        command.push(OsStr::from_bytes(configured));
        // Not `-c <key>=<value>`, which ends the key at the first `=`, one in the filter's name included.
        let mut option = OsString::from("--config-env=");
        option.push(OsStr::from_bytes(key));
        option.push(format!("={variable}"));
        Filter { variable, command, option }
    };
    Ok(on.enumerate().map(started_at_top).collect())
}

/// Copies the index file at `own` to `copy` with its modification time, by which git tells a file it must read again
/// from one whose recorded state it may trust (https://git-scm.com/docs/racy-git); none at `own`, as in a repository
/// with nothing added yet, copies nothing, which git reads as an empty index. Errs when the copy cannot be made.
fn copy_index(own: &Path, copy: &Path) -> Result<(), Unjudged> {
    let failed =
        |e: std::io::Error| Unjudged(format!("could not copy git's index {}: {e}", text::shown_path(own.as_os_str())));
    let modified = match std::fs::metadata(own) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        meta => meta.and_then(|m| m.modified()).map_err(failed)?,
    };
    std::fs::copy(own, copy).map_err(failed)?;
    let file = std::fs::File::options().write(true).open(copy).map_err(failed)?;
    file.set_modified(modified).map_err(failed)
}

/// The two parts of each entry of `listed`, a list git printed with `-z`, each entry ended by a NUL: what stands before
/// the entry's first `separator` and what stands after it. An entry without one is left out.
pub(crate) fn entries_split_at(listed: &[u8], separator: u8) -> impl Iterator<Item = (&[u8], &[u8])> {
    listed.split(|&b| b == 0).filter_map(move |entry| {
        let at = entry.iter().position(|&b| b == separator)?;
        Some((&entry[..at], &entry[at + 1..]))
    })
}

/// What git printed, `printed`, up to the newline that ends its one line.
pub fn first_line(mut printed: Vec<u8>) -> Vec<u8> {
    if let Some(end) = printed.iter().position(|&b| b == b'\n') {
        printed.truncate(end);
    }
    printed
}

/// `git -C cwd args` as a shell would take it, for a message.
fn command<S: AsRef<OsStr>>(cwd: &Path, args: &[S]) -> String {
    let mut words = vec!["git".to_string(), "-C".to_string(), text::lossless(cwd.as_os_str().as_bytes())];
    words.extend(args.iter().map(|a| text::lossless(a.as_ref().as_bytes())));
    words.iter().map(|w| shell_quote(w)).collect::<Vec<_>>().join(" ")
}

/// `word` quoted for a POSIX shell as Python's `shlex.quote` quotes it: as it is when it holds only letters, digits
/// and `_@%+=:,./-`, else in single quotes ([`shell_quote_bytes`]).
pub fn shell_quote(word: &str) -> String {
    String::from_utf8(shell_quote_bytes(word.as_bytes())).expect("quoting adds only ASCII to UTF-8")
}

/// The bytes `word`, such as a path that need not be UTF-8, quoted for a POSIX shell as [`shell_quote`] says, each
/// byte kept as it is.
pub fn shell_quote_bytes(word: &[u8]) -> Vec<u8> {
    let plain = |b: &u8| b.is_ascii_alphanumeric() || b"_@%+=:,./-".contains(b);
    if !word.is_empty() && word.iter().all(plain) {
        return word.to_vec();
    }
    let mut out = b"'".to_vec();
    for &b in word {
        match b {
            b'\'' => out.extend(b"'\"'\"'"),
            b => out.push(b),
        }
    }
    out.push(b'\'');
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scratch::ScratchDir;

    #[test]
    fn shell_quote_is_shlex_s() {
        assert_eq!(shell_quote("a/b.py"), "a/b.py");
        assert_eq!(shell_quote(""), "''");
        assert_eq!(shell_quote("a b"), "'a b'");
        assert_eq!(shell_quote("it's"), "'it'\"'\"'s'");
        assert_eq!(shell_quote_bytes(b"/tmp/a\xff b"), b"'/tmp/a\xff b'");
    }

    #[test]
    fn objects_are_read_in_the_order_asked_and_a_missing_one_is_an_error() {
        let dir = ScratchDir::new();
        output(&dir, &["init", "--quiet"]).unwrap();
        let mut ids = vec![];
        for contents in ["one\n", "", "two\nlines\n"] {
            let file = dir.join("f");
            std::fs::write(&file, contents).unwrap();
            let id = output(&dir, &[OsStr::new("hash-object"), OsStr::new("-w"), file.as_os_str()]).unwrap();
            ids.push(id.trim_ascii().to_vec());
        }
        let asked: Vec<&[u8]> = [2, 0, 1, 2].iter().map(|&k| ids[k].as_slice()).collect();
        let read = objects(&dir, &asked);
        let missing = objects(&dir, &[ids[0].as_slice(), &[b'0'; 40]]);
        assert_eq!(read.unwrap(), [&b"two\nlines\n"[..], b"one\n", b"", b"two\nlines\n"]);
        let Err(Unjudged(said)) = missing else { panic!("a missing object was read") };
        assert!(said.ends_with(&format!("cat-file --batch: printed `{0} missing` for {0}", "0".repeat(40))), "{said}");
    }

    #[test]
    fn python_files_git_ignores_and_those_of_a_submodule_are_listed_apart_from_the_judged() {
        let dir = ScratchDir::new();
        let (root, library) = (dir.join("root"), dir.join("library"));
        let git = |cwd: &Path, args: &[&str]| output(cwd, args).unwrap();
        for repository in [&root, &library] {
            std::fs::create_dir_all(repository.join("made")).unwrap();
            git(repository, &["init", "--quiet"]);
        }
        std::fs::write(library.join("a.py"), "").unwrap();
        git(&library, &["add", "-A"]);
        git(&library, &[&COMMITTER[..], &["commit", "--quiet", "-m", "base"]].concat());
        let from = library.to_str().unwrap();
        git(&root, &["-c", "protocol.file.allow=always", "submodule", "--quiet", "add", from, "vendor"]);
        std::fs::write(root.join(".gitignore"), "made/\n").unwrap();
        std::fs::write(root.join("made/b.py"), "").unwrap();
        std::fs::write(root.join("made/b.txt"), "").unwrap();
        assert_eq!(unjudged_python_files(&root).unwrap(), ["made/b.py", "vendor/a.py"]);
        let judged = judged_files(&root).unwrap();
        assert_eq!(judged, [".gitignore", ".gitmodules", "vendor"]);
    }

    #[test]
    fn untracked_files_are_judged_and_diffed_as_added_but_for_ignored_ones_and_a_repository_of_their_own() {
        let dir = ScratchDir::new();
        std::fs::create_dir_all(dir.join("nested")).unwrap();
        let git = |cwd: &Path, args: &[&str]| output(cwd, args).unwrap();
        git(&dir, &["init", "--quiet"]);
        std::fs::write(dir.join(".gitignore"), "ignored.txt\n").unwrap();
        std::fs::write(dir.join("old.txt"), "one\ntwo\nthree\nfour\n").unwrap();
        git(&dir, &["add", "-A"]);
        git(&dir, &[&COMMITTER[..], &["commit", "--quiet", "-m", "base"]].concat());
        std::fs::rename(dir.join("old.txt"), dir.join("moved.txt")).unwrap();
        std::fs::write(dir.join("ignored.txt"), "").unwrap();
        std::fs::write(dir.join("new.txt"), "new\n").unwrap();
        git(&dir.join("nested"), &["init", "--quiet"]);
        std::fs::write(dir.join("nested/inner.txt"), "").unwrap();
        let index = std::fs::read(dir.join(".git/index")).unwrap();

        let judged = judged_files(&dir).unwrap();
        let tree = UntrackedAdded::new(&dir).unwrap();
        let diffed = tree.output(&["diff", "--name-status", "-M", "HEAD"]).unwrap();
        let after = std::fs::read(dir.join(".git/index")).unwrap();
        let names: Vec<&str> = judged.iter().map(|n| n.to_str().unwrap()).collect();
        assert_eq!(names, [".gitignore", "moved.txt", "nested/", "new.txt", "old.txt"]);
        assert_eq!(String::from_utf8(diffed).unwrap(), "R100\told.txt\tmoved.txt\nA\tnew.txt\n");
        assert_eq!(after, index, "the repository's own index changed");
    }

    /// The `git -c` arguments a test's commit is made with, whatever the user's configuration.
    const COMMITTER: [&str; 6] = ["-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false"];

    #[test]
    fn an_untracked_file_outside_a_sparse_checkout_s_cone_is_diffed_as_added() {
        let scratch = ScratchDir::new();
        let dir = &*scratch;
        let git = |args: &[&str]| output(dir, args).unwrap();
        git(&["init", "--quiet"]);
        for path in ["a/kept.txt", "b/out.txt"] {
            std::fs::create_dir_all(dir.join(path).parent().unwrap()).unwrap();
            std::fs::write(dir.join(path), "").unwrap();
        }
        git(&["add", "-A"]);
        git(&[&COMMITTER[..], &["commit", "--quiet", "-m", "base"]].concat());
        git(&["sparse-checkout", "set", "--cone", "a"]);
        std::fs::create_dir_all(dir.join("b")).unwrap();
        std::fs::write(dir.join("b/new.txt"), "new\n").unwrap();

        let tree = UntrackedAdded::new(dir).unwrap();
        let diffed = tree.output(&["diff", "--name-status", "HEAD"]).unwrap();
        assert_eq!(String::from_utf8(diffed).unwrap(), "A\tb/new.txt\n");
    }

    /// A repository at `dir` whose one commit holds `files`, (path, contents).
    fn committed(dir: &Path, files: &[(&str, &str)]) {
        output(dir, &["init", "--quiet"]).unwrap();
        for (path, contents) in files {
            std::fs::create_dir_all(dir.join(path).parent().unwrap()).unwrap();
            std::fs::write(dir.join(path), contents).unwrap();
        }
        output(dir, &["add", "-A"]).unwrap();
        output(dir, &[&COMMITTER[..], &["commit", "--quiet", "-m", "base"]].concat()).unwrap();
    }

    #[test]
    fn a_checkout_holds_every_file_as_committed_whatever_the_archive_attributes_say() {
        let (repo, dest) = (ScratchDir::new(), ScratchDir::new());
        let attributes = "/tests export-ignore\nversion.txt export-subst\n*.bat eol=crlf\n";
        let version = "$Format:%H$\n";
        let files =
            [(".gitattributes", attributes), ("tests/a.txt", "a\n"), ("version.txt", version), ("run.bat", "x\n")];
        committed(&repo, &files);
        assert_eq!(check_out(&repo, "HEAD", &dest).unwrap(), []);
        let read = |path: &str| std::fs::read_to_string(dest.join(path)).unwrap();
        assert_eq!(read("tests/a.txt"), "a\n");
        assert_eq!(read("version.txt"), version);
        assert_eq!(read(".gitattributes"), attributes);
        // The attributes that are not for archives hold, as in any checkout.
        assert_eq!(read("run.bat"), "x\r\n");
    }

    #[test]
    fn a_checkout_s_filters_start_at_the_repository_s_top_as_the_commit_s_attributes_ask() {
        use std::os::unix::fs::PermissionsExt;
        let (repo, dest) = (ScratchDir::new(), ScratchDir::new());
        // a.txt is written before the script that smudges it, z.txt after.
        let files = [
            (".gitattributes", "*.txt filter=smudged\n*.log filter=a=b\n*.off filter=off\n"),
            ("a.txt", "raw\n"),
            ("plain.md", "raw\n"),
            ("q.log", "raw\n"),
            ("r.off", "raw\n"),
            ("scripts/smudge.sh", "#!/bin/sh\nsed s/raw/smudged/\n"),
            ("z.txt", "raw\n"),
        ];
        committed(&repo, &files);
        let script = repo.join("scripts/smudge.sh");
        std::fs::set_permissions(script, std::fs::Permissions::from_mode(0o755)).unwrap();
        output(&repo, &["config", "filter.smudged.smudge", "./scripts/smudge.sh # of %f"]).unwrap();
        // Answers git's greeting as no filter does, so git leaves the file as it is; its name is one `git -c` cannot
        // hold.
        output(&repo, &["config", "filter.a=b.process", r"pwd >started-in; printf '0009nope\n'; cat >/dev/null"])
            .unwrap();
        // Set twice, the last time to nothing, which turns it off.
        output(&repo, &["config", "--add", "filter.off.smudge", "echo wrong"]).unwrap();
        output(&repo, &["config", "--add", "filter.off.smudge", ""]).unwrap();
        // The working tree's attributes are not the commit's.
        std::fs::write(repo.join(".gitattributes"), "*.md filter=smudged\n").unwrap();
        for required in ["false", "true"] {
            output(&repo, &["config", "filter.smudged.required", required]).unwrap();
            let dest = dest.join(required);
            std::fs::create_dir(&dest).unwrap();
            check_out(&repo, "HEAD", &dest).unwrap();
            let read = |path: &str| std::fs::read_to_string(dest.join(path)).unwrap();
            assert_eq!((read("a.txt"), read("z.txt")), ("smudged\n".into(), "smudged\n".into()), "{required}");
            for path in ["plain.md", "q.log", "r.off"] {
                assert_eq!(read(path), "raw\n", "{path}, {required}");
            }
            assert!(repo.join("started-in").is_file() && !dest.join("started-in").exists(), "{required}");
        }
    }

    #[test]
    fn a_checkout_is_whole_and_leaves_the_repository_alone_whatever_its_settings() {
        use std::os::unix::fs::PermissionsExt;
        let (repo, dest) = (ScratchDir::new(), ScratchDir::new());
        committed(&repo, &[("a/kept.txt", ""), ("b/out.txt", "")]);
        output(&repo, &["sparse-checkout", "set", "--cone", "--sparse-index", "a"]).unwrap();
        output(&repo, &["config", "core.splitIndex", "true"]).unwrap();
        let hook = repo.join(".git/hooks/post-index-change");
        std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
        std::fs::write(&hook, "#!/bin/sh\ntouch \"$(git rev-parse --git-dir)/hook-ran\"\n").unwrap();
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
        let held = || {
            let entries = std::fs::read_dir(repo.join(".git")).unwrap();
            let mut names: Vec<OsString> = entries.map(|e| e.unwrap().file_name()).collect();
            names.sort();
            (names, std::fs::read(repo.join(".git/index")).unwrap())
        };
        let before = held();
        check_out(&repo, "HEAD", &dest).unwrap();
        assert!(dest.join("a/kept.txt").is_file() && dest.join("b/out.txt").is_file());
        assert!(held() == before, "the checkout wrote to the repository");
        assert!(!repo.join("b").exists());
    }

    #[test]
    fn a_failing_command_names_itself_and_git_s_complaint() {
        let Err(Unjudged(said)) = output(Path::new("/"), &["rev-parse", "--verify", "no such rev"]) else {
            panic!("rev-parse succeeded outside a repository")
        };
        assert!(said.starts_with("git -C / rev-parse --verify 'no such rev' failed: "), "{said}");
    }
}
