# TODO

What is known to be open in the gate (`crates/`), its scripts and its CI, and why. A fixed entry is deleted; git history
keeps what was done. An entry that a fix only narrows is rewritten to say what is left.

Work ready to be picked up is not here but in this repository's GitHub issues, which hold what this file said of it.

## Planned features

None.

## Open issues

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
