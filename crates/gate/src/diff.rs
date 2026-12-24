//! What a change is, read from `git diff -U0`: the files it touches, the lines each gains or loses, and the paths as
//! git quotes them. The diff is bytes, as git prints it, and each path is the file's own name in bytes, so a line or
//! a name that is not UTF-8 is judged like any other.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::iter::Peekable;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::sync::LazyLock;

use regex::bytes::Regex;

use crate::git::UntrackedAdded;
use crate::{text, Unjudged};

/// Line numbers, from 1, by a file's path relative to the tree's top. Which tree, and which lines, each producer
/// says; a file with no lines maps to an empty set, which differs from its absence.
pub type ChangedLines = BTreeMap<OsString, BTreeSet<u32>>;

/// The option that has `git diff` list each submodule at another commit, or with edits to its tracked files: git's
/// default, whatever `diff.ignoreSubmodules` or a `.gitmodules` says.
const SUBMODULES_KEPT: &str = "--ignore-submodules=untracked";

/// The most files one `git diff` is given by name, so that a change to a large vendored tree does not put more on a
/// command line than the system allows (E2BIG).
const MOST_NAMED: usize = 500;

/// `git diff -U0` from `base` to the files of `tree`, those git tracks and those it neither tracks nor ignores, in
/// the one shape [`changed_lines`] parses, whatever the user's git config. With `pathspecs`, git's, only the files
/// they match: a rename from a file they leave out is an added file. Only git's `\n` ends a line of it, so nothing
/// inside an added line can pass for a header.
///
/// A file git diffs as binary, by its contents or by a `.gitattributes` that marks it `-diff` or `binary`, has no hunk,
/// but for one `is_source` holds of, asked of its path on each side: that one's lines are diffed all the same, in a
/// second entry after every file's first. Errs as [`UntrackedAdded::output`] does.
pub fn change_diff(
    tree: &UntrackedAdded,
    base: &str,
    pathspecs: &[&str],
    is_source: impl Fn(&OsStr) -> bool,
) -> Result<Vec<u8>, Unjudged> {
    let mut diff = diff_output(tree, &["-U0", "-M"], base, pathspecs)?;
    let binary = binary_files(tree, base, pathspecs)?;
    let in_place: Vec<OsString> = binary.in_place.into_iter().filter(|path| is_source(path)).collect();
    for paths in in_place.chunks(MOST_NAMED) {
        let named: Vec<OsString> = paths.iter().map(|path| literal_pathspec(path)).collect();
        let shown = diff_output(tree, &["-U0", "--text", "--no-renames"], base, &named)?;
        diff.extend(entries_of(&shown, &paths.iter().map(OsString::as_os_str).collect()));
    }
    for file in binary.renamed.iter().filter(|file| is_source(&file.before) || is_source(&file.after)) {
        // The base's object against the one file: git pairs nothing itself, so not another file than above.
        diff.extend(diff_output(tree, &["-U0", "--text"], &file.object, &[literal_pathspec(&file.after)])?);
    }
    Ok(diff)
}

/// The files of a change that git diffs as binary.
#[derive(Default)]
struct BinaryFiles {
    /// Those edited, added or deleted, by their one path.
    in_place: Vec<OsString>,
    renamed: Vec<BinaryRename>,
}

/// A file git diffs as binary that the change renames.
struct BinaryRename {
    /// Its path at the base.
    before: OsString,
    /// Its path in the working tree.
    after: OsString,
    /// The full id of its contents at the base. git is given this for them and never `<commit>:<before>`: it reads a
    /// path there for revision syntax, such as `..`, first.
    object: OsString,
}

/// The files, of those [`change_diff`] diffs, that git diffs as binary. Errs as [`UntrackedAdded::output`] does, and
/// when git counts the lines of a rename it does not list.
fn binary_files(tree: &UntrackedAdded, base: &str, pathspecs: &[&str]) -> Result<BinaryFiles, Unjudged> {
    let listed = diff_output(tree, &["--raw", "--no-abbrev", "--numstat", "-z", "-M"], base, pathspecs)?;
    let name = |field: &[u8]| OsString::from_vec(field.to_vec());
    // git gives every file first as --raw words it, then every one as --numstat does.
    let mut fields = listed.split(|&b| b == 0).peekable();
    let objects = renamed_objects(&mut fields);
    let mut out = BinaryFiles::default();
    for (before, after) in binary_in_numstat(fields) {
        let Some(before) = before else {
            out.in_place.push(name(after));
            continue;
        };
        let Some(object) = objects.get(after) else {
            let after = text::shown_path(OsStr::from_bytes(after));
            return Err(Unjudged(format!("git diff --raw lists no rename to {after}")));
        };
        out.renamed.push(BinaryRename { before: name(before), after: name(after), object: name(object) });
    }
    Ok(out)
}

