//! The budget a check that runs a project's tools runs them within, surviving-mutants' `--mutation-budget`,
//! passes-at-base's `--base-run-budget` or misses-change's `--test-reach-budget`, and the time each language's run took
//! of it.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

use crate::copies::OnCopy;
use crate::process::KILL_WAIT;
use crate::report::Finding;
use crate::timings::BudgetSpent;

/// The longest a budget lasts, 100 years: a longer one, which gate.toml and the command line allow, would overflow the
/// clock's time.
const LONGEST: Duration = Duration::from_secs(100 * 365 * 24 * 60 * 60);

/// The time a check's tool runs may take: the check's whole budget, or a share of it.
#[derive(Clone)]
pub struct Budget {
    /// Its length in whole seconds, as findings name what a run was stopped at.
    seconds: u64,
    /// Its length, unrounded: from when it was made to when it runs out.
    length: Duration,
    /// When it runs out, less `excused`.
    deadline: Instant,
    /// The time [`Budget::restart_now`] has excused from the check's budget, shared by it and every share made of it,
    /// which all run out that much later.
    excused: Rc<Cell<Duration>>,
}

impl Budget {
    /// A budget of `seconds` that starts now.
    pub fn starting_now(seconds: u64) -> Budget {
        Budget::ending_after(seconds, Duration::from_secs(seconds))
    }

    /// A budget of `seconds`, as findings name it, that runs out `after` from now, or [`LONGEST`] if that is sooner.
    fn ending_after(seconds: u64, after: Duration) -> Budget {
        let length = after.min(LONGEST);
        Budget { seconds, length, deadline: Instant::now() + length, excused: Rc::default() }
    }

    /// A budget of `seconds`, as findings name it, that runs out `after` from now, which need not be `seconds`: a
    /// test's budget that is spent already, or that ends just past a run's stop.
    #[cfg(test)]
    pub fn ending_in(seconds: u64, after: Duration) -> Budget {
        Budget::ending_after(seconds, after)
    }

    /// Its length in whole seconds, as findings name what a run was stopped at: the check's budget, or a share of it.
    pub fn seconds(&self) -> u64 {
        self.seconds
    }

    /// The time left of it from now; zero once it has run out.
    pub fn left(&self) -> Duration {
        self.end().saturating_duration_since(Instant::now())
    }

    /// When it runs out.
    fn end(&self) -> Instant {
        self.deadline + self.excused.get()
    }

    /// Has the whole of it, its unrounded length, start again now, and the budget it is a share of, with every other
    /// share of that, run out later by as much. So the time since it began counts against none of them, and a share
    /// made of them afterwards is what it would have been had that time not passed. For a test-only seam
    /// (surviving_mutants::python's `MUTMUT_BUDGET_AT_START_VARIABLE`): the gate's users have their budgets count from
    /// the check's start.
    pub fn restart_now(&self) {
        let later = (Instant::now() + self.length).saturating_duration_since(self.end());
        self.excused.set(self.excused.get() + later);
    }

    /// One of `parts` equal shares of what is left of this budget from now: a deadline that share from now, and its
    /// length in whole seconds, rounded. `parts` of 0 is taken as 1.
    pub fn share(&self, parts: u32) -> Budget {
        // One reading of the clock, so that the share ends by this budget's deadline.
        let now = Instant::now();
        let share = self.end().saturating_duration_since(now) / parts.max(1);
        Budget {
            seconds: share.as_secs_f64().round() as u64,
            length: share,
            deadline: now + share - self.excused.get(),
            excused: Rc::clone(&self.excused),
        }
    }

    /// The timeout to give a run that is stopped softly with `grace` (process::Extras::soft_stop), so that it ends by
    /// the deadline, its stop and the wait for what it printed (process::KILL_WAIT) included; None when no time is
    /// left for it.
    pub fn before_soft_stop(&self, grace: Duration) -> Option<Duration> {
        self.end().checked_duration_since(Instant::now() + grace + KILL_WAIT).filter(|left| !left.is_zero())
    }
}

/// The time each language's run of a budgeted check took, as [`LanguageTimes::timing`] records it, until
/// [`LanguageTimes::spent`] gives them as the check's [`BudgetSpent`].
#[derive(Default)]
pub struct LanguageTimes(RefCell<BTreeMap<&'static str, Duration>>);

impl LanguageTimes {
    /// `run`, as it is, but recording the time it takes as `language`'s, a lowercase name such as "python".
    pub fn timing<'a>(&'a self, language: &'static str, run: OnCopy<'a>) -> OnCopy<'a> {
        Box::new(move |copy| {
            let start = Instant::now();
            let found = run(copy);
            self.0.borrow_mut().insert(language, start.elapsed());
            found
        })
    }

    /// What the check spent of `budget`, the whole of it as the check began, with the times recorded so far;
    /// `findings` are the check's, each rule its own, without the check's name. Whether the budget was reached is
    /// whether one of them is a [`BUDGET_REACHED`] finding, as quality.json's schema defines it.
    pub fn spent(self, budget: &Budget, findings: &[Finding]) -> BudgetSpent {
        let reached = findings.iter().any(|f| f.rule == BUDGET_REACHED);
        BudgetSpent { seconds: budget.seconds, reached, languages: self.0.into_inner() }
    }
}

