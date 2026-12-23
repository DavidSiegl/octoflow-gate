//! The change's metrics, quality.json's `metrics`: numbers that say how much better or worse a change left the code,
//! so that whoever answers the quality file round after round sees a rewrite help before it crosses a limit, and a
//! series of reports shows how changes trend. They judge nothing: the verdict is the same without them, and the
//! quality file leaves them out (docs/quality-gate.md, "The change's metrics").

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;

use checks::complexity::Sums;
use checks::ChangedFile;
use serde::{Serialize, Serializer};

use crate::changed_tests::changed_tests;
use crate::diff::line_counts;
use crate::sources::Sources;

/// The change's metrics, each group as quality.json's schema describes it.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Metrics {
    /// The cognitive complexity of the functions the change adds, edits or deletes, on each side
    /// (parser_checks::complexity_sums).
    #[serde(serialize_with = "complexity")]
    pub complexity: Sums,
    /// What each mutation tool made of the mutants of the changed functions of its language, by the language's
    /// lowercase name ("python", "rust", "go"). A language has an entry when its tool ran and its results were read,
    /// or when the budget kept a run from starting or lost its results, which [`MutantCounts::cut_short`] counts; none
    /// when it had nothing to mutate, made no mutant, or its run failed, or when the gate skipped surviving-mutants
    /// (timings::Timings::skipped).
    pub mutation: BTreeMap<&'static str, MutantCounts>,
    /// How large the change is.
    pub size: Size,
    /// How much of what the change adds repeats code, as the duplicated-blocks check finds it.
    pub duplication: Duplication,
}

/// What a mutation tool made of the mutants of a change's functions in one language, over each of its runs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MutantCounts {
    /// The mutants its tests caught, a timed-out one's included.
    pub killed: usize,
    /// The mutants its tests tried and did not catch.
    pub survived: usize,
    /// The mutants on code no test runs, which the tool does not try: mutmut's `no tests`, gremlins' `NOT COVERED`.
    pub untested: usize,
    /// True when the budget stopped a run of the tool, or left too little time to start one.
    pub budget_reached: bool,
    /// The mutants the tool made and did not try: those the budget kept it from trying and, for mutmut, those it
    /// skipped or its type check refused; None where that is not known: the tool does not say how many it would have
    /// made (gremlins never does), or a run it was kept from was never started.
    pub untried: Option<usize>,
}

impl MutantCounts {
    /// The counts of a run the budget kept from starting, or whose results its stop lost: how many mutants it left
    /// untried is not known.
    pub fn cut_short() -> MutantCounts {
        MutantCounts { budget_reached: true, untried: None, ..MutantCounts::default() }
    }

    /// The share of the mutants tried that the tests killed, killed / (killed + survived); None when none was tried,
    /// which is not 0: an untried function's tests are not shown to be weak.
    pub fn score(&self) -> Option<f64> {
        let tried = self.killed + self.survived;
        (tried > 0).then(|| self.killed as f64 / tried as f64)
    }

    /// These counts and `more`, another run's of the same language, as one: the budget reached when it was in
    /// either, and the mutants left untried known only when known in both.
    pub fn add(&mut self, more: MutantCounts) {
        self.killed += more.killed;
        self.survived += more.survived;
        self.untested += more.untested;
        self.budget_reached |= more.budget_reached;
        self.untried = self.untried.zip(more.untried).map(|(a, b)| a + b);
    }
}

impl Serialize for MutantCounts {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct Shown {
            killed: usize,
            survived: usize,
            untested: usize,
            budget_reached: bool,
            untried: Option<usize>,
            score: Option<f64>,
        }
        let MutantCounts { killed, survived, untested, budget_reached, untried } = *self;
        Shown { killed, survived, untested, budget_reached, untried, score: self.score() }.serialize(serializer)
    }
}

/// How large the change is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Size {
    /// The lines the change adds, as `git diff --numstat` from the base counts them over the files the gate sees, a
    /// file it neither tracks nor ignores counted as added: binary files count none, but a source file git diffs as
    /// binary counts its lines (diff::change_diff).
    pub lines_added: usize,
    /// The lines the change removes, counted as [`Size::lines_added`] counts those it adds.
    pub lines_removed: usize,
    /// The files the change adds, edits, renames or deletes.
    pub files: usize,
    /// Those of [`Size::files`] whose front end places either side among the tests, or that gate.toml's
    /// `test-files.support` names.
    pub test_files: usize,
    /// The tests, as their front ends tell them, that the change adds, as changed_tests::changed_tests finds them: a
    /// test is added when its file's base holds no test of its name.
    pub tests_added: usize,
    /// The tests the change edits, found as [`Size::tests_added`] says, that its file's base already holds.
    pub tests_edited: usize,
}

