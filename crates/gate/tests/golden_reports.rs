//! The report's renderings held to the golden files under tests/golden/, byte for byte: each report here is
//! built to be the one the files of the same name show, a judged QualityReport or an UnjudgedReport. The golden SARIF
//! files, which some of the reports have, are held to the SARIF 2.1.0 schema too.

use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt;
use std::path::{Path, PathBuf};

use checks::complexity::Sums;
use gate::{
    tool_config, touched_paths, Duplication, Finding, LockEdit, Loosened, Metrics, MutantCounts, NewCoverage,
    PackageEdit, QualityReport, Size, Skipped, Timings, ToolConfig, UnjudgedReport, GATE_VERSION,
    QUALITY_FINDINGS_LIMIT,
};
use serde_json::Value;

mod common;

/// Where the golden files are.
fn golden_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/golden")
}

/// Passes when `sarif`, a report's SARIF file, is tests/golden/<name>.sarif, the gate's version written `<version>`
/// there.
fn assert_golden_sarif(name: &str, sarif: &str) {
    let golden = std::fs::read_to_string(golden_dir().join(format!("{name}.sarif"))).unwrap();
    assert_eq!(common::unversioned_sarif(sarif), golden, "{name}.sarif");
}

/// Passes when `report`'s quality file and quality.json are tests/golden/<name>.txt and .json, the JSON's
/// gate_version written `<version>` there.
fn assert_golden(name: &str, report: &QualityReport) {
    assert_golden_renderings(name, &report.markdown(), &report.json());
}

/// Passes when `markdown` and `json`, a report's quality file and quality.json, are tests/golden/<name>.txt and
/// .json, the JSON's gate_version written `<version>` there.
fn assert_golden_renderings(name: &str, markdown: &str, json: &str) {
    let read = |ext: &str| std::fs::read_to_string(golden_dir().join(format!("{name}.{ext}"))).unwrap();
    assert_eq!(markdown, read("txt"), "{name}.txt");
    let version = format!("\"gate_version\": \"{GATE_VERSION}\"");
    let json = json.replace(&version, "\"gate_version\": \"<version>\"");
    assert_eq!(json, read("json"), "{name}.json");
}

/// `n` packages a lock file's edit alters: p0 added, p1 removed, p2 moved, and so on.
fn packages(n: usize) -> Vec<PackageEdit> {
    let versions = |v: &[&str]| v.iter().map(|s| s.to_string()).collect();
    let edit = |k: usize| match k % 3 {
        0 => (versions(&[]), versions(&["1.0"])),
        1 => (versions(&["1.0"]), versions(&[])),
        _ => (versions(&["1.0"]), versions(&["1.1", "2.0"])),
    };
    (0..n).map(|k| PackageEdit { name: format!("p{k:02}"), base: edit(k).0, head: edit(k).1 }).collect()
}

/// `n` loosenings of gate.toml, each a glob added to `complexity.exempt`.
fn loosenings(n: usize) -> Vec<String> {
    (0..n).map(|k| format!("`complexity.exempt` adds `g{k:02}/**`")).collect()
}

fn report() -> QualityReport {
    QualityReport { head: "<head>".into(), base: "<base>".into(), ..Default::default() }
}

fn issues(n: u32) -> Vec<Finding> {
    (1..=n)
        .map(|i| Finding {
            path: Some("f.py".into()),
            line: Some(i),
            severity: "HIGH".into(),
            rule: "r".into(),
            message: format!("m{i}"),
        })
        .collect()
}

/// The configuration of clippy's that a change editing `files`, each a file clippy reads, edits, as
/// gate::tool_config gives it.
fn clippy(files: Vec<String>) -> ToolConfig {
    let diff: String = files.iter().map(|f| format!("--- a/{f}\n")).collect();
    let touched = touched_paths(diff.as_bytes(), &Default::default());
    let mut found = tool_config(Path::new("/nonexistent"), &touched, None);
    assert_eq!(found.len(), 1, "{files:?} are clippy's alone");
    found.remove(0)
}

fn finding(path: Option<&str>, line: Option<u32>, rule: &str) -> Finding {
    Finding { path: path.map(OsString::from), line, severity: "warning".into(), rule: rule.into(), message: "m".into() }
}

fn weigh(path: &str, line: u32) -> Finding {
    finding(Some(path), Some(line), "flaky test_x")
}

#[test]
fn an_ok_report_with_nothing_to_answer() {
    assert_golden("quality_report_ok", &report());
}

