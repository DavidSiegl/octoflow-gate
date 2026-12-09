//! The test-sleeps check on Python read by lang_python: which calls wait a fixed time, and which of those a change
//! added to test code. What the gate decides over a real change before the check judges it is
//! crates/gate/tests/parser_checks.rs's.

mod common;

use std::ffi::OsStr;

use checks::sleeps::added_sleeps;
use checks::ChangedFile;
use common::{added, changed, edited, replaced};

/// The (path, line) of each test-sleeps finding on `files`, conftest.py going with the tests.
fn found(files: &[ChangedFile]) -> Vec<(String, u32)> {
    let beside_tests = |path: &OsStr| path.to_str().is_some_and(|p| p.ends_with("conftest.py"));
    let findings = added_sleeps(files, &beside_tests);
    for f in &findings {
        assert_eq!((f.rule.as_str(), f.severity.as_str()), ("test-sleeps", "warning"), "{f:?}");
    }
    findings.iter().map(|f| (f.path.as_ref().unwrap().to_str().unwrap().into(), f.line.unwrap())).collect()
}

const TESTS: &str = "\
import time

def test_old():
    time.sleep(0.5)
    assert True
";

#[test]
fn a_sleep_added_in_a_test_is_found_and_named() {
    let now = replaced(TESTS, "    assert True\n", "    assert True\n\ndef test_new():\n    time.sleep(1)\n");
    let files = [edited("tests/test_calc.py", TESTS, &now)];
    assert_eq!(found(&files), [("tests/test_calc.py".into(), 8)]);
    let finding = &added_sleeps(&files, &|_| false)[0];
    assert!(finding.message.starts_with("`time.sleep(1)` added in test code"), "{}", finding.message);
}

#[test]
fn an_old_test_s_sleep_the_change_leaves_is_not_found() {
    let now = replaced(TESTS, "    assert True\n", "    assert 1 == 1\n");
    assert_eq!(found(&[edited("tests/test_calc.py", TESTS, &now)]), []);
}

#[test]
fn a_sleep_outside_test_code_is_not_found() {
    assert_eq!(found(&[added("calc.py", "import time\n\ndef wait():\n    time.sleep(2)\n")]), []);
}

#[test]
fn a_sleep_added_in_test_support_is_found() {
    let fixture = "import pytest, time\n\n@pytest.fixture\ndef server():\n    time.sleep(3)\n    yield\n";
    assert_eq!(found(&[added("tests/conftest.py", fixture), added("conftest.py", fixture)]), [
        ("tests/conftest.py".into(), 5),
        ("conftest.py".into(), 5)
    ]);
}

#[test]
fn a_test_moved_with_its_sleep_to_another_file_or_re_indented_is_not_found() {
    let moved = [changed(Some(("tests/test_calc.py", TESTS)), None), added("tests/test_other.py", TESTS)];
    assert_eq!(found(&moved), []);
    let in_class = "import time\n\nclass TestCalc:\n    def test_old(self):\n        time.sleep( 0.5 )\n";
    assert_eq!(found(&[edited("tests/test_calc.py", TESTS, in_class)]), []);
}

#[test]
fn a_removed_sleep_excuses_none_added_in_a_test_of_another_name() {
    let other = TESTS.replace("test_old", "test_unrelated");
    let files = [changed(Some(("tests/test_calc.py", TESTS)), None), added("tests/test_other.py", &other)];
    assert_eq!(found(&files), [("tests/test_other.py".into(), 4)]);
}

#[test]
fn a_moved_sleep_excuses_only_as_many_of_its_call_as_were_removed() {
    let twice = TESTS.replace("    assert True\n", "    time.sleep(0.5)\n    assert True\n");
    let files = [changed(Some(("tests/test_calc.py", TESTS)), None), added("tests/test_other.py", &twice)];
    assert_eq!(found(&files), [("tests/test_other.py".into(), 5)]);
}

#[test]
fn each_module_s_sleep_and_a_bare_sleep_wait_but_a_zero_one_and_other_sleeps_do_not() {
    let test = "\
from time import sleep
import asyncio, trio, anyio, gevent

async def test_waits(clock):
    sleep(1)
    await asyncio.sleep(0.1)
    await trio.sleep(1)
    await anyio.sleep(1)
    gevent.sleep(1)
    await asyncio.sleep(0)
    await trio.sleep(0.0)
    await asyncio.sleep(delay=0)
    await asyncio.sleep(0, result)
    time.sleep(  # yield
        0
    )
    clock.sleep(1)
    time.sleeper(1)
";
    let lines: Vec<u32> = found(&[added("tests/test_waits.py", test)]).into_iter().map(|(_, line)| line).collect();
    assert_eq!(lines, [5, 6, 7, 8, 9]);
}