/// The full id of the contents at the base of each file renamed, by its new path. `fields` are the NUL-ended fields of
/// a `git diff --raw --no-abbrev -z -M`; this takes that list off their front and leaves what follows it.
fn renamed_objects<'l>(fields: &mut Peekable<impl Iterator<Item = &'l [u8]>>) -> BTreeMap<&'l [u8], &'l [u8]> {
    let mut objects = BTreeMap::new();
    // Each file is `:<mode> <mode> <object> <object> <letter>` and, in the next field, its path, two fields for a
    // rename's old and new ones; a rename's letter is `R`, with how alike the two are after it.
    while let Some(entry) = fields.next_if(|field| field.starts_with(b":")) {
        let mut words = entry.split(|&b| b == b' ').skip(2);
        let (object, letter) = (words.next(), words.nth(1));
        // The path, a rename's old one.
        fields.next();
        if letter.is_some_and(|letter| letter.starts_with(b"R")) {
            objects.extend(fields.next().zip(object));
        }
    }
    objects
}

/// The paths of each file that `fields`, the NUL-ended fields of a `git diff --numstat -z -M`, count as binary, in
/// git's order: its path at the base, None unless the change renames it, and its path in the working tree, or its one
/// path where it is only on one side.
fn binary_in_numstat<'l>(mut fields: impl Iterator<Item = &'l [u8]>) -> Vec<(Option<&'l [u8]>, &'l [u8])> {
    let mut out = vec![];
    // Each file is `<added>\t<removed>\t<path>`, both counts `-` for a binary one; a rename's path is empty there, its
    // old and new ones the next two fields. A path can itself hold a tab. The list ends with an empty field.
    while let Some(entry) = fields.next() {
        let Some(path) = entry.splitn(3, |&b| b == b'\t').nth(2) else { continue };
        let paths = if path.is_empty() { fields.next().map(Some).zip(fields.next()) } else { Some((None, path)) };
        out.extend(paths.filter(|_| entry.starts_with(b"-\t-\t")));
    }
    out
}

/// The entries of `diff`, a `git diff -U0 --no-renames`, for the files at `paths` alone.
fn entries_of(diff: &[u8], paths: &BTreeSet<&OsStr>) -> Vec<u8> {
    let mut out = vec![];
    let mut wanted = false;
    for line in diff.split_inclusive(|&b| b == b'\n') {
        // A line of a file opens with `+`, `-` or `\`, so only an entry's own header opens with this.
        if let Some(names) = line.strip_prefix(b"diff --git ") {
            let path = diff_git_path(names.strip_suffix(b"\n").unwrap_or(names));
            wanted = path.is_some_and(|path| paths.contains(path.as_os_str()));
        }
        if wanted {
            out.extend_from_slice(line);
        }
    }
    out
}

/// The git pathspec of the file at `path`, from the tree's top, whatever characters its name holds. It matches every
/// file under a directory at that path too, as one the change puts in the file's place, or the file in its.
fn literal_pathspec(path: &OsStr) -> OsString {
    let mut spec = OsString::from(":(top,literal)");
    spec.push(path);
    spec
}

/// What `git diff options` prints from `base`, a commit, to the files of `tree` that `pathspecs` match, all of them
/// when there are none, or from `base`, a blob's full id, to the one file `pathspecs` name, with every setting of the
/// user's or the change's that would alter its lines or names overridden. Errs as [`UntrackedAdded::output`] does.
fn diff_output<S: AsRef<OsStr>>(
    tree: &UntrackedAdded,
    options: &[&str],
    base: impl AsRef<OsStr>,
    pathspecs: &[S],
) -> Result<Vec<u8>, Unjudged> {
    let mut args = vec!["-c", "core.quotePath=false", "diff"];
    args.extend_from_slice(options);
    args.extend([
        "--no-color",
        "--no-ext-diff",
        // Each has a git config key, and the last a key in `.gitmodules` too, which the change itself may set: hunks
        // joined over the lines between them, a file diffed as its textconv prints it, a submodule's commits or files
        // in place of the one line of its commit id, and submodules left out.
        "--inter-hunk-context=0",
        "--no-textconv",
        "--submodule=short",
        SUBMODULES_KEPT,
        "--src-prefix=a/",
        "--dst-prefix=b/",
    ]);
    let mut args: Vec<&OsStr> = args.into_iter().map(OsStr::new).collect();
    args.extend([base.as_ref(), OsStr::new("--")]);
    args.extend(pathspecs.iter().map(AsRef::as_ref));
    tree.output(&args)
}

