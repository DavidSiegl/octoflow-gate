//! Holding the line: which findings of the linters that print a finding a line, found off the lines a change added,
//! the change caused, told by running those linters over a copy of the base and comparing their findings by
//! fingerprint (docs/quality-gate.md, "The gate").

use std::cell::LazyCell;
use std::collections::{HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::{self, Read};
use std::ops::ControlFlow;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::time::Instant;

use crate::change::{still_held, under_mutmut_state, Change};
use crate::config_edits::cargo_home_in;
use crate::copies::{failed, finding, in_base_alone_copy, rules_in_copy, OnCopy};
use crate::diff::ChangedLines;
use crate::linters::{Linter, LINTERS};
use crate::process::tool_env;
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
    /// which the copy lacks, as a link to a file git does not track: their findings were not compared.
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
/// tree's has files in the working tree, or when a file the base tracks that they take is missing from the copy, as a
/// link to a file git does not track, which leads nowhere there; for actionlint also when any other the base tracks
/// is, and a workflow may lead to it by name ([`InCopy::reading`]). For a linter that reads no other file, the findings
/// of a file missing from the copy alone are not compared ([`BaseRuns::unread`]).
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
    // Each linter's findings over the base, or why they cannot be compared.
    let mut ran: Vec<(&Linter, Result<Vec<Finding>, String>)> = vec![];
    let mut unread: Vec<OsString> = vec![];
    let run: OnCopy = Box::new(|copy| {
        let rules = match rules.map(|rules| rules_in_copy(change, rules, &copy.tree)).transpose() {
            Ok(rules) => rules,
            Err(e) => {
                // In `in_copy`'s shape: a rule of its own, which the caller names after the check below.
                let message = format!("could not copy the rules into the base's copy: {e}; {unjudged}.");
                return vec![finding(None, None, "not-run", message)];
            }
        };
        let in_copy = InCopy { change, tree: &copy.tree, rules: rules.as_deref(), judged: &judged, renamed: &renamed };
        for &linter in linters {
            let found = match doubts.of_linter(linter) {
                Some(doubt) => Err(doubt),
                None => in_copy.run(linter).map(|(found, lacked)| {
                    unread.extend(lacked);
                    found
                }),
            };
            ran.push((linter, found));
        }
        vec![]
    });
    let mut warnings: Vec<Finding> = in_base_alone_copy(change, "not-run", &unjudged, vec![run])
        .into_iter()
        .map(|f| Finding { rule: format!("{CHECK} {}", f.rule), ..f })
        .collect();
    let base = BaseRuns::from_runs(ran, unread, &renamed, &mut warnings);
    (base, warnings)
}

impl BaseRuns {
    /// What `ran`, each linter's findings over the base or why its run could not be made, adds up to, with `unread`
    /// as [`BaseRuns::unread`]; a base path in a finding is read through `renamed`, from the base's path to the
    /// head's. Pushes onto `warnings` a warning for each run not made.
    fn from_runs(
        ran: Vec<(&Linter, Result<Vec<Finding>, String>)>,
        unread: Vec<OsString>,
        renamed: &HashMap<&OsString, &OsString>,
        warnings: &mut Vec<Finding>,
    ) -> BaseRuns {
        let mut base = BaseRuns { unread: unread.into_iter().collect(), ..BaseRuns::default() };
        for (linter, found) in ran {
            let found = match found {
                Ok(found) => found,
                Err(why) => {
                    warnings.push(warning(format!(
                        "the run of `{}` over the base could not be made, so its findings off the lines the change \
                         added were only counted, not compared with the base: {why}",
                        linter.name
                    )));
                    continue;
                }
            };
            base.made.insert(linter.name);
            for f in found {
                let f = Finding { path: f.path.as_ref().map(|p| at_head(renamed, p)), ..f };
                *base.counts.entry(finding_fingerprint(&f)).or_default() += 1;
            }
        }
        base
    }
}

/// `p`, a path at the base, at the head: where `renamed`, from the base's path to the head's, moves it, else itself.
fn at_head(renamed: &HashMap<&OsString, &OsString>, p: &OsString) -> OsString {
    renamed.get(p).map_or_else(|| p.clone(), |&to| to.clone())
}

