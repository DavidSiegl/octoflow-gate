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
  told apart from one of a shape the gate does not know, as `findings` in `crates/gate/src/linters.rs` does.
