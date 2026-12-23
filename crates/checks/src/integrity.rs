//! The test-integrity check: tests a change removed, skipped, stripped of assertions or wrapped in a swallowed error,
//! tests it added with no assertion, assertions it added that cannot fail, and the expected values it changed together
//! with the code under test, for the languages whose front ends give the model; docs/quality-gate.md, "Test
//! integrity", says what each finding means.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::ffi::OsString;

use model::{first_line, Assertion, SourceFile, Test, Weakening, WeakeningKind};

use crate::{ChangedFile, Finding};

const CHECK: &str = "test-integrity";

/// The check's findings on `files`, one language's files of a change, by path and then line:
///
/// - removed-test: each test of the base gone from the working tree, matched by name within its file, two of one name
///   in turn, else by body anywhere, as a test renamed or moved; an inline module or test class whose tests are all
///   gone is one finding, and a file deleted, or left with no source of the language, one;
/// - fewer-assertions: a test kept with fewer assertions than at the base;
/// - no-assertions: a test the change added, as [`added_tests`] tells, with no assertion of its own or of a test it
///   holds;
/// - expected-value-changed, when `code_changed`: an assertion of a kept test whose literals changed while the rest of
///   it stayed, the assertions of the two sides aligned as [`changed_literals`] says; and a constant of the
///   file's base ([`model::Constant`]) that a kept test's assertions name on both sides and that the change edited or
///   made no constant, at the first assertion now naming it;
/// - skip, platform-only, swallowed-error and tautology: each [`model::Weakening`] whose code the change added a line
///   to, at the first such line, but for one that a test kept, renamed or moved already carried, as
///   [`carried_weakenings`] tells; and each the change made of test code it kept, as an `if err != nil` block it
///   emptied, at its first line ([`made_of_kept`]);
/// - unreadable: a test file, one the settings place among the tests or with test code on a side, that its front end
///   could not read as a whole on a side ([`model::Unreadable`] with no line, as for one that is not UTF-8), which is
///   all the check says of it: which tests the change removed or weakened cannot be told;
/// - unparsable: a file its front end could not parse in the working tree whose base held tests, which is all the
///   check says of it; a base that does not parse has no tests to lose.
///
/// `code_changed` says whether the change also edits the code under test, which [`edits_code`] tells per file and the
/// caller decides over the whole change. Only the test files take part: those with test code on a side, and those an
/// unreadable finding is about. A removed test, fewer assertions, a test with no assertion, a changed expected value
/// and a platform-only cfg are what a spec can ask for, so the gate weighs them; the rest fail it.
pub fn weakened_tests(files: &[ChangedFile], code_changed: bool) -> Vec<Finding> {
    let mut out = vec![];
    // The tests of each file the check reads, at the base and in the working tree, by its index in files.
    let mut before: Vec<Keyed> = vec![];
    let mut after: Vec<Keyed> = vec![];
    // The indices in files of the files whose tests it reads.
    let mut read = vec![];
    for (k, file) in files.iter().enumerate() {
        let (base, now) = (file.base(), file.now());
        let held = |source: Option<&SourceFile>| source.is_some_and(|s| !s.test_lines.is_empty());
        if let Some(unreadable) = unreadable_test_file(file, held(base) || held(now)) {
            out.push(unreadable);
            continue;
        }
        if !held(base) && !held(now) {
            continue;
        }
        if let Some(Err(unreadable)) = file.after.as_ref().map(|a| &a.source) {
            if base.is_some_and(|b| !b.tests.is_empty()) {
                let path = file.after.as_ref().map(|a| &a.path);
                let message = format!("{}, so its tests were not checked.", unreadable.why);
                out.push(Finding::of(CHECK, "unparsable", true, path, unreadable.line, message));
            }
            continue;
        }
        before.extend(keyed(k, base));
        after.extend(keyed(k, now));
        read.push(k);
    }
    let matching = Matching::of(&before, &after);
    let carried = carried_weakenings(files, &matching);
    for k in read {
        out.extend(added_weakenings(&files[k], &carried));
    }
    out.extend(removed_tests(files, &matching.removed));
    out.extend(kept_tests(files, &matching.kept, code_changed));
    out.extend(added_tests(files, &matching.added));
    out.sort_by(|a, b| (&a.path, a.line.unwrap_or(0)).cmp(&(&b.path, b.line.unwrap_or(0))));
    out
}