/// The rule of a budgeted check's finding that its budget, or a language's share of it, stopped a run or left one
/// unstarted. Nearly every such stop raises one; a stopped run that left what cannot be read as findings, such as a
/// failed baseline or results its tool cannot list, may raise a `not-run` finding alone in its place.
pub const BUDGET_REACHED: &str = "budget-reached";

/// What one run of a check's tool on one project, a Cargo workspace or target, a Go module or package, or a group of
/// Python tests, came to within its budget.
#[derive(Debug, PartialEq)]
pub enum Turn {
    /// The run ended, or was not made for a reason of its own: its findings, in no order.
    Finished(Vec<Finding>),
    /// The budget stopped the run, or left too little time to start it: its findings, in no order, nearly always with
    /// a [`BUDGET_REACHED`] one. No later project's run has time left.
    Stopped(Vec<Finding>),
}

/// The findings of running each of `projects` in turn by `run`, until one run is [`Turn::Stopped`]: those of every
/// run made, the stopped one's included, then `unreached(project)` for each project after it, which is not run, in
/// their order. A check's run on one project decides for itself whether there is time to start it.
pub fn run_in_turn<P>(
    projects: impl IntoIterator<Item = P>,
    mut run: impl FnMut(P) -> Turn,
    unreached: impl FnMut(P) -> Finding,
) -> Vec<Finding> {
    let mut projects = projects.into_iter();
    let mut out = vec![];
    for project in projects.by_ref() {
        match run(project) {
            Turn::Finished(found) => out.extend(found),
            Turn::Stopped(found) => {
                out.extend(found);
                break;
            }
        }
    }
    out.extend(projects.map(unreached));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::copies::{finding, ScratchCopy};

    /// The projects `run_in_turn` ran, by name, and its findings, each project's run giving a finding of rule "ran"
    /// named by it, stopped on the project named `stop_at`; an unreached project gives one of rule "unreached".
    fn turns(projects: &[&str], stop_at: &str) -> (Vec<String>, Vec<(String, String)>) {
        let mut ran = vec![];
        let found = run_in_turn(
            projects.iter(),
            |p| {
                ran.push(p.to_string());
                let found = vec![finding(None, None, "ran", p.to_string())];
                if *p == stop_at {
                    Turn::Stopped(found)
                } else {
                    Turn::Finished(found)
                }
            },
            |p| finding(None, None, "unreached", p.to_string()),
        );
        (ran, found.into_iter().map(|f| (f.rule, f.message)).collect())
    }

    fn pairs(of: &[(&str, &str)]) -> Vec<(String, String)> {
        of.iter().map(|(rule, name)| (rule.to_string(), name.to_string())).collect()
    }

    #[test]
    fn every_project_runs_when_none_is_stopped() {
        let (ran, found) = turns(&["a", "b", "c"], "");
        assert_eq!(ran, ["a", "b", "c"]);
        assert_eq!(found, pairs(&[("ran", "a"), ("ran", "b"), ("ran", "c")]));
    }

    #[test]
    fn the_projects_after_a_stopped_run_are_unreached_and_not_run() {
        let (ran, found) = turns(&["a", "b", "c", "d"], "b");
        assert_eq!(ran, ["a", "b"]);
        assert_eq!(found, pairs(&[("ran", "a"), ("ran", "b"), ("unreached", "c"), ("unreached", "d")]));
    }

    #[test]
    fn a_stop_on_the_last_project_leaves_none_unreached() {
        let (ran, found) = turns(&["a", "b"], "b");
        assert_eq!(ran, ["a", "b"]);
        assert_eq!(found, pairs(&[("ran", "a"), ("ran", "b")]));
    }

    #[test]
    fn no_projects_give_no_findings() {
        assert_eq!(turns(&[], "a"), (vec![], vec![]));
    }

    #[test]
    fn a_budget_is_reached_when_a_finding_says_so_and_each_run_is_timed_as_its_language_s() {
        let times = LanguageTimes::default();
        let copy = ScratchCopy { tree: "/nonexistent".into(), scratch: "/nonexistent".into() };
        let found = times.timing("go", Box::new(|_| vec![]))(&copy);
        assert!(found.is_empty());
        let stopped = [finding(None, None, BUDGET_REACHED, "m".into())];
        let spent = times.spent(&Budget::starting_now(60), &stopped);
        assert!(spent.reached);
        assert_eq!(spent.languages.keys().collect::<Vec<_>>(), [&"go"]);
        let others = [finding(None, None, "not-run", "m".into())];
        assert!(!LanguageTimes::default().spent(&Budget::starting_now(0), &others).reached);
    }

    #[test]
    fn a_share_of_a_budget_names_its_own_seconds() {
        let budget = Budget::ending_in(300, Duration::from_secs(300));
        let third = budget.share(3);
        assert_eq!(third.seconds(), 100);
        assert!(third.left() <= Duration::from_secs(100));
        assert_eq!(budget.share(0).seconds(), 300);
        let spent = Budget::ending_in(300, Duration::ZERO);
        assert_eq!(spent.share(2).seconds(), 0);
    }

    #[test]
    fn a_restarted_budget_has_its_whole_length_and_moves_the_budget_it_is_a_share_of() {
        // Every bound below comes from Instants read around the step it bounds, so a pause on a loaded host widens it
        // rather than failing the test.
        //
        // A budget runs for its length, not its seconds, which only name it: one named 0 seconds, as a third of a
        // 1-second budget is once rounded, gets its second again when restarted after running out (cross-review 91 F2).
        let named_none = Budget::ending_in(0, Duration::from_secs(1));
        std::thread::sleep(Duration::from_millis(1100));
        assert!(named_none.left().is_zero());
        let restarted = Instant::now();
        named_none.restart_now();
        let left = named_none.left();
        let read = Instant::now();
        assert!(left <= Duration::from_secs(1) && left + (read - restarted) >= Duration::from_secs(1), "{left:?}");

        // A share restarted twice, each time after `passed`, moves the budget it is a share of by all the time since
        // the share was made, no more: what the budget leaves the shares after it loses none of that time.
        let passed = Duration::from_millis(200);
        let made = Instant::now();
        let budget = Budget::ending_in(300, Duration::from_secs(300));
        let third = budget.share(3);
        let shared = Instant::now();
        let length = (Duration::from_secs(300) - (shared - made)) / 3;
        for restarts in 1..=2 {
            std::thread::sleep(passed);
            let restarted = Instant::now();
            third.restart_now();
            let (third_left, budget_left) = (third.left(), budget.left());
            let read = Instant::now();
            assert!(third_left <= Duration::from_secs(100), "{third_left:?}");
            assert!(third_left + (read - restarted) >= length, "{third_left:?}");
            // The budget's end moved by the time from the share's making to this restart, at least `restarts` times
            // `passed`, so it has 300 seconds left again: no more than that, give or take how far the clock moved
            // across the Instants around its making and around this restart.
            let floor = Duration::from_secs(300) + passed * restarts;
            assert!(budget_left + (read - made) >= floor, "restart {restarts}: {budget_left:?}");
            let ceiling = Duration::from_secs(300) + (shared - made) + (read - restarted);
            assert!(budget_left <= ceiling, "restart {restarts}: {budget_left:?}");
        }
    }

    #[test]
    fn the_time_left_is_zero_once_the_budget_has_run_out() {
        assert_eq!(Budget::ending_in(5, Duration::ZERO).left(), Duration::ZERO);
        let left = Budget::ending_in(5, Duration::from_secs(5)).left();
        assert!(Duration::from_secs(4) < left && left <= Duration::from_secs(5), "{left:?}");
    }

    #[test]
    fn a_soft_stopped_run_gets_the_time_before_its_stop() {
        let grace = Duration::from_secs(10);
        let ending_in = |after: Duration| Budget::ending_in(0, after);
        assert_eq!(ending_in(grace + KILL_WAIT - Duration::from_secs(1)).before_soft_stop(grace), None);
        assert_eq!(ending_in(Duration::ZERO).before_soft_stop(grace), None);
        let left = ending_in(grace + KILL_WAIT + Duration::from_secs(20)).before_soft_stop(grace).unwrap();
        assert!(Duration::from_secs(19) < left && left <= Duration::from_secs(20), "{left:?}");
    }

    #[test]
    fn a_budget_past_what_the_clock_can_count_is_one_that_does_not_run_out() {
        let budget = Budget::starting_now(u64::MAX);
        assert_eq!(budget.seconds(), u64::MAX);
        budget.restart_now();
        assert!(budget.left() > Duration::from_secs(1 << 30));
        assert!(budget.share(2).left() > Duration::from_secs(1 << 30));
    }
}
