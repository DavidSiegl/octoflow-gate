# TODO

What is known to be open in the gate (`crates/`), its scripts and its CI, and why. A fixed entry is deleted; git history
keeps what was done. An entry that a fix only narrows is rewritten to say what is left.

## Open issues

- **A Go mutant whose tests gremlins 0.8 could not run draws no finding.** gremlins 0.8.0 marks ERRORED a mutant
  whose test run exits 1 without a `FAIL` line, ends on a signal, passes `--test-memory-limit` or cannot start, where
  0.7.0 made KILLED of the first and LIVED of the second (cross-review 09, S1). The gate prints them (`e` in
  `--output-statuses`) and counts them as not tried (`crates/gate/src/surviving_mutants/go.rs`, `TRIED`), but no
  finding names them, so a module whose every mutant errors, its tests broken for every mutant, reads as tried and
  clean. Closes with a finding, as `not-run` says why a run tried nothing, for a function whose mutants errored.
