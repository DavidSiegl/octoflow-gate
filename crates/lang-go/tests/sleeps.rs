//! The test-sleeps check on Go read by lang_go: which calls wait a fixed time, and which of those a change added to
//! test code. What the gate decides over a real change before the check judges it is
//! crates/gate/tests/parser_checks.rs's.

mod common;

use checks::sleeps::added_sleeps;
use checks::ChangedFile;
use common::{added, changed, edited};

/// The (path, line) of each test-sleeps finding on `files`, no file going with the tests by its path alone.
fn found(files: &[ChangedFile]) -> Vec<(String, u32)> {
    let findings = added_sleeps(files, &|_| false);
    for f in &findings {
        assert_eq!((f.rule.as_str(), f.severity.as_str()), ("test-sleeps", "warning"), "{f:?}");
    }
    findings.iter().map(|f| (f.path.as_ref().unwrap().to_str().unwrap().into(), f.line.unwrap())).collect()
}

const TEST: &str = "\
package calc

import (
	\"testing\"
	\"time\"
)

func TestOld(t *testing.T) {
	time.Sleep(10 * time.Millisecond)
}
";

#[test]
fn a_sleep_added_in_a_test_is_found_but_a_zero_one_is_not() {
    let now = format!("{TEST}\nfunc TestNew(t *testing.T) {{\n\ttime.Sleep(time.Second)\n\ttime.Sleep(0)\n\ttime.Sleep( /* yield */ 0)\n}}\n");
    assert_eq!(found(&[edited("calc_test.go", TEST, &now)]), [("calc_test.go".into(), 13)]);
}

#[test]
fn an_old_test_s_sleep_the_change_leaves_is_not_found() {
    let now = TEST.replace("TestOld(t", "TestOld(tt");
    assert_eq!(found(&[edited("calc_test.go", TEST, &now)]), []);
}

#[test]
fn a_sleep_outside_test_code_is_not_found() {
    let code = "package calc\n\nimport \"time\"\n\nfunc Wait() {\n\ttime.Sleep(time.Second)\n}\n";
    assert_eq!(found(&[added("calc.go", code)]), []);
}

#[test]
fn a_test_moved_with_its_sleep_is_not_found() {
    let moved = [changed(Some(("calc_test.go", TEST)), None), added("old_test.go", TEST)];
    assert_eq!(found(&moved), []);
}
