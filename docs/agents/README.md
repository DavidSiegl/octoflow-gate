# Agent setup

Generated from the agent-estate template; `copier update` rewrites this file, so change the template, or an answer
with `uvx copier update --trust --defaults -d <key>=<value>` (the `agent-estate:init-repo` skill), not the text
here. CLAUDE.md imports it, and AGENTS.md sends other tools to CLAUDE.md.

## Issue tracker

Specs and tickets live under `.scratch/` (gitignored), mirrored two-way to GitHub Issues on DavidSiegl/octoflow-gate
by ticket-sync. See `docs/agents/issue-tracker.md`.

## Triage labels

Default vocabulary: `needs-triage`, `needs-info`, `ready-for-agent`, `ready-for-human`, `wontfix`. See
`docs/agents/triage-labels.md`.

## Domain docs

Single-context: one `GLOSSARY.md` and `docs/adr/` at the repo root, created lazily, unless the repo already records
its decisions elsewhere. See `docs/agents/domain.md`.

## Open issues

`TODO.md` at the repo root is the ledger of known open issues; the `todo-ledger` skill keeps it current as changes
land, deleting what was fixed or decided against.

## Review gate

On: Claude's pushes of a commit with no `Verdict: pass` record under `.scratch/reviews/` (and `Audit: pass`, where the
record asks for a security audit or its `Stakes:` is not `normal` or `low`) are refused, except a tag on a
commit already on the remote's default branch (a release tag on a merge). Run the branch through the `cross-review`
skill before pushing. A fresh clone has the gate off until `.scratch/reviews/` is created
at its root.

## Quality gate

`scripts/gate [BASE]` is this repo's own quality gate over the change since BASE (default the branch `main`); its
header says what it checks and what CI expects of it. Fix what it reports.

Don't run it locally, before pushing or at any other time: CI runs it on every pull request (see "CI and merging"),
and CI's verdict is the one that counts. Push the branch once it is whole, then read the report on the pull request
and push the fixes.
The report is the `quality.md` the gate writes, kept with the build its status links to as the repo's own
`Jenkinsfile` decides; when the gate could not judge and wrote none, the build's log says why.
Two things may still run locally: a test you are writing or fixing, on its own, and `scripts/gate` itself while you
are writing or changing that script.

## CI and merging

Jenkins builds every pull request and `main` with the repo's own `Jenkinsfile`, which decides what each build runs
and how it judges a change; `copier update` leaves it alone. It reports `continuous-integration/jenkins/pr-head` on
each pull request through its GitHub App.

Once that passes on a pull request's head commit, `.github/workflows/automerge.yml` merges it into `main` with a merge
commit and deletes its branch: opening a pull request is handing it over. To keep one for a human, open it as a draft
or label it `no-automerge`. It merges whatever files the pull request changes, CI's, the gate's and its own
configuration included; the header of `automerge.yml` is the rule, and names the `AUTOMERGE_TOKEN` secret it merges
with. Never merge a pull request yourself. A pull request that falls behind `main` is brought up to date by
auto-merge, which merges `main` into its branch, so pull before pushing more to one. Nothing bounds that: a pull
request that others keep overtaking during its build is updated and built again each time. Tell the user when one is
held up so; the header of `automerge.yml` says how to let it through.

Every push to a pull request's branch builds it again, and so does a push of a branch with no
pull request. So related changes go in one pull request, pushed once it is whole (the `trunk-based` skill,
"The branch lifecycle").