/// The findings on the tests of `files` the change kept, `kept` as [`Matching::kept`] pairs them: what [`kept_test`]
/// finds of each and, when `code_changed`, what [`changed_constants`] does.
fn kept_tests(files: &[ChangedFile], kept: &[(&Keyed, &Keyed)], code_changed: bool) -> Vec<Finding> {
    let mut out = vec![];
    for (was, t) in kept {
        let file = &files[t.file];
        let path = file.after.as_ref().map(|a| &a.path);
        out.extend(kept_test(path, was.test, t.test, code_changed));
        if let (true, Some(base), Some(now)) = (code_changed, file.base(), file.now()) {
            out.extend(changed_constants(path, (was.test, base), (t.test, now)));
        }
    }
    out
}

/// The no-assertions findings on `added`, the tests of `files` that match none at the base ([`Matching::added`]): one
/// at each that is no benchmark ([`Test::is_benchmark`]) and holds no assertion, of its own or of one of its subtests:
/// a test named after it as [`Test::name`] says, starting within its lines. None in a file whose base its front end
/// could not read, whose tests all match none without the change adding them.
fn added_tests(files: &[ChangedFile], added: &[&Keyed]) -> Vec<Finding> {
    let mut out = vec![];
    for t in added {
        let file = &files[t.file];
        let (Some(now), Some(side)) = (file.now(), &file.after) else { continue };
        let base_read = file.before.as_ref().is_none_or(|b| b.source.is_ok());
        let named_after = |u: &Test| u.name.strip_prefix(&t.test.name).is_some_and(|rest| rest.starts_with('/'));
        let subtest = |u: &Test| named_after(u) && t.test.lines.holds(u.line);
        let asserts = |u: &Test| (std::ptr::eq(u, t.test) || subtest(u)) && !u.assertions.is_empty();
        if base_read && !t.test.is_benchmark && !now.tests.iter().any(asserts) {
            let message = format!(
                "`{}` holds no assertion the gate counts, so it may check only that the code it runs does not fail.",
                t.test.name
            );
            out.push(Finding::of(CHECK, "no-assertions", false, Some(&side.path), Some(t.test.line), message));
        }
    }
    out
}

/// The unreadable finding on `file` when a side of it is one its front end could not read as a whole and it is a test
/// file: among the tests by its path on a side, or, as `test_code` says, holding test code on a side it could read.
/// On the working tree's path where it has one, else the base's. None for any other file.
fn unreadable_test_file(file: &ChangedFile, test_code: bool) -> Option<Finding> {
    let sides = [&file.after, &file.before];
    let placed = sides.iter().filter_map(|s| s.as_ref()).any(|s| s.among_tests);
    if !(placed || test_code) {
        return None;
    }
    let why = sides.iter().filter_map(|s| s.as_ref()?.source.as_ref().err()).find(|e| e.line.is_none())?;
    let path = sides.iter().find_map(|s| s.as_ref().map(|s| &s.path));
    let message = format!("{}, so its tests were not checked.", why.why);
    Some(Finding::of(CHECK, "unreadable", true, path, None, message))
}

/// Whether `file` edits the code under test rather than its tests: the change adds, deletes or renames it, or adds a
/// line outside the working tree's [`SourceFile::test_lines`], or removes one outside the base's. Where its front end
/// could not read a side, every line of that side counts as code.
///
/// What else makes a file code, such as Rust's lying in a Cargo package, and which files the project places among its
/// tests whole, is the caller's to tell.
pub fn edits_code(file: &ChangedFile) -> bool {
    let (Some(before), Some(after)) = (&file.before, &file.after) else { return true };
    let outside =
        |source: Option<&SourceFile>, line: u32| source.is_none_or(|s| !s.test_lines.iter().any(|l| l.holds(line)));
    before.path != after.path
        || file.added.iter().any(|&n| outside(file.now(), n))
        || file.removed.iter().any(|&n| outside(file.base(), n))
}

