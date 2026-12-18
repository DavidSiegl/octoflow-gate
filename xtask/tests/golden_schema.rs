//! Each golden report, `tests/golden/*.json`, which crates/gate's tests hold the gate's quality.json to, follows
//! `schema/quality-v2.json`, the contract a project reads quality.json by (docs/quality-gate.md, "The report as a
//! contract"): a field it requires that a report's shape leaves out, or one of a type or value it does not allow,
//! fails here rather than only when smoke-release's one fixture report happens to have that shape.

use std::path::{Path, PathBuf};

use serde_json::{json, Value};

/// The schema a golden report follows, relative to [`root`]: the one for the gate's QUALITY_SCHEMA_VERSION.
const QUALITY_SCHEMA: &str = "schema/quality-v2.json";

/// The workspace's root, where `schema/` and `tests/golden/` are.
fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..")
}

/// The JSON in the file at `path`; panics, naming it, when it cannot be read or is not JSON.
fn json(path: &Path) -> Value {
    let text = std::fs::read_to_string(path).unwrap_or_else(|e| panic!("cannot read {}: {e}", path.display()));
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("{} is not JSON: {e}", path.display()))
}

/// The validator of [`QUALITY_SCHEMA`].
fn validator() -> jsonschema::Validator {
    let schema = json(&root().join(QUALITY_SCHEMA));
    jsonschema::validator_for(&schema).unwrap_or_else(|e| panic!("{QUALITY_SCHEMA} is no JSON Schema: {e}"))
}

#[test]
fn every_golden_report_follows_the_schema() {
    let validator = validator();
    let golden = root().join("tests/golden");
    let entries = std::fs::read_dir(&golden).unwrap_or_else(|e| panic!("cannot list {}: {e}", golden.display()));
    let mut reports: Vec<PathBuf> = entries
        .map(|entry| entry.unwrap_or_else(|e| panic!("cannot list {}: {e}", golden.display())).path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
        .collect();
    reports.sort();
    assert!(!reports.is_empty(), "no golden report in {}", golden.display());
    for report in reports {
        let errors: Vec<String> = validator.iter_errors(&json(&report)).map(|e| e.to_string()).collect();
        assert!(errors.is_empty(), "{} does not follow the schema: {errors:?}", report.display());
    }
}

/// An UNJUDGED report needs its reason and nothing a judged one holds; an OK or ERROR one still needs every field it
/// needed in version 1, so a judged report cut down to an unjudged one's fields does not pass for one.
#[test]
fn the_schema_holds_an_unjudged_report_to_its_reason_and_a_judged_one_to_its_fields() {
    let validator = validator();
    let unjudged = json!({"schema_version": 2, "gate": "UNJUDGED", "gate_version": "0.29.0", "reason": "why"});
    assert!(validator.is_valid(&unjudged));
    let mut reasonless = unjudged.clone();
    reasonless.as_object_mut().unwrap().remove("reason");
    assert!(!validator.is_valid(&reasonless));
    for gate in ["OK", "ERROR"] {
        let cut_down = json!({"schema_version": 2, "gate": gate, "gate_version": "0.29.0", "reason": "why"});
        assert!(!validator.is_valid(&cut_down), "{gate}");
    }
    let version_1 = json!({"schema_version": 1, "gate": "UNJUDGED", "gate_version": "0.28.0", "reason": "why"});
    assert!(!validator.is_valid(&version_1));
}
