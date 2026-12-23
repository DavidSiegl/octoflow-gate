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
- **golangci-lint findings only in files git ignores fail the gate as output it cannot read.** golangci-lint lints
  every Go file of a module, an ignored one included, and `lint_module` (`crates/gate/src/golangci.rs`) keeps findings
  in judged files alone, so it is left with none and says golangci-lint "reported findings, but none the gate could
  read". It fails closed, on code the change may not have touched. Closes with an issue in a file that is not judged
  told apart (`JudgedFiles::leaves_out`, `crates/gate/src/tool.rs`) from one the gate cannot read.
- **A line of a linter's output the gate cannot read is dropped when another finding was read.** `read_run`
  (`crates/gate/src/linters.rs`) fails on what it cannot read only where no finding in a judged file accounts for exit
  status 1. So beside one, a finding in a file whose name holds a `:`, or in one mypy names through a link, is listed
  nowhere, and the gate passes when the finding it did read is an older one the base had. Closes with such a finding
  placed on its file, or failing the gate whatever else was read (review 131).
- **An error in an ignored file still fails the gate when mypy's message for it spans lines.** mypy prints the text of a
  `@deprecated` with its line breaks as they are. The first line is read as a finding in a file that is not judged; each
  further line that is not blank matches nothing, so `read_run` (`crates/gate/src/linters.rs`) says mypy "reported
  findings, but none the gate could read". It fails closed, and such a line cannot be told from output that is no
  finding. Closes with mypy read from its `--output json`, a finding a line whatever its message or file name holds
  (review 131, F3).
- **The Stop hook takes upstream's changes for the agent's while a merge is not committed** (the `git merge-base` in
  `scripts/gate-stop-hook.sh`). As cross-review 139 put it (2026-12-23): "with a merge of the base branch not yet
  committed, the merge base is still the old fork point, so upstream's changes are judged as the agent's. Reproduced:
  `git merge --no-commit main` gives a block for `f.py`, which only `main` changed; `gate --base main` passes, and so
  does the hook once the merge is committed". The blocks are bounded. Closes with the base taken from `MERGE_HEAD` too
  while a merge is under way, or with such a stop left unjudged.
- **The Stop hook judges while a teammate may be midway through an edit** (the `background_tasks` check in
  `scripts/gate-stop-hook.sh`). As cross-review 139 put it (2026-12-23): "the hook documentation also lists `teammate`
  as a type of background task; a teammate midway through an edit is judged. Not run; whether an idle teammate stays
  listed is unknown". If one does, waiting for it would leave the session unjudged. Closes with a live session that
  shows what an idle teammate's entry says, and then `teammate` waited for or the limit named in docs/agent-loop.md.