/// A test on one side of a change, with what tells it from the others there.
struct Keyed<'a> {
    /// The index in the change's files of the file it is in.
    file: usize,
    test: &'a Test,
    /// How many tests of its file and side come before it under the same name, as two fns of one name under cfgs
    /// that never hold together can be, or a macro's: so each of them is a test of its own, the first matched with the
    /// first.
    namesake: usize,
}

/// What matches a test with its old self: its file, its name and its [`Keyed::namesake`].
type Key<'a> = (usize, &'a str, usize);

impl Keyed<'_> {
    fn key(&self) -> Key<'_> {
        (self.file, self.test.name.as_str(), self.namesake)
    }
}

/// The tests of `source`, the file at index `file` on one side, keyed; none for no source.
fn keyed(file: usize, source: Option<&SourceFile>) -> Vec<Keyed<'_>> {
    let mut seen: HashMap<&str, usize> = HashMap::new();
    let tests = source.map(|s| s.tests.as_slice()).unwrap_or_default();
    tests
        .iter()
        .map(|test| {
            let n = seen.entry(test.name.as_str()).or_default();
            *n += 1;
            Keyed { file, test, namesake: *n - 1 }
        })
        .collect()
}

/// How the tests of a change's files match their old selves, `before` and `after` as [`weakened_tests`] reads them.
struct Matching<'k, 't> {
    /// (at the base, in the working tree) for each test of one key on both sides, in the working tree's order.
    kept: Vec<(&'k Keyed<'t>, &'k Keyed<'t>)>,
    /// (at the base, in the working tree) for each test gone from its key whose body a test of a new key has, in any
    /// file: renamed or moved. Each test of a new key is the new self of one at most, the first of its body in turn.
    moved: Vec<(&'k Keyed<'t>, &'k Keyed<'t>)>,
    /// The tests of the base that match none: removed.
    removed: Vec<&'k Keyed<'t>>,
    /// The tests of the working tree that match none: added, in the working tree's order.
    added: Vec<&'k Keyed<'t>>,
}

impl<'k, 't> Matching<'k, 't> {
    /// The matching of `before`, the tests at the base, with `after`, those in the working tree.
    fn of(before: &'k [Keyed<'t>], after: &'k [Keyed<'t>]) -> Self {
        let at_base: HashMap<Key, &Keyed> = before.iter().map(|t| (t.key(), t)).collect();
        let now: HashSet<Key> = after.iter().map(Keyed::key).collect();
        let mut kept = vec![];
        // The tests of a new key, by body, in the working tree's order.
        let mut new: HashMap<&str, VecDeque<&Keyed>> = HashMap::new();
        for t in after {
            match at_base.get(&t.key()) {
                Some(was) => kept.push((*was, t)),
                None => new.entry(t.test.body.as_str()).or_default().push_back(t),
            }
        }
        let (mut moved, mut removed) = (vec![], vec![]);
        for t in before.iter().filter(|t| !now.contains(&t.key())) {
            match new.get_mut(t.test.body.as_str()).and_then(VecDeque::pop_front) {
                Some(again) => moved.push((t, again)),
                None => removed.push(t),
            }
        }
        let renamed: HashSet<*const Keyed> = moved.iter().map(|(_, again)| *again as *const Keyed).collect();
        let added = (after.iter())
            .filter(|t| !at_base.contains_key(&t.key()) && !renamed.contains(&(*t as *const Keyed)))
            .collect();
        Matching { kept, moved, removed, added }
    }
}

/// The weakenings in `files` whose code the change added a line to that a test it kept, renamed or moved already
/// carried at the base, as `matching` pairs them: each equal in kind and [`Weakening::code`] to one its old self
/// carried, each of those carrying one, after the weakenings whose lines the change all kept took theirs. A test carries those on its own
/// attributes or decorators, from its first line to that of its `fn` or `def`, and, when its body is the same as its
/// old self's, those in its body too; an edited body's are new, since a statement's `cfg` moved within it turns off
/// another statement.
fn carried_weakenings<'f>(files: &'f [ChangedFile], matching: &Matching) -> Vec<&'f Weakening> {
    let mut out = vec![];
    for (was, now) in matching.kept.iter().chain(&matching.moved) {
        let same_body = was.test.body == now.test.body;
        let on = |source: Option<&'f SourceFile>, test: &Test| {
            let lines = test.lines.first..=if same_body { test.lines.last } else { test.line };
            source.into_iter().flat_map(|s| &s.weakenings).filter(move |w| lines.contains(&w.lines.first))
        };
        let mut had: Vec<&Weakening> = on(files[was.file].base(), was.test).collect();
        let file = &files[now.file];
        let (added, kept): (Vec<&Weakening>, Vec<&Weakening>) =
            on(file.now(), now.test).partition(|w| first_added(file, w).is_some());
        for w in kept.into_iter().chain(added) {
            if let Some(k) = had.iter().position(|h| h.kind == w.kind && h.code == w.code) {
                had.swap_remove(k);
                if first_added(file, w).is_some() {
                    out.push(w);
                }
            }
        }
    }
    out
}

