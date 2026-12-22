# TODO

What is known to be open in the gate (`crates/`), its scripts and its CI, and why. A fixed entry is deleted; git history
keeps what was done. An entry that a fix only narrows is rewritten to say what is left.

Work ready to be picked up is not here but in this repository's GitHub issues, which hold what this file said of it.

## Planned features

None.

## Open issues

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