/// One file a change touches: its path at the base and in the working tree, None on the side where it does
/// not exist; a rename pairs the two as [`change_diff`] does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChangedFile {
    pub before: Option<OsString>,
    pub after: Option<OsString>,
}

/// Each file of `tree` changed since `base`, of those [`change_diff`] diffs; `pathspecs` as for it. Errs as
/// [`UntrackedAdded::output`] does.
pub fn changed_files(tree: &UntrackedAdded, base: &str, pathspecs: &[&str]) -> Result<Vec<ChangedFile>, Unjudged> {
    let mut args = vec!["diff", "--name-status", "-z", "-M", "--no-ext-diff", SUBMODULES_KEPT, base, "--"];
    args.extend_from_slice(pathspecs);
    let listed = tree.output(&args)?;
    let fields: Vec<&[u8]> = listed.split(|&b| b == 0).collect();
    let name = |k: usize| OsString::from_vec(fields[k].to_vec());
    let mut out = Vec::new();
    let mut i = 0;
    // -z gives each entry as its status, then one path, or two for a rename; the list ends with an empty field.
    while i + 1 < fields.len() {
        let status = fields[i];
        if status.starts_with(b"R") && i + 2 < fields.len() {
            out.push(ChangedFile { before: Some(name(i + 1)), after: Some(name(i + 2)) });
            i += 3;
            continue;
        }
        let path = name(i + 1);
        out.push(match status {
            b"A" => ChangedFile { before: None, after: Some(path) },
            b"D" => ChangedFile { before: Some(path), after: None },
            _ => ChangedFile { before: Some(path.clone()), after: Some(path) },
        });
        i += 2;
    }
    Ok(out)
}

/// The lines each file gains in a `git diff -U0`, by its path in the new tree.
///
/// A file the diff touches without adding a line, such as a pure rename, one that only loses lines or an empty new
/// file, maps to an empty set; a deleted file is left out. Only `diff --git` and `@@` lines are read inside a hunk,
/// since an added line can itself start with `+++ `.
pub fn changed_lines(diff: &[u8]) -> ChangedLines {
    hunk_positions(diff, |hunk| hunk.new.collect())
}

/// For each file of a `git diff -U0`, by its path in the new tree, the new tree's lines after which a hunk that only
/// removes lines removed them, 0 for the top of the file. The files are [`changed_lines`]'; one without such a hunk
/// maps to an empty set.
pub fn removal_points(diff: &[u8]) -> ChangedLines {
    hunk_positions(diff, |hunk| if hunk.new.is_empty() { vec![hunk.new.start] } else { vec![] })
}

/// For each file of a `git diff -U0`, by its path in the new tree, the lines of its old side that the diff removes,
/// as the old side numbers them. The files are [`changed_lines`]', so a deleted file is left out; one that removes
/// no line maps to an empty set.
pub fn removed_lines(diff: &[u8]) -> ChangedLines {
    hunk_positions(diff, |hunk| hunk.old.collect())
}

/// How many lines a `git diff -U0` adds and removes over all its files, deleted ones included, as `git diff --numstat`
/// counts them; a file it shows no hunk of, as a binary one, adds and removes none.
pub fn line_counts(diff: &[u8]) -> (usize, usize) {
    // Inside a hunk each line opens with `+`, `-`, ` ` or `\`, so only a hunk's own header opens with `@@`.
    let hunks = diff.split(|&b| b == b'\n').filter(|line| line.starts_with(b"@@")).filter_map(Hunk::parse);
    hunks.fold((0, 0), |(added, removed), hunk| (added + hunk.new.len(), removed + hunk.old.len()))
}

