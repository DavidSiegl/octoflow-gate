//! How long the gate took over one change, step by step, for quality.json's `timings`: numbers for a program that
//! measures the gate, such as which check a budget should go to. They differ on every run, so the quality file leaves
//! them out, but for the checks a failed gate skipped (docs/quality-gate.md, "The report as a contract").

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use serde::{Serialize, Serializer};

/// The time the whole judgement took and each step of it.
#[derive(Clone, Debug, Default, Serialize)]
pub struct Timings {
    /// From the start of the judgement to its report, every step included, and the work between them: reading the
    /// change, its sources and its coverage.
    #[serde(serialize_with = "seconds")]
    pub seconds: Duration,
    /// Each step the gate ran, in the order it ran them. Not listed, as they did not run: a linter with no file to
    /// read, the `[[test]]` commands that `--tests` or `--coverage` replace, never-ran and slow-tests when no JUnit
    /// report was read or a command's tests could not be judged, and advisories and licenses unless gate.toml turns
    /// them on. The checks a failed gate skipped are in [`Timings::skipped`] instead. Nor is the check of lock files
    /// left out of step (lock_files::stale_lock_files), whose stale lock files are failed conditions rather than
    /// findings: its time counts in [`Timings::seconds`] alone.
    pub steps: Vec<Step>,
    /// The checks the gate skipped for having failed already; None when it ran them. The quality file gives this too,
    /// alone of the timings.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub skipped: Option<Skipped>,
}

/// Checks the gate would have run on the change, and did not.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Skipped {
    /// Their names, as findings name them, in the order they would have run.
    pub checks: Vec<String>,
    /// Why, as the quality file writes it after naming the checks and a colon (report::QualityReport::markdown): the
    /// rest of that sentence, begun in lower case, and any sentence after it, each with its full stop.
    pub reason: String,
}

/// One step of the judgement.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Step {
    /// What ran: a test command, a linter or a check.
    kind: StepKind,
    /// The test command's name in gate.toml, the linter's or the check's, as findings name them.
    pub name: String,
    /// How long it ran. A check's time runs from the end of the check before it, so it holds the work between
    /// them, such as naming its findings (judge::judge_checks).
    #[serde(serialize_with = "seconds")]
    seconds: Duration,
    /// How many findings a linter or a check raised: all of a linter's, not only those on lines the change added
    /// that the report lists. None for a test command.
    #[serde(skip_serializing_if = "Option::is_none")]
    findings: Option<usize>,
    /// What a budgeted check did with its budget; None for any other step.
    #[serde(skip_serializing_if = "Option::is_none")]
    budget: Option<BudgetSpent>,
}

impl Step {
    /// The run of the `[[test]]` command `name`, which took `seconds`.
    pub fn test(name: &str, seconds: Duration) -> Step {
        Step { kind: StepKind::Test, name: name.into(), seconds, findings: None, budget: None }
    }

    /// The run of the linter `name`, which took `seconds` and raised `findings`.
    pub fn linter(name: &str, seconds: Duration, findings: usize) -> Step {
        Step { kind: StepKind::Linter, name: name.into(), seconds, findings: Some(findings), budget: None }
    }

    /// The check `name`, which took `seconds`, raised `findings` and, if it has a budget, spent it as `budget` says.
    pub fn check(name: &str, seconds: Duration, findings: usize, budget: Option<BudgetSpent>) -> Step {
        Step { kind: StepKind::Check, name: name.into(), seconds, findings: Some(findings), budget }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
enum StepKind {
    /// One of gate.toml's `[[test]]` commands.
    Test,
    /// One of the linters (linters::LINTERS).
    Linter,
    /// A check beside the linters.
    Check,
}

/// How a check with a budget, surviving-mutants, passes-at-base or misses-change, spent it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct BudgetSpent {
    /// The budget given, in whole seconds, as `--mutation-budget`, `--base-run-budget` or `--test-reach-budget`, or
    /// gate.toml, gave it.
    pub seconds: u64,
    /// Whether the check raised a `budget-reached` finding, as nearly every stop by the budget, or by a language's
    /// share of it, does (budget::BUDGET_REACHED describes the exceptions).
    pub reached: bool,
    /// For each language whose run the check made, by lowercase name ("python", "rust", "go"), the time that run took
    /// on the check's copy of the tree. Making the copy, and what readies a run before it, count in the step's seconds
    /// alone.
    #[serde(serialize_with = "each_in_seconds")]
    pub languages: BTreeMap<&'static str, Duration>,
}

/// A clock for steps run one after another: each lap is the time since the one before, or since it started.
pub struct Laps(Instant);

impl Laps {
    /// A clock whose first lap starts now.
    pub fn start() -> Laps {
        Laps(Instant::now())
    }

    /// The time since the last lap ended, or since the start; the next lap begins now.
    pub fn lap(&mut self) -> Duration {
        let now = Instant::now();
        let took = now - self.0;
        self.0 = now;
        took
    }
}

/// A duration as quality.json writes it: seconds, to the millisecond.
fn seconds<S: Serializer>(d: &Duration, s: S) -> Result<S::Ok, S::Error> {
    s.serialize_f64(in_seconds(*d))
}

fn each_in_seconds<S: Serializer>(times: &BTreeMap<&'static str, Duration>, s: S) -> Result<S::Ok, S::Error> {
    s.collect_map(times.iter().map(|(name, d)| (name, in_seconds(*d))))
}

fn in_seconds(d: Duration) -> f64 {
    d.as_millis() as f64 / 1000.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations_are_written_in_seconds_to_the_millisecond() {
        let languages = [("rust", Duration::from_micros(1_234_567))].into();
        let budget = BudgetSpent { seconds: 3, reached: false, languages };
        let step = Step::check("passes-at-base", Duration::from_millis(2500), 0, Some(budget));
        assert_eq!(
            serde_json::to_string(&step).unwrap(),
            concat!(
                r#"{"kind":"check","name":"passes-at-base","seconds":2.5,"findings":0,"#,
                r#""budget":{"seconds":3,"reached":false,"languages":{"rust":1.234}}}"#
            )
        );
        let test = Step::test("rust", Duration::from_millis(2500));
        assert_eq!(serde_json::to_string(&test).unwrap(), r#"{"kind":"test","name":"rust","seconds":2.5}"#);
    }
}
