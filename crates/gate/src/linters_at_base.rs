//! Holding the line: which findings of the linters that print a finding a line, found off the lines a change added,
//! the change caused, told by running those linters over a copy of the base and comparing their findings by
//! fingerprint (docs/quality-gate.md, "The gate").

use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::time::Instant;

use crate::change::{still_held, under_mutmut_state, Change};
use crate::copies::{failed, in_base_alone_copy, remove_entry, OnCopy};
use crate::diff::ChangedLines;
use crate::linters::{Linter, LINTERS};
use crate::report::{finding_fingerprint, Finding};
use crate::text::series;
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
/// a copy of the base alone, as [`Linter::run`] runs it at the head: with `rules`, the pyproject.toml whose rules
/// decide at the head, an absolute path or None, and `change`'s settings' globs, over the files the base tracks that
/// they take by the path the change gives each, renamed or not. A base finding's path is that path too. A linter with
/// no off-line finding starts no run, so a change that leaves none pays nothing. A base run that cannot be made is a
/// warning, and the linter's off-line findings are then counted, never failed; so is a finding on a file the base
/// tracks that its copy lacks, as one `.gitattributes` marks `export-ignore`.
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
    let (base, warnings) = base_runs(change, rules, &linters, &at_head);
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
        had => Finding { message: format!("{} (the base had {had} findings like this one)", f.message), ..f },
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

/// The runs of `linters` over one copy of `change`'s base, as [`new_since_base`] says, and the warnings for those that
/// could not be made; `at_head` counts the head's findings by fingerprint.
fn base_runs(
    change: &Change,
    rules: Option<&Path>,
    linters: &[&Linter],
    at_head: &HashMap<String, usize>,
) -> (BaseRuns, Vec<Finding>) {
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
        let rules = match rules_in_copy(change, rules, &copy.tree) {
            Ok(rules) => rules,
            Err(e) => return vec![warning(format!("could not copy the rules into the base's copy: {e}; {unjudged}."))],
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
        let found: Vec<Finding> =
            found.into_iter().map(|f| Finding { path: f.path.as_ref().map(at_head_path), ..f }).collect();
        if let Some(lost) =
            found.iter().find(|f| f.rule == "mypy import-not-found" && !at_head.contains_key(&finding_fingerprint(f)))
        {
            // A module the working tree has and the base's copy lacks, as one generated into a file git ignores,
            // would turn every finding on its uses into one the base did not have.
            let why = format!("it could not find a module there that it finds in the working tree: {}", lost.message);
            warnings.push(not_compared(linter.name, &why));
            continue;
        }
        base.made.insert(linter.name);
        for f in found {
            *base.counts.entry(finding_fingerprint(&f)).or_default() += 1;
        }
    }
    (base, warnings)
}

/// The rules the base runs take: `rules`, the head's, but where they lie in `change`'s working tree, a copy of them at
/// the same path in `tree`, the base's copy, replacing the base's file there, so that what they name relative to their
/// own directory, as mypy's `$MYPY_CONFIG_FILE_DIR`, is the base's. Errs, a clause, when the copy cannot be written.
fn rules_in_copy(change: &Change, rules: Option<&Path>, tree: &Path) -> Result<Option<PathBuf>, String> {
    let Some(rules) = rules else { return Ok(None) };
    let Ok(within) = rules.strip_prefix(&change.root) else { return Ok(Some(rules.to_path_buf())) };
    let dest = tree.join(within);
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent).map_err(|e| failed("make", parent, &e))?;
    }
    remove_entry(&dest).map_err(|e| failed("remove", &dest, &e))?;
    std::fs::copy(rules, &dest).map_err(|e| failed("copy", rules, &e))?;
    Ok(Some(dest))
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