/// The base's copy as [`base_runs`] runs a linter over it, once no doubt keeps the linter's comparison off.
struct InCopy<'a> {
    change: &'a Change,
    /// The copy's top.
    tree: &'a Path,
    /// The rules the runs take, as [`rules_in_copy`] gives them.
    rules: Option<&'a Path>,
    /// The files git tracks at the base, by their path there ([`base_files`]).
    judged: &'a JudgedFiles,
    /// Each path the change renames, from the base's path to the head's.
    renamed: &'a HashMap<&'a OsString, &'a OsString>,
}

impl InCopy<'_> {
    /// `linter`'s findings over the copy, and the head paths of the files it would have read there that the copy
    /// lacks, whose findings are then not compared ([`BaseRuns::unread`]). Errs, a clause, when the run fails, or when
    /// the copy lacks such a file and the linter reads other files beside the ones it is given, which a missing one
    /// may change.
    fn run(&self, linter: &Linter) -> Result<(Vec<Finding>, Vec<OsString>), String> {
        let (files, unread) = self.reading(linter);
        if !unread.is_empty() && linter.reads_other_files() {
            let named: Vec<String> = unread.iter().map(|p| format!("`{}`", text::shown_path(p))).collect();
            return Err(format!("the base's copy lacks {}, which the base tracks", series(&named, Some(3))));
        }
        // With no file to read, a linter has nothing to say, and mypy, given none, would print its usage.
        if files.is_empty() {
            return Ok((vec![], unread));
        }
        let run = || linter.run(self.tree, self.rules, &files, self.judged, &ChangedLines::new());
        let (found, problems) = match linter.reads_any_file() {
            true => self.as_checkout(run)?,
            false => run(),
        };
        match problems.is_empty() {
            true => Ok((found, unread)),
            false => Err(problems.join(" ")),
        }
    }

    /// What `run`, a linter's run over the copy, gives when the copy passes for a checkout at the working tree's own
    /// path: an empty `.git` stands at its top meanwhile, for a linter that takes a tree for a project only then
    /// ([`Linter::reads_any_file`]), and the copy's path in a finding's message is read as the working tree's, so that
    /// a finding which names it has the head's fingerprint. The `.git` is gone afterwards, as another linter may read
    /// one to other ends, as ruff does to follow `.gitignore`.
    ///
    /// Where that run fails, as actionlint's does on a configuration of the base's that it cannot parse, though the
    /// change may have repaired it, what `run` gives without the `.git` is taken instead. So what the linter finds in
    /// the files alone is still compared, but its old findings on a local action's or workflow's use are the change's.
    /// Not so where the copy lies in the working tree, as with a `TMPDIR` there: actionlint then takes that tree for the
    /// project, and checks the base's uses against the head's actions and workflows. TODO.md has both limits.
    ///
    /// Errs, a clause, when the copy's path cannot be resolved or the `.git` cannot be made or removed.
    fn as_checkout(
        &self,
        run: impl Fn() -> (Vec<Finding>, Vec<String>),
    ) -> Result<(Vec<Finding>, Vec<String>), String> {
        // A linter run in the copy names it by its path without links, as its working directory.
        let copy = self.tree.canonicalize().map_err(|e| failed("resolve", self.tree, &e))?;
        let git = self.tree.join(".git");
        std::fs::create_dir(&git).map_err(|e| failed("make", &git, &e))?;
        let (mut found, problems) = run();
        std::fs::remove_dir(&git).map_err(|e| failed("remove", &git, &e))?;
        if !problems.is_empty() {
            return Ok(run());
        }
        let paths = |shown: fn(&Path) -> String| (shown(&copy), shown(&self.change.root));
        let (copy_quoted, root_quoted) = paths(go_quoted);
        let (copy, root) = paths(|top| text::lossless(top.as_os_str().as_bytes()));
        for f in &mut found {
            f.message = f.message.replace(&copy_quoted, &root_quoted).replace(&copy, &root);
        }
        Ok((found, problems))
    }

    /// The files of the base `linter` takes, as the change gives their paths, split into those the copy holds, by
    /// their path at the base, and those it lacks, by their path at the head. A file the linter does not take but may
    /// read beside those ([`Linter::reads_any_file`]) is never among the first, and among the second only when the copy
    /// lacks what it leads to ([`InCopy::lacks_target`]) and the linter may be led to it, by its name at the base or at
    /// the head ([`InCopy::names_led_to`]) or, for an action's own file, by its directory's.
    fn reading(&self, linter: &Linter) -> (Vec<OsString>, Vec<OsString>) {
        let mut files = vec![];
        let mut unread = vec![];
        // Searched for only once a file asks, as few changes have one that does.
        let led_to = LazyCell::new(|| self.names_led_to(linter));
        for p in &self.judged.listed {
            let now = at_head(self.renamed, p);
            if under_mutmut_state(&now) {
                continue;
            }
            if linter.reads(&self.change.settings, &now) {
                match still_held(self.tree, p) {
                    true => files.push(p.clone()),
                    false => unread.push(now),
                }
            } else if linter.reads_any_file()
                && self.lacks_target(p, &now)
                && (action_file(p) || [p, &now].into_iter().any(|at| may_be_named(at, &led_to)))
            {
                unread.push(now);
            }
        }
        (files, unread)
    }

    /// Whether the copy lacks what `p`, a file the base tracks, leads to in the working tree, where `p` is `now`. A
    /// link counts by where the base's own link leads, taken from `now`'s place in the working tree, not by where the
    /// change has it lead, and not at all where the working tree has nothing at `now`.
    ///
    /// The base may have had a target that neither tree has at that path now. So a re-pointed link whose old target
    /// went through another tracked link is missed where the same change leaves nothing at that other link's path,
    /// though the target itself is still in the working tree (docs/quality-gate.md, "Links a workflow leads to").
    fn lacks_target(&self, p: &OsStr, now: &OsStr) -> bool {
        if still_held(self.tree, p) || !still_held(&self.change.root, now) {
            return false;
        }
        // The links the copy has from `p` on, each followed in both trees. They end, as `still_held` takes a circle of
        // links for held.
        let (mut in_copy, mut in_tree) = (self.tree.join(p), self.change.root.join(now));
        while let Ok(target) = in_copy.read_link() {
            in_copy = in_copy.with_file_name(&target);
            in_tree = in_tree.with_file_name(&target);
        }
        still_held(&self.change.root, in_tree.as_os_str())
    }

    /// The names ([`names_in`]) in every text `linter` may be led to: the files it takes, and each file of the base or
    /// of the working tree's judged ones that such a text may name ([`may_be_named`]), in the copy and in the working
    /// tree. A link is read as the path it holds and as what it leads to, and a file by its start ([`start_of`]). A
    /// name counts wherever it stands, as in a comment, so the linter need not be led to each.
    fn names_led_to(&self, linter: &Linter) -> HashSet<Vec<u8>> {
        let settings = &self.change.settings;
        let at_base =
            self.judged.listed.iter().map(|p| (self.tree, p, linter.reads(settings, &at_head(self.renamed, p))));
        let at_head = self.change.judged.iter().map(|p| (self.change.root.as_path(), p, linter.reads(settings, p)));
        let mut names = HashSet::new();
        let mut to_read: Vec<PathBuf> = vec![];
        // The files no text read so far names, by their own name.
        let mut unnamed: HashMap<&[u8], Vec<PathBuf>> = HashMap::new();
        for (top, p, taken) in at_base.chain(at_head).filter(|(_, p, _)| !under_mutmut_state(p)) {
            match taken || may_be_named(p, &names) {
                true => to_read.push(top.join(p)),
                false => unnamed.entry(own_name(p)).or_default().push(top.join(p)),
            }
        }
        while let Some(path) = to_read.pop() {
            // Nothing for what is no link, or cannot be read, which leads the linter nowhere either.
            let link = path.read_link().map(|to| to.into_os_string().into_vec()).unwrap_or_default();
            let text = start_of(&path).unwrap_or_default();
            for name in names_in(&link).chain(names_in(&text)) {
                if names.insert(name.to_vec()) {
                    to_read.extend(unnamed.remove(name).unwrap_or_default());
                }
            }
        }
        names
    }
}