/// A reason over two lines shows the quality file escaping the line break, which quality.json keeps.
#[test]
fn an_unjudged_report_says_why_alone() {
    let report = UnjudgedReport { reason: "no-such-rev names no commit in /repo:\nfatal: bad revision".into() };
    assert_golden_renderings("quality_report_unjudged", &report.markdown(), &report.json());
    assert_golden_sarif("quality_report_unjudged", &report.sarif());
}

#[test]
fn an_ok_report_with_findings_to_weigh() {
    let r = QualityReport {
        failing_tests: Some(vec![]),
        coverage: Some(NewCoverage { lines: 20, covered_lines: 17, ..Default::default() }),
        to_weigh: vec![
            weigh("t.py", 3),
            finding(Some("t.py"), None, "flaky test_x"),
            finding(None, None, "mutants budget"),
        ],
        edited_config: vec!["pyproject.toml".into()],
        rules_from: Some("`main`'s `pyproject.toml`".into()),
        ..report()
    };
    assert_golden("quality_report_ok_to_weigh", &r);
    assert_golden_sarif("quality_report_ok_to_weigh", &r.sarif());
}

#[test]
fn an_error_report_with_every_section() {
    let r = QualityReport {
        conditions: vec![
            "2 findings on lines the change added; each is listed below.".into(),
            "`ruff` is not installed.".into(),
        ],
        issues: issues(2),
        to_weigh: vec![weigh("t.py", 9)],
        elsewhere: 3,
        failing_tests: Some(vec![
            ("t.T.test_x".into(), "AssertionError: 3 != 2\ntraceback".into()),
            ("t.T.test_y".into(), String::new()),
            (
                "gate.tests::sums".into(),
                "thread 'tests::sums' (7) panicked at src/lib.rs:6:5:\nsums differ\n  left: 2\n\
                 OCTOFLOW_TEST_SEED=42 was this failing test's run seed"
                    .into(),
            ),
        ]),
        coverage: Some(NewCoverage {
            lines: 20,
            covered_lines: 10,
            conditions: 4,
            covered_conditions: 1,
            unmeasured: vec![OsString::from_vec(b"m\xff.py".to_vec())],
        }),
        suppressions: vec![("f.py".into(), 3, "x = 1  # noqa: F401".into()), ("g\rh.py".into(), 1, "# noqa".into())],
        edited_config: ["pyproject.toml", "uv.lock", "gate.toml", "Jenkinsfile"].map(OsString::from).into(),
        settings_from: Some("`main.toml`".into()),
        config_notes: vec![("Jenkinsfile".into(), "The quality job reads it from `main`.".into())],
        tool_config: vec![clippy((0..7).map(|k| format!("c{k}/Cargo.toml")).collect())],
        lock_edits: vec![
            LockEdit { path: "uv.lock".into(), packages: Ok(packages(12)) },
            LockEdit { path: "Cargo.lock".into(), packages: Err("does not parse: expected `]`".into()) },
        ],
        loosened: vec![("gate.toml".into(), Loosened::Listed(loosenings(12)))],
        metrics: Metrics {
            complexity: Sums { base: 13, now: 8, functions: 4 },
            mutation: [
                ("python", MutantCounts { killed: 3, survived: 1, untried: Some(0), ..Default::default() }),
                ("go", MutantCounts { untested: 2, ..MutantCounts::cut_short() }),
            ]
            .into(),
            size: Size { lines_added: 25, lines_removed: 4, files: 3, test_files: 1, tests_added: 1, tests_edited: 2 },
            duplication: Duplication { lines: 6 },
        },
        ..report()
    };
    assert_golden("quality_report_error", &r);
}

#[test]
fn an_error_report_whose_findings_to_weigh_are_cut() {
    let n = QUALITY_FINDINGS_LIMIT as u32 - 1;
    let r = QualityReport {
        conditions: vec![format!("{n} findings on lines the change added; each is listed below.")],
        issues: issues(n),
        to_weigh: (1..4).map(|line| weigh("t.py", line)).collect(),
        tool_config: vec![clippy(vec!["clippy.toml".into(), "ui/Cargo.toml".into()])],
        ..report()
    };
    assert_golden("quality_report_error_to_weigh_cut", &r);
}

#[test]
fn an_error_report_over_the_limit() {
    let limit = QUALITY_FINDINGS_LIMIT;
    let r = QualityReport {
        conditions: vec![
            format!("{} findings on lines the change added; each is listed below.", limit + 2),
            format!("{} tests fail; each is listed below.", limit + 1),
        ],
        issues: issues(limit as u32 + 2),
        to_weigh: vec![weigh("t.py", 1), weigh("t.py", 2)],
        failing_tests: Some((0..=limit).map(|k| (format!("t.T.test_{k}"), String::new())).collect()),
        ..report()
    };
    assert_golden("quality_report_error_over_limit", &r);
}