/// The lines a hunk spans on each side, as its `@@` line gives them; empty on the side it adds or removes nothing.
/// git gives an empty side's start as the line before it, so a hunk that only removes lines starts its new side at
/// the line it removed them after.
struct Hunk {
    old: std::ops::Range<u32>,
    new: std::ops::Range<u32>,
}

impl Hunk {
    /// The hunk of an `@@` line, None for one git would not write.
    fn parse(line: &[u8]) -> Option<Hunk> {
        static HUNK: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r"^@@ -(\d+)(?:,(\d+))? \+(\d+)(?:,(\d+))? @@").expect("a valid regex"));
        let m = HUNK.captures(line)?;
        let number = |k: usize| std::str::from_utf8(m.get(k)?.as_bytes()).ok()?.parse::<u32>().ok();
        // A side without a count spans one line.
        let span = |start: usize, count: usize| -> Option<std::ops::Range<u32>> {
            let start = number(start)?;
            let count = if m.get(count).is_some() { number(count)? } else { 1 };
            Some(start..start.checked_add(count)?)
        };
        Some(Hunk { old: span(1, 2)?, new: span(3, 4)? })
    }
}

/// The lines that `positions` gives for each hunk of each file of a `git diff -U0`, by the file's path in the new
/// tree, the files as [`changed_lines`] says.
fn hunk_positions(diff: &[u8], positions: impl Fn(Hunk) -> Vec<u32>) -> ChangedLines {
    let mut out = ChangedLines::new();
    let mut path: Option<OsString> = None;
    let mut in_hunk = false;
    for line in diff.split(|&b| b == b'\n') {
        if let Some(names) = line.strip_prefix(b"diff --git ") {
            path = note_path(&mut out, diff_git_path(names));
            in_hunk = false;
        } else if line.starts_with(b"@@") {
            in_hunk = true;
            if let (Some(path), Some(hunk)) = (&path, Hunk::parse(line)) {
                out.entry(path.clone()).or_default().extend(positions(hunk));
            }
        } else if !in_hunk {
            path = header_path(&mut out, path, line);
        }
    }
    out
}

/// `path`, entered in `out` with no lines yet unless it is there or None.
fn note_path(out: &mut ChangedLines, path: Option<OsString>) -> Option<OsString> {
    if let Some(path) = &path {
        out.entry(path.clone()).or_default();
    }
    path
}

/// The file the diff is about after a header `line` outside a hunk, `path` the one it was about before, kept in
/// `out` as [`changed_lines`] says.
fn header_path(out: &mut ChangedLines, path: Option<OsString>, line: &[u8]) -> Option<OsString> {
    if line.starts_with(b"deleted file mode") {
        if let Some(path) = &path {
            out.remove(path);
            return None;
        }
    }
    if let Some(name) = line.strip_prefix(b"rename to ") {
        return note_path(out, Some(unquote(name)));
    }
    if let Some(name) = line.strip_prefix(b"+++ ") {
        // git ends the name with a tab when it holds a space.
        let name = unquote(name.strip_suffix(b"\t").unwrap_or(name));
        let name = name.as_bytes();
        return note_path(
            out,
            (name != b"/dev/null").then(|| OsStr::from_bytes(name.strip_prefix(b"b/").unwrap_or(name)).to_owned()),
        );
    }
    path
}

/// The path of a `diff --git` line's `a/<path> b/<path>`; None when the two differ, as for a rename, which later
/// lines name.
fn diff_git_path(names: &[u8]) -> Option<OsString> {
    static QUOTED_PAIR: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"(?s-u)^("(?:[^"\\]|\\.)*") ("(?:[^"\\]|\\.)*")$"#).expect("a valid regex"));
    let (a, b) = match QUOTED_PAIR.captures(names) {
        Some(m) => (unquote(&m[1]).into_vec(), unquote(&m[2]).into_vec()),
        None => {
            let half = names.len().saturating_sub(1) / 2;
            (names[..half].to_vec(), names.get(half + 1..).unwrap_or_default().to_vec())
        }
    };
    match (a.strip_prefix(b"a/"), b.strip_prefix(b"b/")) {
        (Some(a), Some(b)) if a == b => Some(OsString::from_vec(b.to_vec())),
        _ => None,
    }
}