/// The start of `path` in a finding's message where actionlint, a Go program, gives it as a quoted string, the quote
/// that opens it included. An unprintable character stays as it is, which Go would escape, so a path holding one does
/// not match.
fn go_quoted(path: &Path) -> String {
    let mut out = b"\"".to_vec();
    for &b in path.as_os_str().as_bytes() {
        if b"\"\\".contains(&b) {
            out.push(b'\\');
        }
        out.push(b);
    }
    // Go writes a byte that is not UTF-8 as this does.
    text::lossless(&out)
}

/// How much of a file [`start_of`] reads, in bytes: far more than scripts and workflows are long, and little enough to
/// hold where a workflow names a file of gigabytes, or one without an end.
const SEARCHED_BYTES: u64 = 1 << 20;

/// The first [`SEARCHED_BYTES`] of the regular file at `path`, or that a link there leads to; nothing for anything
/// else, as opening a named pipe would block.
fn start_of(path: &Path) -> io::Result<Vec<u8>> {
    let mut start = vec![];
    if path.metadata()?.is_file() {
        File::open(path)?.take(SEARCHED_BYTES).read_to_end(&mut start)?;
    }
    Ok(start)
}

/// The last component of `path`, a repository path.
fn own_name(path: &OsStr) -> &[u8] {
    Path::new(path).file_name().unwrap_or(path).as_bytes()
}

