//! The doc-references check: the references of the tree's Markdown files to its own files that the change broke.

use std::collections::{HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};

use pulldown_cmark::{Event, Options, Parser, Tag};

use crate::change::Change;
use crate::report::Finding;
use crate::sources::regular_file;
use crate::text::shown_path;
use crate::{git, Unjudged};

/// Each reference in a Markdown file of the working tree to a file or directory of the tree that resolved at `change`'s
/// base and resolves to nothing in the working tree: an error finding of rule `doc-references` at the reference's line,
/// naming where the change moved what it named when git saw the move as a rename.
///
/// A Markdown file is a regular file of `change.judged` whose name ends in `.md`, but for those
/// `doc-references.exempt` matches. Its references are the destinations of its links and images that are no URL,
/// without their `#anchor` or `?query`, from its own directory, or from the tree's top when they open with `/`; and its
/// inline code spans that hold one path and nothing else, from the tree's top or from its own directory. A code span
/// with a `:`, as `src/lib.rs:12`, is left out, as are fenced and indented code blocks. A reference resolves at the
/// base from where the base held the Markdown file, which a change that renames the file moves; one the change added
/// counts as well, when what it names was there at the base. A path resolves to a file git tracks, or to a directory
/// that holds one; the working tree's are those of `change.judged` but the ones `change.files` says it deleted or
/// renamed and put no file back at.
///
/// Errs when git cannot list the base's tree, or a Markdown file of the working tree cannot be read.
pub fn doc_references(change: &Change) -> Result<Vec<Finding>, Unjudged> {
    let exempt = &change.settings.doc_references_exempt;
    let markdown: Vec<&OsString> = change
        .judged
        .iter()
        .filter(|p| p.as_bytes().ends_with(b".md") && !exempt.matches(p) && regular_file(&change.root.join(p)))
        .collect();
    if markdown.is_empty() {
        return Ok(vec![]);
    }
    let listed = git::output(&change.root, &["ls-tree", "-r", "-z", "--name-only", "--full-tree", &change.base])?;
    let at_base = Tree::of(listed.split(|&b| b == 0).filter(|p| !p.is_empty()));
    // A tracked file deleted or renamed but not staged is still among `judged`, and is gone all the same: a path the
    // change deleted or renamed away from, unless it put a file there. `files` was diffed before the test commands
    // ran, so a file a test removes is not taken for one the change deleted.
    let put: HashSet<&OsStr> = change.files.iter().filter_map(|f| f.after.as_deref()).collect();
    let left: HashSet<&OsStr> = change
        .files
        .iter()
        .filter(|f| f.before != f.after)
        .filter_map(|f| f.before.as_deref())
        .filter(|before| !put.contains(before))
        .collect();
    let now = Tree::of(change.judged.iter().filter(|p| !left.contains(p.as_os_str())).map(|p| p.as_bytes()));
    let base_path: HashMap<&OsStr, &OsStr> = change
        .files
        .iter()
        .filter_map(|f| Some((f.after.as_deref()?, f.before.as_deref()?)))
        .collect();
    let mut out = vec![];
    for path in markdown {
        let bytes = std::fs::read(change.root.join(path))
            .map_err(|e| Unjudged(format!("cannot read {}: {e}", shown_path(path))))?;
        let text = String::from_utf8_lossy(&bytes);
        let path_at_base = base_path.get(path.as_os_str()).copied().unwrap_or(path);
        let (dir_now, dir_at_base) = (parent(path), parent(path_at_base));
        for reference in references(&text) {
            let resolves_now = reference.candidates(&dir_now).iter().any(|p| now.holds(p));
            if resolves_now {
                continue;
            }
            let Some(gone) = reference.candidates(&dir_at_base).into_iter().find(|p| at_base.holds(p)) else {
                continue;
            };
            let fate = fate(change, &now, &gone, path_at_base);
            let (named, gone) = (&reference.text, gone.display());
            let message = format!("`{named}` named `{gone}`, {fate}: the reference leads nowhere.");
            let rule = "doc-references".to_string();
            let (path, line) = (Some(path.clone()), Some(reference.line));
            out.push(Finding { path, line, severity: "error".into(), rule, message });
        }
    }
    Ok(out)
}

/// The paths of a tree's files and of the directories that hold them, each from the tree's top.
struct Tree(HashSet<PathBuf>);

impl Tree {
    /// The tree of the files at `paths`, each from the tree's top.
    fn of<'p>(paths: impl Iterator<Item = &'p [u8]>) -> Tree {
        let mut held = HashSet::new();
        for path in paths {
            let mut path = Path::new(OsStr::from_bytes(path));
            held.insert(path.to_path_buf());
            while let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
                if !held.insert(dir.to_path_buf()) {
                    break;
                }
                path = dir;
            }
        }
        Tree(held)
    }

    /// Whether the tree holds a file or a directory at `path`, from its top.
    fn holds(&self, path: &Path) -> bool {
        self.0.contains(path)
    }
}

/// The directory of the file at `path`, empty for one at the tree's top.
fn parent(path: &OsStr) -> PathBuf {
    Path::new(path).parent().map(Path::to_path_buf).unwrap_or_default()
}