/// The removed-test findings on `removed`, tests of `files` at the base that match none in the working tree.
fn removed_tests(files: &[ChangedFile], removed: &[&Keyed]) -> Vec<Finding> {
    let mut by_file: BTreeMap<usize, Vec<&Keyed>> = BTreeMap::new();
    for t in removed {
        by_file.entry(t.file).or_default().push(t);
    }
    let mut out = vec![];
    for (k, gone) in by_file {
        let file = &files[k];
        let Some(base) = file.base() else { continue };
        let path = file.before.as_ref().map(|b| &b.path);
        if file.now().is_none() {
            let message = format!("deleted, with its {} tests: {}.", gone.len(), names(&gone));
            out.push(Finding::of(CHECK, "removed-test", false, path, None, message));
        } else {
            out.extend(removed_from(path, base, &gone));
        }
    }
    out
}

/// The removed-test findings on `removed`, tests of the file at `path` that the change keeps, whose base is `base`:
/// one for each test group whose tests are all removed, the outermost such group of each test, and one for each test
/// outside such a group.
fn removed_from(path: Option<&OsString>, base: &SourceFile, removed: &[&Keyed]) -> Vec<Finding> {
    let gone = |t: &Test| removed.iter().any(|r| std::ptr::eq(r.test, t));
    // The groups that hold a removed test and only removed ones, outermost first.
    let mut emptied: Vec<_> = base
        .test_groups
        .iter()
        .filter(|g| {
            removed.iter().any(|r| g.lines.holds(r.test.line))
                && base.tests.iter().filter(|t| g.lines.holds(t.line)).all(gone)
        })
        .collect();
    emptied.sort_by_key(|g| g.lines.first);
    let mut out = vec![];
    let mut reported = vec![];
    for t in removed {
        match emptied.iter().find(|g| g.lines.holds(t.test.line)) {
            None => {
                let message = format!("`{}` is gone; this was line {} at the base.", t.test.name, t.test.line);
                out.push(Finding::of(CHECK, "removed-test", false, path, Some(t.test.line), message));
            }
            Some(whole) if !reported.contains(&whole.line) => {
                reported.push(whole.line);
                let n = removed.iter().filter(|r| whole.lines.holds(r.test.line)).count();
                let message =
                    format!("`{}` and its {n} tests are gone; this was line {} at the base.", whole.name, whole.line);
                out.push(Finding::of(CHECK, "removed-test", false, path, Some(whole.line), message));
            }
            Some(_) => {}
        }
    }
    out
}

/// The first five of `tests`' names, quoted, and how many more there are.
fn names(tests: &[&Keyed]) -> String {
    const SHOWN: usize = 5;
    let shown: Vec<String> = tests.iter().take(SHOWN).map(|t| format!("`{}`", t.test.name)).collect();
    let more = tests.len().saturating_sub(SHOWN);
    shown.join(", ") + &if more > 0 { format!(" and {more} more") } else { String::new() }
}

/// The findings on a test the change kept, `was` at the base and `now` in the working tree, in the file at `path`:
/// fewer assertions than at the base, and, when `code_changed`, each assertion whose literals changed while its shape
/// stayed.
fn kept_test(path: Option<&OsString>, was: &Test, now: &Test, code_changed: bool) -> Vec<Finding> {
    let mut out = vec![];
    let (n, m) = (now.assertions.len(), was.assertions.len());
    if n < m {
        let message = format!("`{}` has {n} assertions, {m} at the base.", now.name);
        out.push(Finding::of(CHECK, "fewer-assertions", false, path, Some(now.line), message));
    }
    if code_changed {
        for (a, b) in changed_literals(&was.assertions, &now.assertions) {
            let message = format!(
                "`{}`: `{}` became `{}`, in a change that also edits the code under test.",
                now.name,
                first_line(&a.text),
                first_line(&b.text)
            );
            out.push(Finding::of(CHECK, "expected-value-changed", false, path, Some(b.line), message));
        }
    }
    out
}

