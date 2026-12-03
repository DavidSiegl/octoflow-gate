//! The slow-tests check: the tests a change adds or edits that the JUnit reports the gate read show running longer
//! than gate.toml's `budgets.changed-test` allows. Every later run pays for such a test, the gate's own reruns of it
//! among them.

use crate::changed_cases::changed_cases;
use crate::copies::sort_by_place;
use crate::junit::Case;
use crate::report::Finding;
use crate::sources::Sources;

/// The slow-tests check's findings on the tests `sources` adds or edits, as changed_cases::changed_cases matches them
/// to `cases`, every case of the JUnit reports the gate read; by path and line. One, a "warning" of the rule
/// `slow-tests`, at each test whose longest case ran for more seconds than its settings' `changed_test_budget`,
/// naming that time. A test is judged by its longest case, not their sum: a Go test's case already holds its
/// subtests' time, and each parameter set of a pytest test is a test of its own to pytest. A case whose report gives
/// no time counts for none.
pub fn slow_tests(sources: &Sources, cases: &[Case]) -> Vec<Finding> {
    let changed = changed_cases(sources, cases);
    let limit = sources.change.settings.changed_test_budget;
    let mut out = vec![];
    for t in changed.python.iter().chain(&changed.rust).chain(&changed.go) {
        let Some(longest) = t.cases.iter().filter_map(|case| case.time).max() else { continue };
        if longest.as_secs_f64() <= limit as f64 {
            continue;
        }
        let seconds = (longest.as_secs_f64() * 100.0).round() / 100.0;
        let name = &t.test.name;
        let message = format!(
            "`{name}` ran for {seconds} seconds, over the {limit} seconds a test the change adds or edits may take \
             (gate.toml's `budgets.changed-test`), which every later run of it pays."
        );
        let path = Some(t.test.path.clone());
        out.push(Finding { path, line: Some(t.test.line), severity: "warning".into(), rule: String::new(), message });
    }
    sort_by_place(&mut out);
    out
}