/// gate_error's report, built here and so held to the file whole: gate_cli.rs gets it from a failing change end to
/// end.
#[test]
fn the_report_of_a_failing_change_is_gate_error_s() {
    let error = |path: &str, line: u32, rule: &str, message: &str| Finding {
        path: Some(path.into()),
        line: Some(line),
        severity: "error".into(),
        rule: rule.into(),
        message: message.into(),
    };
    let r = QualityReport {
        conditions: [
            "1 findings on lines the change added; each is listed below.",
            "1 findings of the `test-integrity` check; each is listed below.",
            "1 tests fail; each is listed below.",
            "Coverage of new code is 50.0%; the gate wants at least 80% once a change has 20 or more new lines to \
             cover.",
        ]
        .map(String::from)
        .into(),
        issues: vec![
            error("f.py", 4, "ruff B023", "Function definition does not bind loop variable `x`"),
            error(
                "tests/test_f.py",
                4,
                "test-integrity skip",
                "`pytest.mark.skip` added: it skips a test or expects \
                   it to fail.",
            ),
        ],
        to_weigh: [
            ("test-integrity removed-test", "`test_two` is gone; this was line 5 at the base."),
            (
                "never-ran skipped",
                "No JUnit report lists `test_one`, which the skip on line 4 turns off, so it judged nothing.",
            ),
        ]
        .map(|(rule, message)| Finding { severity: "warning".into(), ..error("tests/test_f.py", 5, rule, message) })
        .into(),
        elsewhere: 1,
        failing_tests: Some(vec![("tests.T.test_limit".into(), "AssertionError: 3 != 2".into())]),
        coverage: Some(NewCoverage { lines: 20, covered_lines: 10, ..Default::default() }),
        suppressions: vec![("f.py".into(), 23, "import os  # noqa: F401".into())],
        edited_config: vec!["uv.lock".into(), "gate.toml".into()],
        loosened: vec![(
            "gate.toml".into(),
            Loosened::Listed(
                ["`complexity.exempt` adds `gen/**`", "`[[test]]` named `unit` is removed"].map(String::from).into(),
            ),
        )],
        // The size of gate_cli.rs's failing change, the JUnit and coverage reports it leaves untracked in the tree
        // included.
        metrics: Metrics {
            size: Size { lines_added: 29, lines_removed: 10, files: 7, test_files: 1, tests_added: 0, tests_edited: 1 },
            ..Default::default()
        },
        timings: Timings {
            skipped: Some(Skipped {
                checks: ["flaky-tests", "surviving-mutants", "passes-at-base", "misses-change"]
                    .map(String::from)
                    .into(),
                reason: "the gate had already failed when their turn came, and what they find fails nothing. \
                         They run once nothing before them fails it."
                    .into(),
            }),
            ..Default::default()
        },
        ..report()
    };
    assert_golden("gate_error", &r);
    assert_golden_sarif("gate_error", &r.sarif());
}

/// The golden SARIF files follow the schema OASIS publishes, kept beside this file as it was downloaded from the URL
/// its `id` gives, once `<version>`, which no URI may hold, is the gate's version again; and that schema, as read here,
/// refuses a result without its message.
#[test]
fn every_golden_sarif_file_follows_the_published_schema() {
    let json = |path: &Path| -> Value {
        let text = std::fs::read_to_string(path).unwrap();
        serde_json::from_str(&text.replace("<version>", GATE_VERSION)).unwrap()
    };
    let schema = json(&Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/sarif-schema-2.1.0.json"));
    let validator = jsonschema::options().should_validate_formats(true).build(&schema).unwrap();
    let mut files: Vec<PathBuf> = std::fs::read_dir(golden_dir()).unwrap().map(|entry| entry.unwrap().path()).collect();
    files.retain(|path| path.extension().is_some_and(|ext| ext == "sarif"));
    assert!(!files.is_empty());
    for path in files {
        let errors: Vec<String> = validator.iter_errors(&json(&path)).map(|e| e.to_string()).collect();
        assert!(errors.is_empty(), "{}: {errors:?}", path.display());
    }
    let mut wordless = json(&golden_dir().join("gate_error.sarif"));
    wordless["runs"][0]["results"][0].as_object_mut().unwrap().remove("message").unwrap();
    assert!(!validator.is_valid(&wordless));
}
