# TODO

What is known to be open in the gate (`crates/`), its scripts and its CI, and why. A fixed entry is deleted; git history
keeps what was done. An entry that a fix only narrows is rewritten to say what is left.

Work ready to be picked up is not here but in this repository's GitHub issues, which hold what this file said of it.

## Planned features

None.

## Open issues

- **`exclude-files` in a module's `.gremlins.yaml` hides edited functions without a finding** (`run_module`,
  `crates/gate/src/surviving_mutants/go.rs`). As cross-review 129 put it (R1-2, 2026-12-22): "with `unleash:
  {exclude-files: ["calc"]}`, 0.9.2 prints "No mutants in scope: nothing was tested." and exits 0; the gate gives no
  finding on `Double` and quality.json has no counts. 0.6.0 has the flag too". The docs say so (docs/quality-gate.md,
  "Go's mutants"), but nobody has decided it. Closes with a decision that the files are the module's choice, as the
  mutators are, or with a pin (`--exclude-files=` overrides the key in 0.6.0 and 0.9.2) or a finding for each function
  it hides.
- **`//nomutant:all` keeps a Go function from being mutated, and neither surviving-mutants nor suppressions reports it**
  (`SYNTAXES`, `crates/gate/src/suppressions.rs`). As cross-review 129 put it (R1-3, 2026-12-22): "with `return a * 2
  //nomutant:all` in the added function, 0.9.2 prints its mutant as SKIPPED and exits 0. The gate gives no
  surviving-mutants and no suppressions finding, and quality.json's counts are all 0 with a null score. The Go pattern
  in suppressions.rs matches `nolint` and `lint:ignore` alone". 0.8.0 takes the directive too, 0.6.0 does not. Closes
  with the Go pattern matching gremlins' `//nomutant:` directives, as Rust's matches `#[mutants::skip]`.
- **A Python test that ran is `unreported` when its cases' names open with more than its path in the tree** (issue #276,
  todo/114). As cross-review 127 put it (2026-12-22), "a changed Python test that ran and passed fails the gate as
  `unreported` when pytest's classnames open with more than the tree's path" (F1): under `--junit-prefix=unit`, as
  `unit.tests.test_new`, or a rootdir above the tree, as `r.tests.test_new`. So it does "under a `--junit-prefix` with a
  rootdir below the tree's top" (F8) and "when the prefix is named as the file" (F9), and slow-tests, which finds no
  case of such a test, "skips a slow test that two reports name with different prefixes" (F11). `python_cases`
  (`crates/gate/src/changed_cases.rs`) takes a case for a test only where the test's own path ends with the case's name.
  It holds for a `[[test]]` command marked `pytest = true` and for a `--tests` report whose suite is `pytest`. Closes
  with the gate told the prefix, or with a report none of whose cases leads to a file of the tree left unjudged, with a
  warning; inferring the prefix from the names was tried twice and let tests that never ran pass.
