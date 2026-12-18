//! Holding the line: which findings of the linters that print a finding a line, found off the lines a change added,
//! the change caused, told by running those linters over a copy of the base and comparing their findings by
//! fingerprint (docs/quality-gate.md, "The gate").

use std::collections::{HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::time::Instant;

use crate::change::{still_held, under_mutmut_state, Change};
use crate::copies::{failed, finding, in_base_alone_copy, remove_entry, OnCopy};
use crate::diff::ChangedLines;
use crate::linters::{Linter, LINTERS};
use crate::report::{finding_fingerprint, with_base_had, Finding};
use crate::text::{self, series};
use crate::timings::Step;
use crate::tool::JudgedFiles;
use crate::{git, Unjudged};

/// The name of the check the base runs are, as its findings to weigh and its timings step name it.
pub const CHECK: &str = "linters-at-base";

/// What [`new_since_base`] made of the linters' findings off the lines the change added.
pub struct SinceBase {
    /// Those that fail the gate: each of a linter that prints a finding a line, whose base run was made, and of a
    /// fingerprint the change has more findings of than the base had, on added lines or not. Where the base had k > 0
    /// of them, the message ends by saying so.
    pub new: Vec<Finding>,
    /// How many of the rest there are, which are only counted.
    pub counted: usize,
    /// Findings to weigh of [`CHECK`], each naming the linters whose findings it could not compare and why: a copy of
    /// the base that could not be made, a linter that failed there; and a copy that could not be removed.
    pub warnings: Vec<Finding>,
    /// The time the base runs took, with how many findings of `new` and `warnings` there are; None when none started.
    pub step: Option<Step>,
}

/// Which of `off_line`, the findings of the linters at the head of `change` off the lines it added (and the lineless
/// ones on files it did not touch), the change caused; `on_line` are the rest of the head's findings.
///
/// Each linter that prints a finding a line ([`Linter::prints_lines`]) and has a finding in `off_line` runs once over
/// a copy of the base, beside the files git ignores in the working tree that it may import, as [`Linter::run`] runs it
/// at the head: with `rules`, the pyproject.toml whose rules decide at the head, an absolute path or None, and
/// `change`'s settings' globs, over the files the base tracks that they take by the path the change gives each,
/// renamed or not. A base finding's path is that path too. A linter with no off-line finding starts no run, so a
/// change that leaves none pays nothing. A base run that cannot be made, or whose copy may lack a module the working
/// tree has (base_runs), is a warning, and the linter's off-line findings are then counted, never failed.
///
/// Where the base had k > 0 findings of a fingerprint the head has more of, the message of each head finding of it,
/// in `on_line` too, ends by saying so.
pub fn new_since_base(
    change: &Change,
    rules: Option<&Path>,
    on_line: &mut [Finding],
    off_line: Vec<Finding>,
) -> SinceBase {
    let linters: Vec<&Linter> =
        LINTERS.iter().filter(|l| l.prints_lines() && off_line.iter().any(|f| f.check() == l.name)).collect();
    if linters.is_empty() {
        return SinceBase { new: vec![], counted: off_line.len(), warnings: vec![], step: None };
    }
    let ran = Instant::now();
    let mut at_head: HashMap<String, usize> = HashMap::new();
    for f in on_line.iter().chain(&off_line) {
        *at_head.entry(finding_fingerprint(f)).or_default() += 1;
    }
    let (base, warnings) = base_runs(change, rules, &linters);
    // The fingerprints the change has more findings of than the base had, by how many the base had.
    let had = |f: &Finding| -> Option<usize> {
        if !base.made.contains(f.check()) || f.path.as_ref().is_some_and(|p| base.unread.contains(p)) {
            return None;
        }
        let fingerprint = finding_fingerprint(f);
        let had = base.counts.get(&fingerprint).copied().unwrap_or(0);
        (at_head[&fingerprint] > had).then_some(had)
    };
    let said = |f: Finding, had: usize| match had {
        0 => f,
        had => Finding { message: with_base_had(&f.message, had), ..f },
    };
    for f in on_line.iter_mut() {
        if let Some(had) = had(f) {
            *f = said(f.clone(), had);
        }
    }
    let mut new = vec![];
    let mut counted = 0;
    for f in off_line {
        match had(&f) {
            Some(had) => new.push(said(f, had)),
            None => counted += 1,
        }
    }
    let step = Step::check(CHECK, ran.elapsed(), new.len() + warnings.len(), None);
    SinceBase { new, counted, warnings, step: Some(step) }
}

/// What the base runs found.
#[derive(Default)]
struct BaseRuns {
    /// The names of the linters whose run over the base was made.
    made: HashSet<&'static str>,
    /// How many findings of each fingerprint those runs had, a path the change renames counted as the new one.
    counts: HashMap<String, usize>,
    /// The paths, as the change gives them, of files the base tracks and a linter that resolves no imports reads, but
    /// which the copy lacks, as one `.gitattributes` marks `export-ignore`: their findings were not compared.
    unread: HashSet<OsString>,
}

/// The runs of `linters` over one copy of `change`'s base, as [`new_since_base`] says, beside the files git ignores in
/// the working tree that a linter may import ([`link_ignored`]), and the warnings for those that could not be made.
///
/// Where the copy may lack a module the working tree has, the comparison of each linter that resolves imports
/// ([`Linter::resolves_imports`]) is off with a warning, as for a base run that failed (spec Decision 3, "when in
/// doubt, don't fail"): when an ignored file or directory that may be imported has no place in the copy, when a
/// submodule the working tree has files in is empty or missing there, or when a file the base tracks and the linter
/// reads is missing from the copy, as one `.gitattributes` marks `export-ignore`. For another linter such a file's
/// findings alone are not compared ([`BaseRuns::unread`]).
fn base_runs(change: &Change, rules: Option<&Path>, linters: &[&Linter]) -> (BaseRuns, Vec<Finding>) {
    let names: Vec<String> = linters.iter().map(|l| format!("`{}`", l.name)).collect();
    let unjudged = format!(
        "the findings of {} off the lines the change added were only counted, not compared with the base",
        series(&names, None)
    );
    let (judged, submodules) = match base_files(change) {
        Ok(listed) => listed,
        Err(e) => {
            return (BaseRuns::default(), vec![warning(format!("could not list the base's files: {e}; {unjudged}."))])
        }
    };
    let renamed: HashMap<&OsString, &OsString> = change
        .files
        .iter()
        .filter_map(|f| Some((f.before.as_ref()?, f.after.as_ref()?)))
        .filter(|(before, after)| before != after)
        .collect();
    let at_head_path = |p: &OsString| renamed.get(p).map_or_else(|| p.clone(), |&to| to.clone());
    // Each linter's findings over the base, or why they cannot be compared.
    let mut ran: Vec<(&Linter, Result<Vec<Finding>, String>)> = vec![];
    let mut unread_elsewhere: Vec<OsString> = vec![];
    let run: OnCopy = Box::new(|copy| {
        // Each early return is in `in_copy`'s shape: a rule of its own, which the caller names after the check below.
        let not_run = |why: String| vec![finding(None, None, "not-run", format!("{why}; {unjudged}."))];
        // The rules first, so that the directory they lie in is a real one before an ignored one could be linked there.
        let rules = match rules_in_copy(change, rules, &copy.tree) {
            Ok(rules) => rules,
            Err(e) => return not_run(format!("could not copy the rules into the base's copy: {e}")),
        };
        let mut doubts = match link_ignored(change, &copy.tree) {
            Ok(doubts) => doubts,
            Err(e) => return not_run(format!("could not link the files git ignores into the base's copy: {e}")),
        };
        // A submodule the working tree has not checked out lacks nothing there that the copy does.
        let holds_files = |dir: &Path| std::fs::read_dir(dir).is_ok_and(|mut entries| entries.next().is_some());
        for path in submodules.iter().filter(|p| holds_files(&change.root.join(p))) {
            if !holds_files(&copy.tree.join(path)) {
                doubts.push(format!(
                    "the submodule `{}`, which the working tree has files in, is empty or missing there",
                    text::shown_path(path)
                ));
            }
        }
        let doubt = (!doubts.is_empty())
            .then(|| format!("the base's copy may lack a module the working tree has: {}", series(&doubts, Some(3))));
        for &linter in linters {
            if let Some(doubt) = doubt.as_ref().filter(|_| linter.resolves_imports()) {
                ran.push((linter, Err(doubt.clone())));
                continue;
            }
            let mut files = vec![];
            let mut unread = vec![];
            for p in &judged.listed {
                let now = at_head_path(p);
                if under_mutmut_state(&now) || !linter.reads(&change.settings, &now) {
                    continue;
                }
                match still_held(&copy.tree, p) {
                    true => files.push(p.clone()),
                    false => unread.push(now),
                }
            }
            if !unread.is_empty() && linter.resolves_imports() {
                let named: Vec<String> = unread.iter().map(|p| format!("`{}`", text::shown_path(p))).collect();
                let why = format!("the base's copy lacks {}, which the base tracks", series(&named, Some(3)));
                ran.push((linter, Err(why)));
                continue;
            }
            unread_elsewhere.extend(unread);
            // With no file to read, a linter has nothing to say, and mypy, given none, would print its usage.
            let (found, problems) = match files.is_empty() {
                true => (vec![], vec![]),
                false => linter.run(&copy.tree, rules.as_deref(), &files, &judged, &ChangedLines::new()),
            };
            ran.push((linter, if problems.is_empty() { Ok(found) } else { Err(problems.join(" ")) }));
        }
        vec![]
    });
    let mut warnings: Vec<Finding> = in_base_alone_copy(change, "not-run", &unjudged, vec![run])
        .into_iter()
        .map(|f| Finding { rule: format!("{CHECK} {}", f.rule), ..f })
        .collect();
    let mut base = BaseRuns { unread: unread_elsewhere.into_iter().collect(), ..BaseRuns::default() };
    for (linter, found) in ran {
        let found = match found {
            Ok(found) => found,
            Err(why) => {
                warnings.push(warning(format!(
                    "the run of `{}` over the base could not be made, so its findings off the lines the change added \
                     were only counted, not compared with the base: {why}",
                    linter.name
                )));
                continue;
            }
        };
        base.made.insert(linter.name);
        for f in found {
            let f = Finding { path: f.path.as_ref().map(at_head_path), ..f };
            *base.counts.entry(finding_fingerprint(&f)).or_default() += 1;
        }
    }
    (base, warnings)
}

/// The rules the base runs take: `rules`, the head's, but where they lie in `change`'s working tree, a copy of them at
/// the same path in `tree`, the base's copy, replacing the base's file there, so that what they name relative to their
/// own directory, as mypy's `$MYPY_CONFIG_FILE_DIR`, is the base's. Errs, a clause, when the copy cannot be written,
/// or a link out of `tree`, or a file, lies on the way to that path there ([`within_copy`]).
fn rules_in_copy(change: &Change, rules: Option<&Path>, tree: &Path) -> Result<Option<PathBuf>, String> {
    let Some(rules) = rules else { return Ok(None) };
    let Ok(within) = rules.strip_prefix(&change.root) else { return Ok(Some(rules.to_path_buf())) };
    let Some(dest) = within_copy(tree, within, true)? else {
        return Err(format!(
            "a link out of it or a file lies on the way to {} there",
            text::shown_path(within.as_os_str())
        ));
    };
    remove_entry(&dest).map_err(|e| failed("remove", &dest, &e))?;
    std::fs::copy(rules, &dest).map_err(|e| failed("copy", rules, &e))?;
    Ok(Some(dest))
}

/// Links into `tree`, the base's copy, each file and directory git ignores in `change`'s working tree that a linter
/// may import ([`importable`]), at the same path, a directory whose files git all ignores as one link: what the working
/// tree has that git never tracks, as a module generated into an ignored file, is there for mypy at the base to find,
/// as at the head, where it would otherwise report it missing, or type it as `Any` under `ignore_missing_imports`, and
/// so lack the findings on its uses the head has. Nothing else is linked, so that what a linter writes, as a report
/// mypy's rules ask for under an ignored `build/`, stays in the copy. None of it is among the files a linter reads.
///
/// Gives back, each a clause, why the copy may still lack such a module: one whose directory the copy has not, as
/// where the change renames the package that holds it, or which a link out of `tree` or a file stands in the way of
/// ([`within_copy`]), and a directory of them the copy already holds, which the base tracks files in. A file the copy
/// holds is the base's own. Errs, a clause, when git cannot list them or a link cannot be made.
fn link_ignored(change: &Change, tree: &Path) -> Result<Vec<String>, String> {
    let args = ["ls-files", "-z", "--others", "--ignored", "--exclude-standard", "--directory", "--no-empty-directory"];
    let listed = git::output(&change.root, &args).map_err(|Unjudged(e)| e)?;
    let mut doubts = vec![];
    for path in listed.split(|&b| b == 0).filter(|p| !p.is_empty()) {
        let within = Path::new(OsStr::from_bytes(path.strip_suffix(b"/").unwrap_or(path)));
        let src = change.root.join(within);
        if !importable(&src) {
            continue;
        }
        let shown = text::shown_path(within.as_os_str());
        let Some(dest) = within_copy(tree, within, false)? else {
            doubts.push(format!("`{shown}`, which git ignores in the working tree, has no place there"));
            continue;
        };
        match dest.symlink_metadata() {
            Err(_) => std::os::unix::fs::symlink(&src, &dest).map_err(|e| failed("link", &dest, &e))?,
            Ok(meta) if meta.is_dir() => {
                doubts.push(format!("`{shown}`, which git ignores in the working tree, is a directory the base tracks"))
            }
            Ok(_) => {}
        }
    }
    Ok(doubts)
}

/// Whether `path` may be imported by a linter that resolves Python imports: a `.py` or `.pyi` file, or a directory
/// holding one at any depth, as a package or a namespace or stub root does. A directory too deep or too large to search
/// within [`IMPORTABLE_DEPTH`] and [`IMPORTABLE_ENTRIES`] counts as one, so that when in doubt it is linked.
fn importable(path: &Path) -> bool {
    let python = |p: &Path| p.extension().is_some_and(|e| e == "py" || e == "pyi");
    if !path.is_dir() {
        return python(path);
    }
    let mut seen = 0;
    let mut level = vec![path.to_path_buf()];
    for _ in 0..IMPORTABLE_DEPTH {
        let mut next = vec![];
        for dir in level {
            let Ok(entries) = std::fs::read_dir(&dir) else { continue };
            for entry in entries.flatten() {
                seen += 1;
                let at = entry.path();
                if python(&at) || seen > IMPORTABLE_ENTRIES {
                    return true;
                }
                if at.is_dir() {
                    next.push(at);
                }
            }
        }
        if next.is_empty() {
            return false;
        }
        level = next;
    }
    true
}

/// How many levels of directories, and how many entries in all, [`importable`] searches.
const IMPORTABLE_DEPTH: usize = 8;
const IMPORTABLE_ENTRIES: usize = 10_000;

/// `tree`/`within`, `within` a path from the top of the copy `tree`, once each directory above it there is a real
/// one, or a link to one inside `tree`, making those missing when `make` holds; None when one is missing and `make`
/// does not hold, or when a link out of `tree`, or to no directory, or a file is on the way, so that nothing written or
/// removed at the path lands outside the copy, as copy_base_with_tests keeps it. Errs, a clause, when `tree` cannot be
/// resolved or a directory cannot be made.
fn within_copy(tree: &Path, within: &Path, make: bool) -> Result<Option<PathBuf>, String> {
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
            Err(_) if make => std::fs::create_dir(&at).map_err(|e| failed("make", &at, &e))?,
            Err(_) => return Ok(None),
        }
    }
    Ok(Some(tree.join(within)))
}