/// A path as git quotes it when it holds a quote, a backslash or a control character, or, with core.quotePath on,
/// a byte above 0x7f; any other name as it is.
pub fn unquote(name: &[u8]) -> OsString {
    let Some(inner) = name.strip_prefix(b"\"").and_then(|n| n.strip_suffix(b"\"")) else {
        return OsString::from_vec(name.to_vec());
    };
    let mut out = Vec::with_capacity(inner.len());
    let mut rest = inner;
    while let Some((&first, after)) = rest.split_first() {
        rest = after;
        if first != b'\\' {
            out.push(first);
            continue;
        }
        let is_octal = |d: &&[u8]| (b'0'..=b'3').contains(&d[0]) && d[1..].iter().all(|c| (b'0'..=b'7').contains(c));
        let octal = rest.get(..3).filter(is_octal);
        if let Some(digits) = octal {
            out.push(digits.iter().fold(0u8, |n, d| n * 8 + (d - b'0')));
            rest = &rest[3..];
            continue;
        }
        let Some((&escaped, after)) = rest.split_first() else {
            // A lone backslash at the end stays as it is.
            out.push(b'\\');
            break;
        };
        rest = after;
        out.push(match escaped {
            b'a' => 0x07,
            b'b' => 0x08,
            b'f' => 0x0c,
            b'n' => b'\n',
            b'r' => b'\r',
            b't' => b'\t',
            b'v' => 0x0b,
            other => other,
        });
    }
    OsString::from_vec(out)
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::git;
    use crate::scratch::ScratchDir;

    fn lines(entries: &[(&str, &[u32])]) -> ChangedLines {
        entries.iter().map(|(p, ns)| (OsString::from(p), ns.iter().copied().collect())).collect()
    }

    const DIFF: &[u8] = b"diff --git a/f b/f\n--- a/f\n+++ b/f\n@@ -2,3 +1,0 @@\n-x\n-y\n-z\n\
        @@ -9 +7,2 @@\n-q\n+r\n+s\n\
        diff --git a/gone b/gone\ndeleted file mode 100644\n--- a/gone\n+++ /dev/null\n@@ -1 +0,0 @@\n-x\n\
        diff --git a/old b/new\nsimilarity index 100%\nrename from old\nrename to new\n";

    #[test]
    fn the_line_counts_take_every_hunk_a_deleted_file_s_included() {
        assert_eq!(line_counts(DIFF), (2, 5));
        let binary = b"diff --git a/b.png b/b.png\nnew file mode 100644\nBinary files /dev/null and b/b.png differ\n";
        assert_eq!(line_counts(binary), (0, 0));
        // An added line that reads as a hunk header inside a hunk opens with its `+`.
        assert_eq!(line_counts(b"diff --git a/f b/f\n--- a/f\n+++ b/f\n@@ -0,0 +1 @@\n+@@ -1,9 +1,9 @@\n"), (1, 0));
    }

    #[test]
    fn each_reading_of_the_hunks() {
        assert_eq!(changed_lines(DIFF), lines(&[("f", &[7, 8]), ("new", &[])]));
        assert_eq!(removal_points(DIFF), lines(&[("f", &[1]), ("new", &[])]));
        assert_eq!(removed_lines(DIFF), lines(&[("f", &[2, 3, 4, 9]), ("new", &[])]));
    }

    #[test]
    fn a_quoted_pair_names_its_path() {
        assert_eq!(diff_git_path(br#""a/x\"y" "b/x\"y""#), Some(OsString::from("x\"y")));
        assert_eq!(diff_git_path(b"a/a b b/a b"), Some(OsString::from("a b")));
        assert_eq!(diff_git_path(b"a/x b/y"), None);
    }

    #[test]
    fn unquote_takes_octal_bytes_and_c_escapes() {
        assert_eq!(unquote(br#""\303\251\t\\""#).as_bytes(), "\u{e9}\t\\".as_bytes());
        assert_eq!(unquote(b"plain").as_bytes(), b"plain");
        assert_eq!(unquote(br#""\377""#).as_bytes(), b"\xff");
    }

    #[test]
    fn the_user_s_git_config_changes_no_line_of_the_diff() {
        let dir = ScratchDir::new();
        let git = |args: &[&str]| git::output(&dir, args).unwrap();
        let commit_all = |message: &str| {
            git(&["add", "-A"]);
            let committer = ["-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false"];
            git(&[&committer[..], &["commit", "--quiet", "-m", message]].concat());
            String::from_utf8(git::first_line(git(&["rev-parse", "HEAD"]))).unwrap()
        };
        git(&["init", "--quiet"]);
        std::fs::write(dir.join("near"), "").unwrap();
        let pinned = commit_all("pinned");
        std::fs::write(dir.join(".gitattributes"), "*.shown diff=shown\n").unwrap();
        std::fs::write(dir.join("near"), "1\n2\n3\n4\n5\n").unwrap();
        std::fs::write(dir.join("a.shown"), "1\n2\n").unwrap();
        // A submodule as the index records one; its repository need not be there to be diffed.
        git(&["update-index", "--add", "--cacheinfo", &format!("160000,{pinned},sub")]);
        std::fs::create_dir(dir.join("sub")).unwrap();
        let base = commit_all("base");
        std::fs::write(dir.join("near"), "one\n2\n3\n4\nfive\n").unwrap();
        std::fs::write(dir.join("a.shown"), "1\ntwo\n").unwrap();
        git(&["update-index", "--cacheinfo", &format!("160000,{base},sub")]);
        let tree = UntrackedAdded::new(&dir).unwrap();
        let read = || changed_lines(&change_diff(&tree, &base, &[], |_| false).unwrap());

        let wanted = lines(&[("a.shown", &[2]), ("near", &[1, 5]), ("sub", &[1])]);
        assert_eq!(read(), wanted);
        let paths = || -> Vec<_> {
            changed_files(&tree, &base, &[]).unwrap().into_iter().filter_map(|file| file.after).collect()
        };
        for (key, value) in [
            ("diff.interHunkContext", "9"),
            ("diff.shown.textconv", "sed p"),
            ("diff.submodule", "log"),
            ("diff.ignoreSubmodules", "all"),
        ] {
            git(&["config", key, value]);
            assert_eq!(read(), wanted, "under {key}={value}");
            assert_eq!(paths(), ["a.shown", "near", "sub"], "under {key}={value}");
            git(&["config", "--unset", key]);
        }
    }

    #[test]
    fn a_file_diffed_as_binary_shows_its_lines_only_where_it_is_source() {
        let dir = ScratchDir::new();
        let git = |args: &[&str]| git::output(&dir, args).unwrap();
        let write = |name: &OsStr, contents: &[u8]| std::fs::write(dir.join(name), contents).unwrap();
        let odd = OsStr::from_bytes(b"[a]*\xff.src");
        let lines_of = |n: std::ops::Range<u32>| n.map(|k| format!("line {k}\n")).collect::<String>();
        git(&["init", "--quiet"]);
        write(".gitattributes".as_ref(), b"*.src -diff\n*.txt binary\n");
        write(odd, b"1\n2\n");
        write("gone.src".as_ref(), b"1\n2\n3\n");
        write("dropped.src".as_ref(), b"x\ny\n");
        write("old.src".as_ref(), lines_of(0..9).as_bytes());
        write("note.txt".as_ref(), b"1\n");
        write("nul.src".as_ref(), b"1\n\0\n");
        git(&["add", "-A"]);
        let committer = ["-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false"];
        git(&[&committer[..], &["commit", "--quiet", "-m", "base"]].concat());
        write(odd, b"1\ntwo\n");
        std::fs::remove_file(dir.join("gone.src")).unwrap();
        std::fs::remove_file(dir.join("old.src")).unwrap();
        write("new.src".as_ref(), (lines_of(0..9) + "more\n").as_bytes());
        write("note.txt".as_ref(), b"1\n2\n");
        write("nul.src".as_ref(), b"1\n\0\n@@ -1 +1,9 @@\n");
        // What gone.src held, so its rename.
        write("moved.src".as_ref(), b"1\n2\n3\n");
        std::fs::remove_file(dir.join("dropped.src")).unwrap();
        write("a.src".as_ref(), b"a\n");

        let tree = UntrackedAdded::new(&dir).unwrap();
        let read = |is_source: fn(&OsStr) -> bool| change_diff(&tree, "HEAD", &[], is_source).unwrap();
        let diff = read(|path| path.as_bytes().ends_with(b".src"));
        let mut wanted =
            lines(&[("a.src", &[1]), ("moved.src", &[]), ("new.src", &[10]), ("note.txt", &[]), ("nul.src", &[3])]);
        wanted.insert(odd.to_owned(), BTreeSet::from([2]));
        assert_eq!(changed_lines(&diff), wanted);
        assert_eq!(removed_lines(&diff)[odd], BTreeSet::from([2]));
        assert_eq!(line_counts(&diff), (4, 3));
        assert_eq!(line_counts(&read(|_| false)), (0, 0));
    }

    /// A repository whose base holds `base` and whose working tree holds `now` in its place, (path, contents), every
    /// `.src` file diffed as binary; and the diff of the two, `.src` files taken for source.
    fn binary_source_diff(base: &[(&str, &str)], now: &[(&str, &str)]) -> Vec<u8> {
        let dir = ScratchDir::new();
        let git = |args: &[&str]| git::output(&dir, args).unwrap();
        let put = |files: &[(&str, &str)]| {
            for (path, contents) in files {
                std::fs::create_dir_all(dir.join(path).parent().unwrap()).unwrap();
                std::fs::write(dir.join(path), contents).unwrap();
            }
        };
        git(&["init", "--quiet"]);
        put(&[(".gitattributes", "*.src -diff\n")]);
        put(base);
        git(&["add", "-A"]);
        let committer = ["-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false"];
        git(&[&committer[..], &["commit", "--quiet", "-m", "base"]].concat());
        for (path, _) in base {
            std::fs::remove_file(dir.join(path)).unwrap();
            // Its directory too, once empty, so that a file can take its name.
            if let Some(parent) = Path::new(path).parent().filter(|p| !p.as_os_str().is_empty()) {
                if std::fs::read_dir(dir.join(parent)).unwrap().next().is_none() {
                    std::fs::remove_dir(dir.join(parent)).unwrap();
                }
            }
        }
        put(now);
        let tree = UntrackedAdded::new(&dir).unwrap();
        change_diff(&tree, "HEAD", &[], |path| path.as_bytes().ends_with(b".src")).unwrap()
    }

    #[test]
    fn a_name_ending_in_a_tab_hides_no_binary_file_after_it() {
        let now = [("a\t", "1\n"), ("b.src", "1\n"), ("c.src", "1\n"), ("d\t.src", "1\n"), ("e.src", "1\n")];
        let diff = binary_source_diff(&[], &now);
        assert_eq!(changed_lines(&diff), lines(&now.map(|(path, _)| (path, &[1][..]))));
    }

    #[test]
    fn a_binary_source_file_and_a_directory_of_its_name_share_no_line() {
        let ten: String = (0..10).map(|n| format!("line {n}\n")).collect();
        let more = format!("{ten}more\n");

        // A file that becomes a directory: deleted, then moved into it, beside a file moved there unedited.
        for script in ["x\n", &ten] {
            let base = [("cli.src", script), ("sub/kept.txt", "k 1\nk 2\nk 3\n")];
            let now =
                [("cli.src/main.src", more.as_str()), ("cli.src/kept.txt", "k 1\nk 2\nk 3\n"), ("cli.src/new", "n\n")];
            let diff = binary_source_diff(&base, &now);
            let (main, removed): (BTreeSet<u32>, usize) =
                if script == ten { ([11].into(), 0) } else { ((1..12).collect(), 1) };
            let mut wanted = lines(&[("cli.src/kept.txt", &[]), ("cli.src/new", &[1])]);
            wanted.insert("cli.src/main.src".into(), main.clone());
            assert_eq!(changed_lines(&diff), wanted);
            assert_eq!(line_counts(&diff), (main.len() + 1, removed));
        }

        // A directory that becomes a file, which another file is renamed to.
        let base = [("cli.src/gone.txt", "g\n"), ("old \"1\".src", ten.as_str())];
        let diff = binary_source_diff(&base, &[("cli.src", &more)]);
        assert_eq!(changed_lines(&diff), lines(&[("cli.src", &[11])]));
        assert_eq!(line_counts(&diff), (1, 1));
    }

    #[test]
    fn a_renamed_binary_source_file_s_old_name_is_never_read_as_a_revision() {
        let ten: String = (0..10).map(|n| format!("line {n}\n")).collect();
        let more = format!("{ten}more\n");
        // A range of the directory `d` with itself, a commit without a parent `y`, and an option.
        for old in ["d..HEAD:d", "x^-y.src", "--stat"] {
            let base = [("d/kept", "k\n"), (old, ten.as_str())];
            let diff = binary_source_diff(&base, &[("d/kept", "k\n"), ("new.src", &more)]);
            assert_eq!(changed_lines(&diff), lines(&[("new.src", &[11])]), "{old}");
            assert_eq!(line_counts(&diff), (1, 0), "{old}");
        }
    }
}
