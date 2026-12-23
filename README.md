<!-- The languages badge repeats the languages the first sentence below names, docs/quality-gate.md's "It reads
     Python, Rust and Go", and the card docs/social-preview.html draws: a change to one changes all four. The image
     badge repeats the image name ci/image.sh publishes and "The release image" below gives: a change to one changes all
     three. -->
<!-- pyml disable-next-line first-line-heading -->
<p align="center"><img src="docs/logo.svg" alt="An octopus in a gatekeeper's cap, holding a quality report, an approval sign and a magnifying glass" width="200"></p>
<p align="center">
  <a href="https://github.com/DavidSiegl/octoflow-gate/releases/latest"><img src="https://img.shields.io/github/v/release/DavidSiegl/octoflow-gate" alt="Latest release"></a>
  <a href="https://github.com/DavidSiegl/octoflow-gate/releases"><img src="https://img.shields.io/github/downloads/DavidSiegl/octoflow-gate/total?label=asset%20downloads" alt="Downloads of all release assets"></a>
  <a href="#the-release-image"><img src="https://img.shields.io/badge/image-ghcr.io%2Fdavidsiegl%2Foctoflow--gate-2496ED?logo=docker&logoColor=white" alt="Release image on ghcr.io"></a>
  <a href="#what-it-judges"><img src="https://img.shields.io/badge/judges-Python%20%7C%20Rust%20%7C%20Go-informational" alt="Judges Python, Rust and Go"></a>
  <a href="https://www.rust-lang.org"><img src="https://img.shields.io/badge/built%20with-Rust-B7410E?logo=rust&logoColor=white" alt="Built with Rust"></a>
  <a href="https://github.com/DavidSiegl/octoflow-gate/commits/main"><img src="https://img.shields.io/github/last-commit/DavidSiegl/octoflow-gate" alt="Last commit"></a>
  <a href="https://ko-fi.com/davidsiegl"><img src="https://img.shields.io/badge/Ko--fi-support%20me-FF5E5B?logo=kofi&logoColor=white" alt="Support me on Ko-fi"></a>
</p>

# octoflow-gate

octoflow-gate is a quality gate for changes to Python, Rust and Go projects. `gate` judges what a git working tree
changed since a base commit, then writes two reports. The quality file is Markdown for the person or agent who answers
it, and its first line is `GATE: OK` or `GATE: ERROR`. `quality.json` holds the same report as data for programs, and
`--sarif FILE` adds the findings as SARIF, for GitHub code scanning or an editor.

The gate was written for [octoflow](https://github.com/DavidSiegl/octoflow-ai), whose agents answer the quality file
in a loop. It works in any project and ships as one binary.

## What it judges

The gate judges the change, not the codebase: a finding on a line the change did not touch does not fail it, unless the
change caused it. It fails the change on:

- findings of ruff, mypy, clippy, golangci-lint, pymarkdown, shellcheck, actionlint and gitleaks, and code the
  formatters (ruff format, rustfmt, gofmt) would rewrite, on the lines the change added;
- failing tests, and coverage below 80% of the new lines;
- lock files left out of step (`uv.lock`, `go.mod`/`go.sum`, `Cargo.lock`);
- weakened tests, added tests that never ran, functions made too complex, new dependency cycles or forbidden imports,
  and docs left linking to files the change renamed or deleted.

Further checks, such as tests that pass without the change or are flaky, surviving mutants, duplicated code and vague
names, are listed for the author to answer and the reviewer to weigh, without failing the gate.
[What it judges](docs/usage.md#what-it-judges) lists every check, and [quality-gate.md](docs/quality-gate.md) says what
each one judges and why.

## Running the gate in a project

Each [release](https://github.com/DavidSiegl/octoflow-gate/releases) has `octoflow-gate-<version>.tar.gz`, holding
`gate` as a static binary for Linux x86_64, `octoflow-gate-<version>-aarch64.tar.gz`, the same for Linux aarch64, and
a `.sha256` for each (from 0.30.0; older releases have only the x86_64 tarball, linked against glibc). Unpack the one
for your machine outside the working tree and run `gate` in the project:

```bash
v=<version> gate=$(mktemp -d)
release=https://github.com/DavidSiegl/octoflow-gate/releases/download/v$v
curl -fsSL -o "$gate/gate.tar.gz" "$release/octoflow-gate-$v.tar.gz"   # on aarch64: octoflow-gate-$v-aarch64.tar.gz
echo "<sha256>  $gate/gate.tar.gz" | sha256sum -c -
tar -xzf "$gate/gate.tar.gz" -C "$gate"
"$gate/gate" init                       # once: a starter gate.toml with the project's test commands
"$gate/gate" --base main --out quality.md
```

`--base` names the commit the change is measured from; the change is the working tree. The gate runs the project's
tests with the `[[test]]` commands of its `gate.toml`, or reads the JUnit and coverage reports a CI already wrote
(`--tests`, `--coverage`). `gate --help` describes every option.

| Exit status | Means |
|---|---|
| 0 | `GATE: OK` |
| 1 | `GATE: ERROR` |
| 2 | it could not judge the change (`GATE: UNJUDGED`), or its arguments were wrong |
| 130 | interrupted |

The gate needs git, gitleaks and the linters of the languages the project uses on `PATH`. On a platform other than
Linux x86_64 or aarch64, build it from this repository at the release's tag with
`cargo build --release --locked --package gate`. [Using octoflow-gate](docs/usage.md#running-the-gate-in-a-project)
has the details: every tool it needs, the files it writes, and `gate init`.

To have a coding agent answer the quality file before it stops, install the Claude Code Stop hook each release ships.
[Running the gate in a coding agent's loop](docs/agent-loop.md) says how, and how another agent's hook uses it.

### The release image

Each release also publishes `ghcr.io/davidsiegl/octoflow-gate:v<version>`, a Linux x86_64 image with `gate` and the
tools it runs. Pin it by the digest the release notes give:

```bash
image=ghcr.io/davidsiegl/octoflow-gate:v<version>@sha256:<digest>
docker run --rm -v "$PWD:/src" -e UV_PROJECT_ENVIRONMENT=/tmp/venv "$image" uv run gate --base origin/main --out quality.md
```

[The release image](docs/usage.md#the-release-image) says what it holds and how to extend it.

## Settings and the report

A `gate.toml` at the project's top level sets which files are tests, which checks skip which files, the module layers,
the test commands, time budgets and more. Every key has a default. [Settings](docs/usage.md#settings-gatetoml) gives an
example, and [the gate's settings](docs/quality-gate.md#the-gates-settings) lists every key.

A program should read `quality.json`, not the Markdown report, whose wording may change in any release.
[schema/quality-v2.json](schema/quality-v2.json) describes it, and [the report as a
contract](docs/quality-gate.md#the-report-as-a-contract) says what may change.

## License

MIT or Apache-2.0, at your option: [LICENSE-MIT](LICENSE-MIT), [LICENSE-APACHE](LICENSE-APACHE).