impl Size {
    /// The size of the change `sources` reads.
    pub fn of(sources: &Sources) -> Size {
        let change = sources.change;
        let (lines_added, lines_removed) = line_counts(&change.diff);
        let languages = [&sources.python.files, &sources.rust.files, &sources.go.files];
        let among_tests: BTreeSet<&OsStr> = (languages.iter().flat_map(|files| files.iter()))
            .flat_map(|f| [&f.before, &f.after])
            .filter_map(|side| side.as_ref().filter(|s| s.among_tests).map(|s| s.path.as_os_str()))
            .collect();
        let support = &change.settings.test_support;
        let is_test = |path: &OsStr| among_tests.contains(path) || support.matches(path);
        let test_files = (change.files.iter())
            .filter(|f| [&f.before, &f.after].into_iter().flatten().any(|path| is_test(path)))
            .count();
        let (mut tests_added, mut tests_edited) = (0, 0);
        for files in languages {
            let (added, edited) = changed_test_counts(sources, files);
            tests_added += added;
            tests_edited += edited;
        }
        Size { lines_added, lines_removed, files: change.files.len(), test_files, tests_added, tests_edited }
    }
}

/// How many of the tests of `files`, one language's files of `sources`' change, the change adds and how many it
/// edits, as [`Size`] counts them.
fn changed_test_counts(sources: &Sources, files: &[ChangedFile]) -> (usize, usize) {
    let (tests, _) = changed_tests(sources.change, files, |_| true);
    let at_base = |path: &OsStr, name: &str| {
        let file = files.iter().find(|f| f.after.as_ref().is_some_and(|a| a.path == path));
        let base = file.and_then(|f| f.before.as_ref()).and_then(|b| b.source.as_ref().ok());
        base.is_some_and(|source| source.tests.iter().any(|t| t.name == name))
    };
    let edited = tests.iter().filter(|t| at_base(&t.path, &t.name)).count();
    (tests.len() - edited, edited)
}

/// The change's duplication, as the duplicated-blocks check finds it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Duplication {
    /// The lines the change adds that hold a block of code the tree already held, or that the change adds twice, as
    /// duplicates::Copied::lines counts them.
    pub lines: usize,
}

/// `sums` as quality.json's `metrics.complexity` gives them.
fn complexity<S: Serializer>(sums: &Sums, serializer: S) -> Result<S::Ok, S::Error> {
    #[derive(Serialize)]
    struct Shown {
        base: u32,
        working_tree: u32,
        functions: usize,
    }
    Shown { base: sums.base, working_tree: sums.now, functions: sums.functions }.serialize(serializer)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_score_is_the_share_killed_of_those_tried_and_none_without_any() {
        let counts = MutantCounts { killed: 3, survived: 1, untested: 5, ..Default::default() };
        assert_eq!(counts.score(), Some(0.75));
        assert_eq!(MutantCounts { untested: 2, ..Default::default() }.score(), None);
    }

    #[test]
    fn counts_added_keep_untried_only_where_both_know_it() {
        let mut counts = MutantCounts { killed: 1, survived: 2, untested: 3, untried: Some(0), ..Default::default() };
        counts.add(MutantCounts { killed: 1, untried: Some(4), budget_reached: true, ..Default::default() });
        assert_eq!(
            counts,
            MutantCounts { killed: 2, survived: 2, untested: 3, budget_reached: true, untried: Some(4) }
        );
        counts.add(MutantCounts::cut_short());
        assert_eq!((counts.untried, counts.budget_reached), (None, true));
    }

    #[test]
    fn the_metrics_serialize_as_the_schema_names_them() {
        let metrics = Metrics {
            complexity: Sums { base: 13, now: 8, functions: 4 },
            mutation: [("python", MutantCounts { killed: 1, survived: 1, ..Default::default() })].into(),
            size: Size { lines_added: 1, ..Default::default() },
            duplication: Duplication { lines: 2 },
        };
        let json = serde_json::to_value(&metrics).unwrap();
        assert_eq!(json["complexity"], serde_json::json!({"base": 13, "working_tree": 8, "functions": 4}));
        assert_eq!(
            json["mutation"]["python"],
            serde_json::json!({"killed": 1, "survived": 1, "untested": 0, "budget_reached": false, "untried": null,
                               "score": 0.5})
        );
        assert_eq!(json["duplication"], serde_json::json!({"lines": 2}));
        assert_eq!(json["size"]["lines_added"], 1);
    }
}
