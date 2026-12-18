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
/// a copy of the base, beside the files git ignores in the working tree, as [`Linter::run`] runs it at the head: with
/// `rules`, the pyproject.toml whose rules decide at the head, an absolute path or None, and `change`'s settings'
/// globs, over the files the base tracks that they take by the path the change gives each, renamed or not. A base
/// finding's path is that path too. A linter with no off-line finding starts no run, so a change that leaves none pays
/// nothing. A base run that cannot be made is a warning, and the linter's off-line findings are then counted, never
/// failed; so is a finding on a file the base tracks that its copy lacks, as one `.gitattributes` marks
/// `export-ignore`.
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
    /// The paths, as the change gives them, of the files the base tracks and one of those linters reads, but which
    /// the copy of the base lacks, as `git archive` leaves out a file `.gitattributes` marks `export-ignore`: their
    /// findings were not compared.
    unread: HashSet<OsString>,
}

/// The runs of `linters` over one copy of `change`'s base, as [`new_since_base`] says, beside the files git ignores in
/// the working tree ([`link_ignored`]), and the warnings for those that could not be made.
fn base_runs(change: &Change, rules: Option<&Path>, linters: &[&Linter]) -> (BaseRuns, Vec<Finding>) {
    let names: Vec<String> = linters.iter().map(|l| format!("`{}`", l.name)).collect();
    let unjudged = format!(
        "the findings of {} off the lines the change added were only counted, not compared with the base",
        series(&names, None)
    );
    let judged = match base_files(change) {
        Ok(judged) => judged,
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
    let mut base = BaseRuns::default();
    let mut ran: Vec<(&Linter, Vec<Finding>, Vec<String>)> = vec![];
    let run: OnCopy = Box::new(|copy| {
        // In `in_copy`'s shape: a rule of its own, which the caller names after the check below.
        if let Err(e) = link_ignored(change, &copy.tree) {
            let message = format!("could not link the files git ignores into the base's copy: {e}; {unjudged}.");
            return vec![finding(None, None, "not-run", message)];
        }
        let rules = match rules_in_copy(change, rules, &copy.tree) {
            Ok(rules) => rules,
            Err(e) => {
                let message = format!("could not copy the rules into the base's copy: {e}; {unjudged}.");
                return vec![finding(None, None, "not-run", message)];
            }
        };
        for &linter in linters {
            let mut files = vec![];
            for p in &judged.listed {
                let now = at_head_path(p);
                if under_mutmut_state(&now) || !linter.reads(&change.settings, &now) {
                    continue;
                }
                match still_held(&copy.tree, p) {
                    true => files.push(p.clone()),
                    false => _ = base.unread.insert(now),
                }
            }
            // With no file to read, a linter has nothing to say, and mypy, given none, would print its usage.
            let (found, problems) = match files.is_empty() {
                true => (vec![], vec![]),
                false => linter.run(&copy.tree, rules.as_deref(), &files, &judged, &ChangedLines::new()),
            };
            ran.push((linter, found, problems));
        }
        vec![]
    });
    let mut warnings: Vec<Finding> = in_base_alone_copy(change, "not-run", &unjudged, vec![run])
        .into_iter()
        .map(|f| Finding { rule: format!("{CHECK} {}", f.rule), ..f })
        .collect();
    let not_compared = |name: &str, why: &str| {
        warning(format!(
            "the run of `{name}` over the base could not be made, so its findings off the lines the change added were \
             only counted, not compared with the base: {why}"
        ))
    };
    for (linter, found, problems) in ran {
        if !problems.is_empty() {
            warnings.push(not_compared(linter.name, &problems.join(" ")));
            continue;
        }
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
/// own directory, as mypy's `$MYPY_CONFIG_FILE_DIR`, is the base's. Errs, a clause, when the copy cannot be written.
/// Errs too when a link or a file lies on the way to that path in `tree`, through which the copy would land elsewhere.
fn rules_in_copy(change: &Change, rules: Option<&Path>, tree: &Path) -> Result<Option<PathBuf>, String> {
    let Some(rules) = rules else { return Ok(None) };
    let Ok(within) = rules.strip_prefix(&change.root) else { return Ok(Some(rules.to_path_buf())) };
    let Some(dest) = within_copy(tree, within)? else {
        return Err(format!("a link or a file lies on the way to {} there", text::shown_path(within.as_os_str())));
    };
    remove_entry(&dest).map_err(|e| failed("remove", &dest, &e))?;
    std::fs::copy(rules, &dest).map_err(|e| failed("copy", rules, &e))?;
    Ok(Some(dest))
}

/// Links into `tree`, the base's copy, each file and directory git ignores in `change`'s working tree, at the same
/// path, a directory whose files it all ignores as one link: what the working tree has that git never tracks, as a
/// module generated into an ignored file, is there for a linter that resolves imports to find, as at the head, where
/// mypy would otherwise report it missing, or type it as `Any` under `ignore_missing_imports`, and so lack the
/// findings on its uses the head has. None of it is among the files a linter reads. A path the
/// copy already holds, or that a link or a file lies on the way to there ([`within_copy`]), is left alone. Errs, a
/// clause, when git cannot list them or a directory or link cannot be made.
fn link_ignored(change: &Change, tree: &Path) -> Result<(), String> {
    let args = ["ls-files", "-z", "--others", "--ignored", "--exclude-standard", "--directory", "--no-empty-directory"];
    let listed = git::output(&change.root, &args).map_err(|Unjudged(e)| e)?;
    for path in listed.split(|&b| b == 0).filter(|p| !p.is_empty()) {
        let within = Path::new(OsStr::from_bytes(path.strip_suffix(b"/").unwrap_or(path)));
        let Some(dest) = within_copy(tree, within)? else { continue };
        if dest.symlink_metadata().is_err() {
            let src = change.root.join(within);
            std::os::unix::fs::symlink(&src, &dest).map_err(|e| failed("link", &dest, &e))?;
        }
    }
    Ok(())
}

/// `tree`/`within`, `within` a path from the top of the copy `tree`, after making each missing directory above it;
/// None when a link or anything but a directory is already there on the way, so that nothing written or removed at the
/// path lands outside the copy, as copy_base_with_tests keeps it. Errs, a clause, when a directory cannot be made.
fn within_copy(tree: &Path, within: &Path) -> Result<Option<PathBuf>, String> {
    let mut at = tree.to_path_buf();
    for part in within.parent().into_iter().flat_map(Path::components) {
        at.push(part);
        match at.symlink_metadata() {
            Ok(meta) if meta.is_dir() => {}
            Ok(_) => return Ok(None),
            Err(_) => std::fs::create_dir(&at).map_err(|e| failed("make", &at, &e))?,
        }
    }
    Ok(Some(tree.join(within)))
}

/// The files git tracks at `change`'s base, by path from the top, in byte order, but for submodules, which hold no file
/// a linter reads. Errs, a clause, when git cannot list them.
fn base_files(change: &Change) -> Result<JudgedFiles, String> {
    let listing =
        git::output(&change.root, &["ls-tree", "-r", "-z", "--full-tree", &change.base]).map_err(|Unjudged(e)| e)?;
    // Each entry is `<mode> <type> <object>\t<path>`; a submodule's mode is 160000.
    let mut listed: Vec<OsString> = listing
        .split(|&b| b == 0)
        .filter_map(|entry| {
            let tab = entry.iter().position(|&b| b == b'\t')?;
            let (meta, path) = (&entry[..tab], &entry[tab + 1..]);
            (!meta.starts_with(b"160000 ")).then(|| OsString::from_vec(path.to_vec()))
        })
        .collect();
    listed.sort_by(|a, b| a.as_bytes().cmp(b.as_bytes()));
    Ok(JudgedFiles::new(listed))
}

/// A finding to weigh of [`CHECK`], on no file, saying `message`.
fn warning(message: String) -> Finding {
    Finding { path: None, line: None, severity: "warning".into(), rule: format!("{CHECK} not-run"), message }
}
