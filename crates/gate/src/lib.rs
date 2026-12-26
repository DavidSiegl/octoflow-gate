//! The quality gate as a library, which the `gate` binary (main.rs) runs: it judges the change a git working tree
//! makes since a base commit and reports on it as the quality file and quality.json (report.rs), and as SARIF
//! (sarif.rs).
//! docs/port-differences.md lists where its reports differ from those of the gate up to 0.6.0.
//!
//! The re-exports below and [`Unjudged`] are the crate's whole interface, what main.rs and the integration tests
//! under tests/ use; every module is private. The library is not published: a release's contract is the binary's
//! (docs/quality-gate.md, "The report as a contract").
//!
//! The binary also reads environment variables named `GATE_TEST_*`, which by convention only this crate's tests set,
//! so that their runs hold on a loaded host (load averages of 25 to 47 on agentbox0 and locally, todo/57), or show what
//! a check finds whatever else fails. They are neither flags nor gate.toml keys, docs/quality-gate.md does not name
//! them, and no release promises them:
//!
//! - flaky_tests' `FLAKY_RUN_SECONDS_VARIABLE` replaces the 30 seconds each pytest or go test run of the check has,
//!   which runs met in Jenkins' PR-171 build 1 (2026-12-07) and main's build 65 (2026-12-08), each then a
//!   `not-rerun` finding.
//! - surviving_mutants::python's `MUTMUT_BUDGET_AT_START_VARIABLE` has mutmut's share of the mutation budget count from
//!   mutmut's start: readying its run spent all of a 1-second budget in Jenkins' PR-207 build 1 (2026-12-10), and
//!   mutmut never started.
//! - judge's `RUN_EVERY_CHECK_VARIABLE` has a gate that has already failed run the checks it would skip: what those
//!   checks' tests judge, as a file that does not parse or a tool that is missing, often fails the gate by itself.

mod advisories;
mod budget;
mod built_tests;
mod cargo_manifest;
mod cargo_targets;
mod change;
mod changed_cases;
mod changed_tests;
mod clippy;
mod config_edits;
mod copies;
mod coverage;
mod declared_dependencies;
mod diff;
mod doc_names;
mod doc_references;
mod flaky_tests;
mod formatters;
mod generated_edit;
mod git;
mod gitleaks;
mod glob;
mod golangci;
mod gotest;
mod init;
mod judge;
mod junit;
mod languages;
mod licenses;
mod linters;
mod linters_at_base;
mod lock_edits;
mod lock_files;
mod loosened;
mod metrics;
mod misses_change;
mod never_ran;
mod osv_scanner;
mod parser_checks;
mod passes_at_base;
mod paths;
mod process;
mod pytest;
mod python_tree;
mod report;
mod rust_test;
mod sarif;
#[cfg(test)]
mod scratch;
mod scratch_directory;
mod settings;
mod slow_tests;
mod sources;
mod suppressions;
mod surviving_mutants;
mod test_commands;
mod test_contexts;
mod text;
mod timings;
mod tool;
mod untested_edit;
mod workflow_scripts;
mod xml;

pub use change::Change;
pub use config_edits::{tool_config, touched_paths, ToolConfig};
pub use coverage::NewCoverage;
pub use declared_dependencies::declared_dependencies;
pub use diff::{changed_lines, unquote};
pub use generated_edit::generated_edits;
pub use glob::Globs;
pub use init::{init, Init};
pub use judge::{judge_change, Given};
pub use junit::JunitPrefix;
pub use lock_edits::{LockEdit, PackageEdit};
pub use loosened::Loosened;
pub use metrics::{Duplication, Metrics, MutantCounts, Size};
pub use parser_checks::{
    added_sleeps, complexity_sums, dependency_cycles, duplicated_blocks, import_layers, too_complex, vague_names,
    weakened_tests,
};
pub use paths::real_path;
pub use process::{catch_interrupt, exit_interrupted, interrupted};
pub use report::{Finding, QualityReport, UnjudgedReport, Verdict, GATE_VERSION, QUALITY_FINDINGS_LIMIT};
pub use settings::{Settings, RULES_FILE};
pub use sources::Sources;
pub use test_commands::GivenReport;
pub use text::{one_line, py_strip, series, shown_path};
pub use timings::{Skipped, Timings};
pub use untested_edit::untested_edit;

/// A failure that stops the gate judging a change, so that it writes neither report and exits 2, or that stops
/// [`init`] writing its starter; the message, a sentence fragment, is shown to whoever ran it.
#[derive(Debug, PartialEq, Eq)]
pub struct Unjudged(pub String);