/// The expected-value-changed findings on a test the change kept in the file at `path`, for the constants its
/// assertions name: `was` is the test and its file at the base, `now` those in the working tree. One for each constant
/// of the base that the test's assertions read on both sides ([`Assertion::reads`]) and that is now no constant of the
/// file, or one whose expression differs; at the first assertion now reading it.
fn changed_constants(path: Option<&OsString>, was: (&Test, &SourceFile), now: (&Test, &SourceFile)) -> Vec<Finding> {
    let constant = |file: &'_ SourceFile, name: &str| file.constants.iter().find(|c| c.name == name).cloned();
    let read_at_base = |name: &String| was.0.assertions.iter().any(|a| a.reads.contains(name));
    let mut out = vec![];
    let mut seen: Vec<&String> = vec![];
    for (assertion, name) in now.0.assertions.iter().flat_map(|a| a.reads.iter().map(move |name| (a, name))) {
        if seen.contains(&name) {
            continue;
        }
        seen.push(name);
        let Some(base) = constant(was.1, name).filter(|_| read_at_base(name)) else { continue };
        let (place, what) = match constant(now.1, name) {
            None => {
                let what = "is no longer a constant of the file that this check can read";
                (format!("line {} at the base", base.line), what)
            }
            Some(defined) if defined.expression != base.expression => (format!("line {}", defined.line), "changed"),
            Some(_) => continue,
        };
        let message = format!(
            "`{name}` ({place}), which `{}` names in its assertions, {what}, in a change that also edits the code \
             under test.",
            now.0.name
        );
        out.push(Finding::of(CHECK, "expected-value-changed", false, path, Some(assertion.line), message));
    }
    out
}

/// The findings on the [`model::Weakening`]s of `file` in the working tree that the change made: each whose code it
/// added a line to, at the first such line, but for those among `carried`, which [`carried_weakenings`] gives; and each
/// it made of lines it kept, as [`made_of_kept`] tells, at its first line.
fn added_weakenings(file: &ChangedFile, carried: &[&Weakening]) -> Vec<Finding> {
    let (Some(now), Some(side)) = (file.now(), &file.after) else { return vec![] };
    let added = (now.weakenings.iter())
        .filter(|w| !carried.iter().any(|c| std::ptr::eq(*c, *w)))
        .filter_map(|w| Some((w, first_added(file, w).or_else(|| made_of_kept(file, w))?)));
    added
        .map(|(w, line)| {
            let fails = !matches!(w.kind, WeakeningKind::PlatformOnly { .. });
            Finding::of(CHECK, w.kind.rule(), fails, Some(&side.path), Some(line), w.message.clone())
        })
        .collect()
}

/// The first line of `w`, a weakening of `file`'s working tree whose lines the change all kept, when the change made
/// it all the same: the base held no weakening of its code where those lines were, though they were test code there,
/// so what decided it lay outside them, as the statements of a Go `if err != nil` block the change emptied. One the
/// base held under another kind is no new one: a Go build constraint's kind turns on the other constraint lines, so
/// deleting one makes its kept neighbour `platform-only` where it was a `skip`. None for one the base held, where the
/// base could not be read, and in a file whose diff shows no line added or removed, whose kept lines cannot be told
/// from the others: one git diffs as binary, as a `-diff` file, though its text changed.
fn made_of_kept(file: &ChangedFile, w: &Weakening) -> Option<u32> {
    let base = file.base()?;
    if file.added.is_empty() && file.removed.is_empty() {
        return None;
    }
    let old = file.base_line(w.lines.first)?;
    let tested = base.test_lines.iter().any(|l| l.holds(old));
    let held = base.weakenings.iter().any(|b| b.lines.first == old && b.code == w.code);
    (tested && !held).then_some(w.lines.first)
}

