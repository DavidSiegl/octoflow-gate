# TODO

What is known to be open in the gate (`crates/`), its scripts and its CI, and why. A fixed entry is deleted; git history
keeps what was done. An entry that a fix only narrows is rewritten to say what is left.

## Open issues

- **agent-estate's template, as rendered here at 12fa358, has these flaws to fix there, not here** (`copier update`
  rewrites these files; cross-review 99). Auto-merge's update-branch can rebuild a pull request that keeps falling
  behind main without end, starving the slowest one, and nothing bounds or says so (R2). Its "updating it failed (a
  conflict waits for a human)" is printed for any failed update, an expired token or a 5xx included (R4).
  `docs/agents/README.md`'s "CI and merging" says a passing pull request is merged, where one behind main is updated
  and checked again instead (R5). `AGENTS.md` points only at `docs/agents/README.md`, so tools that read it never see
  CLAUDE.md's version, `ci/gate.pin` and commit-subject rules (R6). apply.py also adds `test-results*.xml` to
  `.gitignore` under "What scripts/gate writes", which this repo's own gate never writes (R3). Closes with a template
  release that fixes them and a `copier update` here. `automerge.yml`'s header also cites `init/github-rules.py` for
  the ci-cd ruleset's strict checks, a file of agent-estate's, not this repo's (R1).