/// The files git tracks at `change`'s base, by path from the top, in byte order, but for submodules, which hold no file
/// a linter reads; and those submodules' paths. Errs, a clause, when git cannot list them.
fn base_files(change: &Change) -> Result<(JudgedFiles, Vec<OsString>), String> {
    let listing =
        git::output(&change.root, &["ls-tree", "-r", "-z", "--full-tree", &change.base]).map_err(|Unjudged(e)| e)?;
    let mut listed = vec![];
    let mut submodules = vec![];
    // Each entry is `<mode> <type> <object>\t<path>`; a submodule's mode is 160000.
    for entry in listing.split(|&b| b == 0) {
        let Some(tab) = entry.iter().position(|&b| b == b'\t') else { continue };
        let (meta, path) = (&entry[..tab], OsString::from_vec(entry[tab + 1..].to_vec()));
        match meta.starts_with(b"160000 ") {
            true => submodules.push(path),
            false => listed.push(path),
        }
    }
    listed.sort_by(|a, b| a.as_bytes().cmp(b.as_bytes()));
    Ok((JudgedFiles::new(listed), submodules))
}

/// A finding to weigh of [`CHECK`], on no file, saying `message`.
fn warning(message: String) -> Finding {
    Finding { path: None, line: None, severity: "warning".into(), rule: format!("{CHECK} not-run"), message }
}
