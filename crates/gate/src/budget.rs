//! The budget a check that runs a project's tools runs them within, surviving-mutants' `--mutation-budget` or
//! passes-at-base's `--base-run-budget`, and the time each language's run took of it.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use crate::copies::OnCopy;
use crate::process::KILL_WAIT;
use crate::report::Finding;
use crate::timings::BudgetSpent;

/// The time a check's tool runs may take: the check's whole budget, or a share of it.
#[derive(Clone)]
pub struct Budget {
    /// Its length in whole seconds, as findings name what a run was stopped at.
    seconds: u64,
    /// When it runs out.
    deadline: Instant,
}

impl Budget {
    /// A budget of `seconds` that starts now.
    pub fn starting_now(seconds: u64) -> Budget {
        Budget { seconds, deadline: Instant::now() + Duration::from_secs(seconds) }
    }

    /// A budget of `seconds`, as findings name it, that runs out `after` from now, which need not be `seconds`: a
    /// test's budget that is spent already, or that ends just past a run's stop.
    #[cfg(test)]
    pub fn ending_in(seconds: u64, after: Duration) -> Budget {
        Budget { seconds, deadline: Instant::now() + after }
    }

    /// Its length in whole seconds, as findings name what a run was stopped at: the check's budget, or a share of it.
    pub fn seconds(&self) -> u64 {
        self.seconds
    }

    /// The time left of it from now; zero once it has run out.
    pub fn left(&self) -> Duration {
        self.deadline.saturating_duration_since(Instant::now())
    }

    /// One of `parts` equal shares of what is left of this budget from now: a deadline that share from now, and its
    /// length in whole seconds, rounded. `parts` of 0 is taken as 1.
    pub fn share(&self, parts: u32) -> Budget {
        let share = self.left() / parts.max(1);
        Budget { seconds: share.as_secs_f64().round() as u64, deadline: Instant::now() + share }
    }

    /// The timeout to give a run that is stopped softly with `grace` (process::Extras::soft_stop), so that it ends by
    /// the deadline, its stop and the wait for what it printed (process::KILL_WAIT) included; None when no time is
    /// left for it.
    pub fn before_soft_stop(&self, grace: Duration) -> Option<Duration> {
        self.deadline.checked_duration_since(Instant::now() + grace + KILL_WAIT).filter(|left| !left.is_zero())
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::copies::{finding, ScratchCopy};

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
}
