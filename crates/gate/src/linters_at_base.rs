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
/// Each linter that prints a finding a line ([`Linter::prints_lines`]) and has a finding in `off_line` runs once over a
/// copy of the base, as [`Linter::run`] runs it at the head: with `rules`, the pyproject.toml whose rules decide at the
/// head, an absolute path or None, and `change`'s settings' globs, over the files the base tracks that they take by the
/// path the change gives each, renamed or not. A base finding's path is that path too. A linter with no off-line
/// finding starts no run, so a change that leaves none pays nothing. A base run that cannot be made, or whose copy may
/// lack a file the working tree has that the linter reads (base_runs), is a warning, and the linter's off-line findings
/// are then counted, never failed.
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
    /// The paths, as the change gives them, of files the base tracks and a linter that reads no other file reads, but
    /// which the copy lacks, as one `.gitattributes` marks `export-ignore`: their findings were not compared.
    unread: HashSet<OsString>,
}

/// The runs of `linters` over one copy of `change`'s base, as [`new_since_base`] says, and the warnings for those that
/// could not be made. Nothing from the working tree goes into the copy but the rules ([`rules_in_copy`]), so nothing a
/// base run writes reaches the tree the gate judges.
///
/// Where the copy may lack a file the working tree has that a linter reads beside its own
/// ([`Linter::reads_other_files`]), that linter's comparison is off with a warning, as for a base run that failed (spec
/// Decision 3, "when in doubt, don't fail"): for ruff and mypy when the working tree may hold a Python module outside
/// the files git tracks ([`ignored_python`]); for those and actionlint when a submodule of the base's or the working
/// tree's has files in the working tree, or when a file the base tracks is missing from the copy, as one
/// `.gitattributes` marks `export-ignore`: for ruff and mypy one they read, for actionlint any
/// ([`Linter::reads_any_file`]). For a linter that reads no other file, such a file's findings alone are not compared
/// ([`BaseRuns::unread`]).
fn base_runs(change: &Change, rules: Option<&Path>, linters: &[&Linter]) -> (BaseRuns, Vec<Finding>) {
    let names: Vec<String> = linters.iter().map(|l| format!("`{}`", l.name)).collect();
    let unjudged = format!(
        "the findings of {} off the lines the change added were only counted, not compared with the base",
        series(&names, None)
    );
    let listed =
        base_files(change).and_then(|(judged, submodules)| Ok((judged, Doubts::of(change, linters, submodules)?)));
    let (judged, doubts) = match listed {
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
        let rules = match rules_in_copy(change, rules, &copy.tree) {
            Ok(rules) => rules,
            Err(e) => {
                // In `in_copy`'s shape: a rule of its own, which the caller names after the check below.
                let message = format!("could not copy the rules into the base's copy: {e}; {unjudged}.");
                return vec![finding(None, None, "not-run", message)];
            }
        };
        for &linter in linters {
            if let Some(doubt) = doubts.of_linter(linter) {
                ran.push((linter, Err(doubt)));
                continue;
            }
            let mut files = vec![];
            let mut unread = vec![];
            for p in &judged.listed {
                let now = at_head_path(p);
                let reads = linter.reads(&change.settings, &now);
                if under_mutmut_state(&now) || !(reads || linter.reads_any_file()) {
                    continue;
                }
                // A file only `reads_any_file` brings in is held when the copy has an entry there that leads where the
                // working tree's does: a link the base tracks is kept as that link, which may lead nowhere in both.
                let held = match reads {
                    true => still_held(&copy.tree, p),
                    false => {
                        copy.tree.join(p).symlink_metadata().is_ok()
                            && (still_held(&copy.tree, p) || !still_held(&change.root, &now))
                    }
                };
                match held {
                    true if reads => files.push(p.clone()),
                    true => {}
                    false => unread.push(now),
                }
            }
            if !unread.is_empty() && linter.reads_other_files() {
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
    let Some(dest) = within_copy(tree, within)? else {
        return Err(format!(
            "a link out of it or a file lies on the way to {} there",
            text::shown_path(within.as_os_str())
        ));
    };
    remove_entry(&dest).map_err(|e| failed("remove", &dest, &e))?;
    std::fs::copy(rules, &dest).map_err(|e| failed("copy", rules, &e))?;
    Ok(Some(dest))
}

/// What in `change`'s working tree the base's copy may lack, which a linter that reads other files may read
/// ([`base_runs`]).
struct Doubts {
    /// A clause for each submodule with files in the working tree ([`checked_out_submodules`]).
    submodules: Vec<String>,
    /// Why Python modules the working tree has may be missing from the copy, a clause ([`ignored_python`]); None when
    /// none may be, or no linter to compare reads Python modules.
    python: Option<String>,
}

impl Doubts {
    /// The doubts about `change`, whose base's submodules are `at_base`, for `linters`. Errs, a clause, as
    /// [`checked_out_submodules`] does.
    fn of(change: &Change, linters: &[&Linter], at_base: Vec<OsString>) -> Result<Doubts, String> {
        let submodules = checked_out_submodules(change, at_base)?;
        let python = linters.iter().any(|l| l.reads_python_modules()).then(|| ignored_python(change)).flatten();
        Ok(Doubts { submodules, python })
    }

    /// Why the copy may lack what `linter` reads beside its own files, a clause; None when it may not.
    fn of_linter(&self, linter: &Linter) -> Option<String> {
        let mut these = vec![];
        if linter.reads_other_files() {
            these.extend(self.submodules.iter().cloned());
        }
        if let Some(why) = self.python.as_ref().filter(|_| linter.reads_python_modules()) {
            these.push(why.clone());
        }
        (!these.is_empty())
            .then(|| format!("the base's copy may lack a file the working tree has: {}", series(&these, Some(3))))
    }
}

/// Why the base's copy may lack a Python module `change`'s working tree has outside the files git tracks, a clause;
/// None when it lacks none. A module may be missing when git ignores, at any depth, a `.py` or `.pyi` file, a link to
/// a directory, which is not followed, or a directory that cannot be read; or when git cannot list what it ignores.
/// A virtual environment (a directory holding `pyvenv.cfg`, PEP 405), or a link to one, is left out: mypy and ruff
/// reach it through the interpreter's absolute path in both runs.
fn ignored_python(change: &Change) -> Option<String> {
    let args = ["ls-files", "-z", "--others", "--ignored", "--exclude-standard", "--directory", "--no-empty-directory"];
    let listed = match git::output(&change.root, &args) {
        Ok(listed) => listed,
        Err(Unjudged(e)) => return Some(format!("git could not list the files it ignores in the working tree: {e}")),
    };
    let python = |p: &Path| p.extension().is_some_and(|e| e == "py" || e == "pyi");
    let venv = |dir: &Path| dir.join("pyvenv.cfg").symlink_metadata().is_ok();
    let shown = |p: &Path| text::shown_path(p.as_os_str());
    for path in listed.split(|&b| b == 0).filter(|p| !p.is_empty()) {
        let within = Path::new(OsStr::from_bytes(path.strip_suffix(b"/").unwrap_or(path)));
        if within.ancestors().skip(1).any(|a| !a.as_os_str().is_empty() && venv(&change.root.join(a))) {
            continue;
        }
        let mut stack = vec![within.to_path_buf()];
        while let Some(at) = stack.pop() {
            let full = change.root.join(&at);
            let unreadable = |e: std::io::Error| {
                Some(format!("`{}`, which git ignores in the working tree, cannot be read ({e})", shown(&at)))
            };
            let meta = match full.symlink_metadata() {
                Ok(meta) => meta,
                Err(e) => return unreadable(e),
            };
            // A link to a virtual environment is one too: `venv` follows it.
            if venv(&full) {
                continue;
            }
            if python(&at) {
                return Some(format!("`{}`, a Python file git ignores in the working tree, is not in it", shown(&at)));
            }
            if meta.file_type().is_symlink() && full.is_dir() {
                return Some(format!(
                    "`{}`, a link to a directory git ignores in the working tree, is not in it",
                    shown(&at)
                ));
            }
            if !meta.is_dir() {
                continue;
            }
            let entries = match std::fs::read_dir(&full) {
                Ok(entries) => entries,
                Err(e) => return unreadable(e),
            };
            for entry in entries {
                match entry {
                    Ok(entry) => stack.push(at.join(entry.file_name())),
                    Err(e) => return unreadable(e),
                }
            }
        }
    }
    None
}

/// A clause for each submodule of `change`'s base, `at_base`, or of its working tree's index that has files in the
/// working tree, where the copy of the base may hold other files or none, a moved one counted at its new path. Errs, a
/// clause, when git cannot list the index.
fn checked_out_submodules(change: &Change, at_base: Vec<OsString>) -> Result<Vec<String>, String> {
    let staged = git::output(&change.root, &["ls-files", "-z", "--stage"]).map_err(|Unjudged(e)| e)?;
    let mut paths = at_base;
    // Each entry is `<mode> <object> <stage>\t<path>`; a submodule's mode is 160000.
    for entry in staged.split(|&b| b == 0) {
        let Some(tab) = entry.iter().position(|&b| b == b'\t') else { continue };
        if entry.starts_with(b"160000 ") {
            paths.push(OsString::from_vec(entry[tab + 1..].to_vec()));
        }
    }
    paths.sort();
    paths.dedup();
    let holds_files = |dir: &Path| std::fs::read_dir(dir).is_ok_and(|mut entries| entries.next().is_some());
    Ok(paths
        .iter()
        .filter(|p| holds_files(&change.root.join(p)))
        .map(|p| format!("the submodule `{}` has files in the working tree", text::shown_path(p)))
        .collect())
}

/// `tree`/`within`, `within` a path from the top of the copy `tree`, once each directory above it there is a real
/// one, or a link to one inside `tree`, making those missing; None when a link out of `tree`, or to no directory, or a
/// file is on the way, so that nothing written or removed at the path lands outside the copy, as copy_base_with_tests
/// keeps it. Errs, a clause, when `tree` cannot be resolved or a directory cannot be made.
fn within_copy(tree: &Path, within: &Path) -> Result<Option<PathBuf>, String> {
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