/// The first line of `w`'s code, in `file`'s working tree, that the change added; None when it added none of them.
fn first_added(file: &ChangedFile, w: &Weakening) -> Option<u32> {
    file.added.range(w.lines.first..=w.lines.last).next().copied()
}

/// The (before, after) pairs of a test's assertions `was` and `now` that kept their shape but not their literals.
///
/// The two sides are first aligned in order, an assertion paired only with one of its own shape: of the alignments that
/// pair the most assertions, the one that pairs the most left whole. So every expected value of a sequence edited at
/// once is reported, even where the new values repeat old ones; an assertion added or removed, of any shape, leaves the
/// others paired with themselves; and where two alignments score the same, the earlier assertions are paired first, so
/// an edit beside an added assertion of its shape is reported against whichever of the two comes first.
///
/// Those the alignment leaves out are then paired whatever their order, as [`changed_out_of_order`] says, so that an
/// assertion moved past an edited one does not hide the edit. An assertion without literals takes no part: it has none
/// to change, and paired it could only keep others from being paired.
fn changed_literals<'a>(was: &'a [Assertion], now: &'a [Assertion]) -> Vec<(&'a Assertion, &'a Assertion)> {
    let with_literals =
        |side: &'a [Assertion]| -> Vec<&'a Assertion> { side.iter().filter(|a| !a.literals.is_empty()).collect() };
    let (was, now) = (with_literals(was), with_literals(now));
    let best = best_alignments(&was, &now);
    let mut out = vec![];
    // The assertions of each side the alignment pairs with none.
    let (mut was_left, mut now_left) = (vec![], vec![]);
    let (mut i, mut j) = (0, 0);
    while i < was.len() && j < now.len() {
        if paired_score(was[i], now[j], best[i + 1][j + 1]) == Some(best[i][j]) {
            if was[i].literals != now[j].literals {
                out.push((was[i], now[j]));
            }
            (i, j) = (i + 1, j + 1);
        } else if best[i][j] == best[i + 1][j] {
            was_left.push(was[i]);
            i += 1;
        } else {
            now_left.push(now[j]);
            j += 1;
        }
    }
    was_left.extend(&was[i..]);
    now_left.extend(&now[j..]);
    out.extend(changed_out_of_order(was_left, now_left));
    out
}

/// The (before, after) pairs of `was` with `now`, assertions whose order tells nothing, that kept their shape but not
/// their literals: each one left whole is taken for the same assertion moved, and the others of each shape are paired
/// in turn.
fn changed_out_of_order<'a>(
    mut was: Vec<&'a Assertion>,
    mut now: Vec<&'a Assertion>,
) -> Vec<(&'a Assertion, &'a Assertion)> {
    let mut take = |same: &dyn Fn(&Assertion) -> bool| now.iter().position(|b| same(b)).map(|k| now.remove(k));
    was.retain(|a| take(&|b| a.shape == b.shape && a.literals == b.literals).is_none());
    was.into_iter().filter_map(|a| Some((a, take(&|b| a.shape == b.shape)?))).collect()
}

/// The score of the best alignment, as [`changed_literals`] ranks them, of `was[i..]` with `now[j..]`, for every `i`
/// and `j` up to both lengths: (assertions paired, of those the ones left whole).
fn best_alignments(was: &[&Assertion], now: &[&Assertion]) -> Vec<Vec<(usize, usize)>> {
    let mut best = vec![vec![(0, 0); now.len() + 1]; was.len() + 1];
    for i in (0..was.len()).rev() {
        for j in (0..now.len()).rev() {
            let skipped = best[i + 1][j].max(best[i][j + 1]);
            best[i][j] = paired_score(was[i], now[j], best[i + 1][j + 1]).map_or(skipped, |p| p.max(skipped));
        }
    }
    best
}

