# TODO

What is known to be open in the gate (`crates/`), its scripts and its CI, and why. A fixed entry is deleted; git history
keeps what was done. An entry that a fix only narrows is rewritten to say what is left.

## Open issues

- **The release image's smoke check never runs deptry.** `ci/image/smoke.sh`'s fixture Python has no deptry, so the
  declared-dependencies check's Python side is a `not-run` warning on its `pyproject.toml`, which smoke lets pass; only
  the Rust side, cargo-machete, must come out with no finding (todo/46, Ruling (L) on C1). A deptry the image's projects
  install but whose report the gate cannot read reaches a release. Closes with the fixture adding deptry to its `dev`
  group, pinned as mypy is, and smoke failing on any `declared-dependencies` finding.
- **A configuration or manifest whose stat fails is passed over as if it were not there, outside the formatters.**
  Cross-review 81 R1-2: "The same `Path::is_file` lookup still passes over a configuration or manifest whose stat
  fails other than for not-found at `crates/gate/src/golangci.rs:138` (nearest golangci config, the same shape as
  `rustfmt_config`), and in the `project_dir` predicates at `surviving_mutants/rust.rs:130`,
  `surviving_mutants/go.rs:143`, `passes_at_base/rust.rs:336`, `changed_cases.rs:233`, `:277`, `coverage.rs:471`,
  `config_edits.rs:56` and `sources.rs:738`. … Failure: a `.golangci.yml` that is a symlink loop is passed over and
  the config one up, or none, decides golangci-lint's rules, with no failed condition." Ticket todo/54 fixed it for
  rustfmt alone (`file_at` in `crates/gate/src/formatters.rs`). Closes with each of those lookups telling a file that
  is not there from one whose stat fails, and the check that uses it making the second a failed condition, as
  `formatters::run` does.
