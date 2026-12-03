//! The slow-tests check: the tests a change adds or edits that the JUnit reports the gate read show running longer
//! than gate.toml's `budgets.changed-test` allows. Every later run pays for such a test, the gate's own reruns of it
//! among them.

use crate::changed_cases::ChangedCases;
use crate::copies::sort_by_place;
use crate::report::Finding;

/// The slow-tests check's findings on the tests a change adds or edits, as `changed` matches them to the cases of the
/// JUnit reports the gate read (changed_cases::changed_cases); by path and line. One, a "warning" of the rule
/// `slow-tests`, at each test whose longest case ran for more than `limit` seconds, rounded to hundredths, naming
/// that time. A test is judged by its longest case, not their sum: a Go test's case already holds its subtests' time,
/// and each parameter set of a pytest test is a test of its own to pytest. A case whose report gives no time counts
/// for none, and a test whose cases may be another's too (changed_cases::TestCases::shared) is not judged: the time
/// could be a namesake's.
pub fn slow_tests(changed: &ChangedCases, limit: u64) -> Vec<Finding> {
    let mut out = vec![];
    for t in changed.python.iter().chain(&changed.rust).chain(&changed.go).filter(|t| !t.shared) {
        let Some(longest) = t.cases.iter().filter_map(|case| case.time).max() else { continue };
        let seconds = (longest.as_secs_f64() * 100.0).round() / 100.0;
        if seconds <= limit as f64 {
            continue;
        }
        let message = format!(
            "`{}` ran for {seconds} seconds, over the {limit} seconds a test the change adds or edits may take \
             (gate.toml's `budgets.changed-test`), which every later run of it pays.",
            t.test.name
        );
        let (path, line) = (Some(t.test.path.clone()), Some(t.test.line));
        out.push(Finding { path, line, severity: "warning".into(), rule: "slow-tests".into(), message });
    }
    sort_by_place(&mut out);
    out
}