/// The score, as [`best_alignments`] gives one, of an alignment that pairs `x` with `y` and then aligns what follows
/// them as well as `after` scores; None when their shapes differ, so that they cannot be paired.
fn paired_score(x: &Assertion, y: &Assertion, after: (usize, usize)) -> Option<(usize, usize)> {
    let (paired, whole) = after;
    (x.shape == y.shape).then_some((paired + 1, whole + usize::from(x.literals == y.literals)))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An assertion of `shape` holding the one literal `literal`, or none where that is empty.
    fn assertion(shape: &str, literal: &str) -> Assertion {
        Assertion {
            line: 1,
            text: format!("{shape} == {literal}"),
            shape: shape.into(),
            literals: if literal.is_empty() { vec![] } else { vec![literal.into()] },
            reads: vec![],
        }
    }

    /// The literals before and after of each pair [`changed_literals`] gives for a test's assertions, each side written
    /// as (shape, literal).
    fn changes(was: &[(&str, &str)], now: &[(&str, &str)]) -> Vec<(String, String)> {
        let side = |of: &[(&str, &str)]| of.iter().map(|(s, l)| assertion(s, l)).collect::<Vec<_>>();
        let (was, now) = (side(was), side(now));
        let pairs = changed_literals(&was, &now);
        pairs.iter().map(|(a, b)| (a.literals.concat(), b.literals.concat())).collect()
    }

    fn change(was: &str, now: &str) -> (String, String) {
        (was.into(), now.into())
    }

    #[test]
    fn an_assertion_moved_past_an_edited_one_of_another_shape_does_not_hide_the_edit() {
        assert_eq!(changes(&[("add", "3"), ("name", "k")], &[("name", "k"), ("add", "4")]), [change("3", "4")]);
        assert_eq!(changes(&[("name", "k"), ("add", "3")], &[("add", "4"), ("name", "k")]), [change("3", "4")]);
        let was = [("add", "3"), ("name", "k"), ("len", "1")];
        assert_eq!(changes(&was, &[("len", "2"), ("name", "k"), ("add", "4")]), [change("3", "4"), change("1", "2")]);
    }

    #[test]
    fn assertions_of_different_shapes_only_moved_are_unchanged() {
        assert_eq!(changes(&[("add", "3"), ("name", "k")], &[("name", "k"), ("add", "3")]), []);
        let was = [("add", "3"), ("name", "k"), ("add", "5"), ("len", "1")];
        assert_eq!(changes(&was, &[("len", "1"), ("add", "3"), ("add", "5"), ("name", "k")]), []);
    }

    #[test]
    fn an_assertion_moved_past_one_of_its_shape_and_one_of_another_is_unchanged() {
        let was = [("f", "1"), ("f", "2"), ("name", "k")];
        assert_eq!(changes(&was, &[("f", "2"), ("name", "k"), ("f", "1")]), []);
        let was = [("f", "1"), ("f", "2"), ("name", "k"), ("len", "1"), ("add", "3")];
        let now = [("name", "k"), ("len", "1"), ("add", "3"), ("f", "2"), ("f", "1")];
        assert_eq!(changes(&was, &now), [], "both moved, and swapped");
        let now = [("name", "k"), ("len", "1"), ("add", "3"), ("f", "2"), ("f", "4")];
        assert_eq!(changes(&was, &now), [change("1", "4")], "both moved, and one edited");
    }

    #[test]
    fn an_edited_value_is_found_though_an_assertion_added_later_holds_the_old_one() {
        let now = [("n", "2"), ("name", "k"), ("n", "1")];
        assert_eq!(changes(&[("n", "1"), ("name", "k")], &now), [change("1", "2")]);
    }

    #[test]
    fn assertions_of_one_shape_are_paired_in_order_leaving_the_most_whole() {
        let was = [("f", "1"), ("f", "2"), ("f", "3")];
        let raised = [("f", "2"), ("f", "3"), ("f", "4")];
        assert_eq!(changes(&was, &raised), [change("1", "2"), change("2", "3"), change("3", "4")]);
        assert_eq!(changes(&was, &[("f", "0"), ("f", "1"), ("f", "2"), ("f", "3")]), [], "one added");
        assert_eq!(changes(&was, &[("f", "1"), ("f", "3")]), [], "one removed");
        assert_eq!(changes(&was[..1], &[("f", "7"), ("f", "8")]), [change("1", "7")], "the first of a tie");
    }

    #[test]
    fn an_assertion_without_literals_changes_none() {
        assert_eq!(changes(&[("ok", ""), ("add", "3")], &[("add", "4"), ("ok", "")]), [change("3", "4")]);
    }
}
