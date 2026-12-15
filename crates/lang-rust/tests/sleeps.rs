//! The test-sleeps check on Rust read by lang_rust: which calls wait a fixed time, and which of those a change added
//! to test code. What the gate decides over a real change before the check judges it is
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

const CALC: &str = "\
pub fn wait() {
    std::thread::sleep(std::time::Duration::from_secs(1));
}

#[cfg(test)]
mod tests {
    #[test]
    fn old() {
        std::thread::sleep(std::time::Duration::from_millis(5));
        assert!(true);
    }
}
";

#[test]
fn a_sleep_added_in_a_cfg_test_module_is_found_and_one_outside_it_is_not() {
    let now = CALC.replace(
        "        assert!(true);\n    }\n",
        "        assert!(true);\n    }\n\n    #[tokio::test]\n    async fn new() {\n        sleep(D).await;\n        \
         tokio::time::sleep(D).await;\n        assert!(wait_for(|| thread::sleep(D)));\n        self.sleep(D);\n        \
         self::sleep(D);\n    }\n",
    );
    let now = now.replace("    std::thread::sleep(std::time::Duration::from_secs(1));\n", "    thread::sleep(D);\n");
    assert_eq!(
        found(&[edited("src/calc.rs", CALC, &now)]),
        [
            ("src/calc.rs".into(), 15),
            ("src/calc.rs".into(), 16),
            ("src/calc.rs".into(), 17),
            ("src/calc.rs".into(), 19)
        ]
    );
}

#[test]
fn an_old_test_s_sleep_the_change_leaves_is_not_found() {
    let now = CALC.replace("assert!(true)", "assert_eq!(1, 1)");
    assert_eq!(found(&[edited("src/calc.rs", CALC, &now)]), []);
}

#[test]
fn a_sleep_in_a_test_file_is_found_unless_its_test_moved_with_it() {
    let test = "#[test]\nfn waits() {\n    std::thread::sleep(D);\n}\n";
    assert_eq!(found(&[added("tests/waits.rs", test)]), [("tests/waits.rs".into(), 3)]);
    let moved = [changed(Some(("tests/waits.rs", test)), None), added("tests/moved.rs", test)];
    assert_eq!(found(&moved), []);
}
