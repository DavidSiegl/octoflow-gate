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