/// Why a reference that resolved to `gone`, a path of a file or directory at `change`'s base, from the Markdown file
/// the base held at `markdown_at_base`, leads nowhere in the working tree, whose paths `now` holds: a clause that opens
/// with "which", saying the change moved the Markdown file away from `gone`, or deleted `gone`, or moved it, and where,
/// when git paired a file there, or a file under the directory there, with one elsewhere as a rename.
fn fate(change: &Change, now: &Tree, gone: &Path, markdown_at_base: &OsStr) -> String {
    // Only the Markdown file's own move can break a reference to a path that is still there.
    if now.holds(gone) {
        let from = shown_path(markdown_at_base);
        return format!("which is still there, but the change moved this file from `{from}`");
    }
    for file in &change.files {
        let (Some(before), Some(after)) = (&file.before, &file.after) else { continue };
        let (before, after) = (Path::new(before), Path::new(after));
        if before == gone {
            return format!("which the change moved to `{}`", after.display());
        }
        // A directory moved whole: the file's path below it is the same at both ends.
        let Ok(below) = before.strip_prefix(gone) else { continue };
        if !after.ends_with(below) {
            continue;
        }
        match after.ancestors().nth(below.components().count()) {
            Some(dir) if dir.as_os_str().is_empty() => return "which the change moved to the tree's top".into(),
            Some(dir) => return format!("which the change moved to `{}`", dir.display()),
            None => {}
        }
    }
    "which the change deleted".into()
}

/// A reference of a Markdown file to a path of the tree.
struct Reference {
    /// The reference as the file gives it, its escapes resolved: a link's destination, or a code span's contents.
    text: String,
    /// Its line in the file, counted from 1.
    line: u32,
    /// The path it names, with no anchor or query.
    target: String,
    /// True for a code span, which can name a path from the tree's top or from the file's directory; false for a
    /// link, which names one from the file's directory, or from the top when `target` opens with `/`.
    either_root: bool,
}

impl Reference {
    /// The paths from the tree's top the reference can name, read in a Markdown file in the directory `dir`, from the
    /// top. A path that leaves the tree is none.
    fn candidates(&self, dir: &Path) -> Vec<PathBuf> {
        let joined = match self.target.strip_prefix('/') {
            Some(from_top) => vec![PathBuf::from(from_top)],
            None if self.either_root => vec![PathBuf::from(&self.target), dir.join(&self.target)],
            None => vec![dir.join(&self.target)],
        };
        joined.iter().filter_map(|p| normalized(p)).collect()
    }
}

/// `path` with its `.` and `..` parts resolved and no trailing slash; None when it climbs above the tree's top or is
/// empty.
fn normalized(path: &Path) -> Option<PathBuf> {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::Normal(name) => out.push(name),
            Component::ParentDir => {
                if !out.pop() {
                    return None;
                }
            }
            Component::CurDir => {}
            Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    Some(out).filter(|p| !p.as_os_str().is_empty())
}

/// The references to paths of the tree in the Markdown `text`, as [`doc_references`] defines them, in their order.
fn references(text: &str) -> Vec<Reference> {
    let line_starts: Vec<usize> = text.match_indices('\n').map(|(i, _)| i + 1).collect();
    let line_of = |offset: usize| u32::try_from(line_starts.partition_point(|&s| s <= offset) + 1).unwrap_or(u32::MAX);
    let mut out = vec![];
    for (event, span) in Parser::new_ext(text, Options::empty()).into_offset_iter() {
        let (written, either_root) = match &event {
            Event::Start(Tag::Link { dest_url, .. } | Tag::Image { dest_url, .. }) => (dest_url.as_ref(), false),
            Event::Code(code) => (code.as_ref(), true),
            _ => continue,
        };
        let target = match either_root {
            false => link_path(written),
            true => code_path(written),
        };
        let Some(target) = target else { continue };
        // An inline link wrapped over lines is reported at its destination's, after its `](`; a reference link, which
        // has none, at the line its text opens on.
        let at = text[span.clone()].rfind("](").map_or(span.start, |i| span.start + i);
        out.push(Reference { text: written.to_string(), line: line_of(at), target, either_root });
    }
    out
}

/// The path a link's destination `dest` names, without its anchor or query and with `%XX` escapes decoded; None for
/// a URL, as `https://…` or `mailto:…`, or an anchor of the file itself.
fn link_path(dest: &str) -> Option<String> {
    let scheme = dest.split_once(':').is_some_and(|(s, _)| {
        s.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
            && s.chars().all(|c| c.is_ascii_alphanumeric() || "+.-".contains(c))
    });
    if scheme {
        return None;
    }
    let path = dest.split(['#', '?']).next().unwrap_or("");
    Some(percent_decoded(path)).filter(|p| !p.is_empty())
}

/// The path a code span `code` holds when it holds one and nothing else: no space, no `:`, not an absolute path of the
/// system; a trailing slash dropped. A word, as `main`, is a path too, which only a file or directory of that name at
/// the base makes a reference.
fn code_path(code: &str) -> Option<String> {
    let path = code.trim().trim_end_matches('/');
    let one_path = !path.is_empty() && !path.contains(char::is_whitespace) && !path.contains(':');
    (one_path && !path.starts_with('/')).then(|| path.to_string())
}

/// `text` with each `%XX` escape replaced by its byte; one that is not two hex digits, or bytes that make no UTF-8,
/// left as they are.
fn percent_decoded(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = bytes.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(std::str::from_utf8(h).ok()?, 16).ok());
        match (bytes[i], hex) {
            (b'%', Some(byte)) => {
                out.push(byte);
                i += 3;
            }
            (b, _) => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8(out).unwrap_or_else(|_| text.to_string())
}