/// Whether `b` can stand in a name that [`names_in`] finds.
fn in_name(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b"._-+@".contains(&b)
}

/// The names in `text` that a component of a path may be: its longest runs of ASCII letters, digits, `.`, `_`, `-`, `+`
/// and `@`. Nothing is parsed, so a name written in pieces by a shell's quotes, or with an escape of YAML's in it or
/// right before it, is missed (docs/quality-gate.md, "Links a workflow leads to").
fn names_in(text: &[u8]) -> impl Iterator<Item = &[u8]> {
    text.split(|&b| !in_name(b)).filter(|name| !name.is_empty())
}

/// Whether a text whose names are `names` ([`names_in`]) may name the file at `path`, a repository path: its own name
/// is among them, or could not be, as it holds another character.
fn may_be_named(path: &OsStr, names: &HashSet<Vec<u8>>) -> bool {
    let name = own_name(path);
    names.contains(name) || !name.iter().all(|&b| in_name(b))
}

/// Whether the file at `path`, a repository path, may be an action's, which a `uses:` reads by its directory's path,
/// so that no text need name it.
fn action_file(path: &OsStr) -> bool {
    [&b"action.yml"[..], b"action.yaml"].contains(&own_name(path))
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
/// What [`installed`] takes is left out, with everything beneath it.
fn ignored_python(change: &Change) -> Option<String> {
    let args = ["ls-files", "-z", "--others", "--ignored", "--exclude-standard", "--directory", "--no-empty-directory"];
    let listed = match git::output(&change.root, &args) {
        Ok(listed) => listed,
        Err(Unjudged(e)) => return Some(format!("git could not list the files it ignores in the working tree: {e}")),
    };
    let cargo_home = cargo_home_in(&change.root, &tool_env());
    let left_out = |at: &Path| installed(&change.root, at, cargo_home.as_deref());
    for path in listed.split(|&b| b == 0).filter(|p| !p.is_empty()) {
        let within = Path::new(OsStr::from_bytes(path.strip_suffix(b"/").unwrap_or(path)));
        if within.ancestors().skip(1).any(|a| !a.as_os_str().is_empty() && left_out(a)) {
            continue;
        }
        let mut stack = vec![within.to_path_buf()];
        while let Some(at) = stack.pop() {
            if left_out(&at) {
                continue;
            }
            match entries_to_search(&change.root, &at) {
                ControlFlow::Continue(beneath) => stack.extend(beneath),
                ControlFlow::Break(why) => return Some(why),
            }
        }
    }
    None
}

/// The names of the directories pixi, Node's package managers and direnv install into.
const INSTALL_DIR_NAMES: [&str; 3] = [".pixi", "node_modules", ".direnv"];
/// Where Nix keeps what it builds, which its `result` links lead into.
const NIX_STORE: &str = "/nix/store";

/// Whether `at`, a path from `root`, the working tree's top, is where a tool installs packages, whose Python is taken
/// for none of the project's modules, so that the base's copy may lack it: a virtual environment, a directory holding
/// `pyvenv.cfg` (PEP 405), or a conda one, holding a directory `conda-meta`, or a link to either; a directory, not a
/// link, of one of [`INSTALL_DIR_NAMES`]; a link whose own target is in [`NIX_STORE`], leading anywhere or not, but for
/// one named as a Python file, a module of its own; or `cargo_home`, the CARGO_HOME in the tree as [`cargo_home_in`]
/// gives it.
///
/// The project may import from such a place all the same, by a setting that names a path in it or, with none, by the
/// place's own name, as `gen` of a link `gen` into the store. The base's run then lacks those modules, and a finding
/// that rests on them fails a change that did not cause it. That is accepted, as a doubt here would keep the comparison
/// off on every run.
fn installed(root: &Path, at: &Path, cargo_home: Option<&Path>) -> bool {
    let full = root.join(at);
    let named = at.file_name().is_some_and(|name| INSTALL_DIR_NAMES.iter().any(|n| name == *n));
    full.join("pyvenv.cfg").symlink_metadata().is_ok()
        || full.join("conda-meta").is_dir()
        || (named && full.symlink_metadata().is_ok_and(|meta| meta.is_dir()))
        || (!python_file(at) && full.read_link().is_ok_and(|to| to.starts_with(NIX_STORE)))
        || cargo_home == Some(at)
}

/// Whether `at` is named as a Python module's file or its stub.
fn python_file(at: &Path) -> bool {
    at.extension().is_some_and(|e| e == "py" || e == "pyi")
}

/// What `at`, a path from `root`, the working tree's top, to an entry git ignores or one beneath it, says about a
/// Python module missing from the base's copy, as [`ignored_python`] reads it: Break with the clause when it may hide
/// one, a `.py` or `.pyi` file, a link to a directory or an entry that cannot be read; else Continue with the entries
/// of a directory to search in turn, paths from `root`, none for a file.
fn entries_to_search(root: &Path, at: &Path) -> ControlFlow<String, Vec<PathBuf>> {
    let full = root.join(at);
    let shown = text::shown_path(at.as_os_str());
    let unreadable = |e: std::io::Error| {
        ControlFlow::Break(format!("`{shown}`, which git ignores in the working tree, cannot be read ({e})"))
    };
    let meta = match full.symlink_metadata() {
        Ok(meta) => meta,
        Err(e) => return unreadable(e),
    };
    if python_file(at) {
        return ControlFlow::Break(format!("`{shown}`, a Python file git ignores in the working tree, is not in it"));
    }
    if meta.file_type().is_symlink() && full.is_dir() {
        return ControlFlow::Break(format!(
            "`{shown}`, a link to a directory git ignores in the working tree, is not in it"
        ));
    }
    if !meta.is_dir() {
        return ControlFlow::Continue(vec![]);
    }
    let entries = match std::fs::read_dir(&full) {
        Ok(entries) => entries,
        Err(e) => return unreadable(e),
    };
    let mut beneath = vec![];
    for entry in entries {
        match entry {
            Ok(entry) => beneath.push(at.join(entry.file_name())),
            Err(e) => return unreadable(e),
        }
    }
    ControlFlow::Continue(beneath)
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scratch::ScratchDir;

    #[test]
    fn a_link_into_the_nix_store_is_installed_and_one_elsewhere_is_not() {
        // The links dangle where there is no Nix, which decides nothing here.
        let root = ScratchDir::new();
        let link = |to: &str, name: &str| std::os::unix::fs::symlink(to, root.join(name)).unwrap();
        link("/nix/store/0c1p5z-hello-2.12", "result");
        link("/nix/storefront/hello", "storefront");
        link("/srv/nix/store/hello", "srv");
        assert!(installed(&root, Path::new("result"), None));
        assert!(!installed(&root, Path::new("storefront"), None));
        assert!(!installed(&root, Path::new("srv"), None));
    }
}
