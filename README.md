<!-- The languages badge repeats the languages the first sentence below names, and docs/quality-gate.md's "It reads
     Python, Rust and Go": a change to one changes all three. The image badge repeats the image name ci/image.sh
     publishes and "The release image" below gives: a change to one changes all three. -->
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
changed since a commit and writes its report twice: as the quality file, Markdown whose first line is `GATE: OK` or
`GATE: ERROR`, for the people and agents who answer it, and as `quality.json`, the same report as data for a program to
read. It was written for [octoflow](https://github.com/DavidSiegl/octoflow-ai), whose agents answer the quality file in
a loop, and runs in any project as one binary.

## What it judges

It judges the change rather than the codebase: findings on lines the change did not add are counted and never held
against it, but for the doc references the change broke.

- **Linters** over the files git tracks or does not ignore: ruff and mypy for Python, pymarkdown for Markdown,
  shellcheck for shell scripts, actionlint for GitHub workflows, clippy for each Cargo workspace, golangci-lint for
  each Go module, gitleaks for secrets in every file, and the formatters rustfmt, ruff format and gofmt, each over its
  language's files, whose findings are the lines they would rewrite. Their findings on added lines fail the gate, and
  so does a linter that is missing or fails, or a Cargo workspace or Go module that does not compile.
- **Lock files**: a `uv.lock`, `go.mod` or `go.sum` the change leaves out of step with what it locks fails the gate,
  as `uv lock --check` and `go mod tidy -diff` say, and a stale `Cargo.lock` through clippy's `--locked`.
- **Tests and coverage**, from JUnit reports and Cobertura, LCOV or Go coverage reports: a failing test fails the
  gate, and so does coverage below 80% on 20 or more new lines to cover.
- **Checks of what the change did**: tests it weakened (removed, skipped, fewer assertions, expected values changed
  together with the code, assertions that cannot fail), functions whose cognitive complexity it took over 15, imports
  it added that close a cycle between the project's Python or Rust modules, tests it adds or edits that no JUnit
  report lists, references of the tree's Markdown files to files it renamed or deleted, and, as findings to weigh that
  do not fail the gate, tests it added with no assertion, tests that ran skipped, tests that ran longer than 5 seconds,
  tests that are flaky, tests that pass without the change, surviving mutants of the functions it edits, vague names it
  binds, blocks of code it adds that the tree already holds, names and literals aside, and code it edits with no test
  added or edited. Go gets all of these but the import cycles, which Go's compiler refuses itself; Rust gets all but the
  reruns for flakiness.
- **What to read**: the suppressions it added, the build configuration it edited, and the packages it adds, removes
  or moves to another version in its lock files.
- **Advisories**, when `gate.toml` turns them on: the known vulnerabilities, from OSV's database, that the change
  brings in with the package versions of its `Cargo.lock`, `uv.lock` or `go.mod`, as findings to weigh.

[docs/quality-gate.md](docs/quality-gate.md) says what each of these judges and why.

## Running it

```bash
gate --base REV [--config GATE_TOML] [--tests JUNIT]... [--coverage XML]... [--out FILE] [--json FILE]
     [--mutation-budget SECONDS] [--base-run-budget SECONDS] [--test-contexts COVERAGE] [--python PATH]
```

`--base` is the commit the change is measured from; the working tree of the git repository around the current
directory is the change. The quality file goes to `--out`, else to standard output; `quality.json` to `--json`, else
beside `--out`'s file, its `.md` made `.json` (`quality.md` gives `quality.json`) or `.json` added. Each file is
written whole or not at all. `gate --help` describes each option; `gate --version` prints `gate <version>`.

| Exit status | Means |
|---|---|
| 0 | `GATE: OK` |
| 1 | `GATE: ERROR` |
| 2 | it could not judge the change, or its arguments were wrong; it wrote neither file |
| 130 | Ctrl-C, SIGTERM or SIGHUP stopped it; it wrote neither file |

### Reading the report from a program

`quality.json` is the gate's interface for a program that integrates it, described by the JSON Schema
[schema/quality-v1.json](schema/quality-v1.json): the gate, its failed conditions, every finding with whether it fails
the gate and a fingerprint that survives the finding moving, the failing tests, coverage of new code, the suppressions
added, the build configuration edited, and how long each test command, linter and check took. Its `schema_version` is
raised on any change a reader could notice; a new optional field does not raise it, nor does a change to the words of
a finding's message or a failing test's detail.
The quality file is prose, whose wording may change in any release: read the JSON, not the Markdown. [The report as a contract](docs/quality-gate.md#the-report-as-a-contract) says more.

## Running the gate in a project

A project runs a release, pinned by its version and its sha256. Each
[release](https://github.com/DavidSiegl/octoflow-gate/releases) `v<version>` has two assets:
`octoflow-gate-<version>.tar.gz`, which holds `gate`, built for Linux x86_64, the JSON Schema in `schema/`, golden
quality files in both formats in `golden/`, and this README; and `octoflow-gate-<version>.tar.gz.sha256`, its sha256.
`gate` is one binary, which runs in the project's working tree:

```bash
v=<version> gate=$(mktemp -d)   # outside the working tree, which is the change
release=https://github.com/DavidSiegl/octoflow-gate/releases/download/v$v
curl -fsSL -o "$gate/gate.tar.gz" "$release/octoflow-gate-$v.tar.gz"
echo "<sha256>  $gate/gate.tar.gz" | sha256sum -c -
tar -xzf "$gate/gate.tar.gz" -C "$gate"
"$gate/gate" --base main --out quality.md
```

[ci/fetch-gate.sh](ci/fetch-gate.sh) does the first five lines from a pin file, as this repository's own builds do. A
merge into this repository's `main` that raises its version publishes that version's release; every release stays
published. Releases up to 0.6.0 are judged by `gate.py`, the gate's first form, in Python;
[docs/port-differences.md](docs/port-differences.md) lists where `gate` judges differently, for a project that raises
its pin from one of them.

The release's `gate` is linked against the GNU C library of the Jenkins agent that built it, and does not start on a
machine whose glibc is older; there, run [the release image](#the-release-image), or, on another platform, build it
from this repository at the release's tag:

```bash
cargo build --release --locked --manifest-path path/to/octoflow-gate/Cargo.toml --package gate
```

It runs the project's tests itself, with the commands its `gate.toml` lists as `[[test]]` (below), and judges the
JUnit and coverage reports they write. A CI that has already run the tests passes their reports instead, with
`--tests` and `--coverage`, and then no command runs.

It takes what it runs from the machine and the project: git 2.34 or later and gitleaks, always; ruff, mypy and
pymarkdown from `PATH`, which `uv run` points at a project's environment, and only for a project that tracks Python
or Markdown files; shellcheck, actionlint, clippy and rustfmt likewise, for shell scripts, GitHub workflows and Rust
files, and gofmt for Go files. The
flaky-tests, passes-at-base and surviving-mutants checks of a change to Python run pytest, pytest-randomly and mutmut
through the project's Python, which `gate.toml`'s `python` or `--python` names, `python3` without either; those of a
change to Rust run cargo-nextest and cargo-mutants, and the flaky-tests, passes-at-base and surviving-mutants checks of
a change to Go run go test and gremlins. golangci-lint, and the go tool it and gremlins run, come from `PATH` for a
project that tracks Go files; a Go project runs its tests with gotestsum
([Go tests and coverage](docs/quality-gate.md#go-tests-and-coverage)). uv, and go 1.23 or later, come from `PATH` for a
change that touches a uv project's `pyproject.toml` or `uv.lock`, or a Go module's code, `go.mod` or `go.sum`, which
they check are in step ([the gate](docs/quality-gate.md#the-gate)). osv-scanner comes from `PATH` for a project whose
`gate.toml` turns [advisories](docs/quality-gate.md#advisories) on.

A linter that is missing is a failed condition naming it, and for clippy that is a `cargo clippy --version` that
fails, as it does where rustup's `clippy` component is not installed; a check that cannot run is one of its own
findings. The rules of ruff, mypy, pymarkdown and mutmut come from the `pyproject.toml` beside the project's
`gate.toml`, and are the tools' defaults where there is none, as [whose rules judge a
change](docs/quality-gate.md#whose-rules-judge-a-change) says.

### The release image

Each release from 0.22.0 on also publishes `ghcr.io/davidsiegl/octoflow-gate:v<version>`, a Linux x86_64 image of
Debian 13 that holds the release's `gate` and what it runs: git, gitleaks, ruff, pymarkdown, shellcheck, actionlint,
golangci-lint, gotestsum, gremlins, cargo-nextest, cargo-llvm-cov, cargo-mutants and osv-scanner, a Rust through rustup
with clippy, rustfmt and llvm-tools, a Go, and uv with a Python 3.14 as `python3`. Its labels `io.github.davidsiegl.octoflow-gate.rust` and
`.go` name the Rust and Go versions; [ci/image/Containerfile](ci/image/Containerfile) pins the rest. The release notes
name the image by digest: pin that, as a project pins the tarball by its sha256.

The image judges alike wherever it runs, but it is a base, not every project's toolchain. mypy, pytest, pytest-randomly
and mutmut import the project's code, so they come from the project's own environment: run the gate under `uv run`,
which puts that environment first on `PATH`. A project whose `rust-toolchain.toml` names another Rust gets it from
rustup when it first runs as root, the container's user (rustup's home, `/usr/local/rustup`, is root's), and one whose
`go.mod` asks for a newer Go downloads it when it first runs; whatever else its tests need is the project's to add.
Either mount the project's checkout and take the toolchain the image has:

```bash
image=ghcr.io/davidsiegl/octoflow-gate:v<version>@sha256:<digest>
docker run --rm -v "$PWD:/src" -e UV_PROJECT_ENVIRONMENT=/tmp/venv "$image" uv run gate --base origin/main --out quality.md
```

or extend the image with what the project needs, and run that the same way:

```dockerfile
FROM ghcr.io/davidsiegl/octoflow-gate:v<version>@sha256:<digest>
RUN rustup toolchain install 1.92.0 --component clippy,rustfmt,llvm-tools
```

The container's working directory is `/src`, so a checkout mounted there is the change. It must hold the `--base`
commit: a shallow clone, as CI checks out by default, needs that commit fetched first. `--config`, `--out` and `--json`
name paths inside the container, so keep them under `/src`; the files the gate writes there belong to the container's
user, root unless `docker run --user` names another. That user needs a writable `HOME` and `CARGO_HOME`, and, for a
project on a Python other than the image's 3.14, a writable `UV_PYTHON_INSTALL_DIR` for uv to download it into
(`-e HOME=/tmp -e CARGO_HOME=/tmp/cargo -e UV_PYTHON_INSTALL_DIR=/tmp/uv-python`); it gets no Rust but the image's, so
extend the image for another. `UV_PROJECT_ENVIRONMENT` keeps the container's Python environment out of the checkout,
whose own `.venv` uv would otherwise replace with one for the container's Python.

## Settings: `gate.toml`

Which files are tests, which go with them, which hold expected output, which the complexity check leaves alone, which
take part in no dependency cycle, which duplicated-blocks leaves alone and the shortest block it reports, which further
files are build configuration, which files each linter reads, the checks' time budgets, the commands that run the
tests and where advisories come from, if at all: a `gate.toml` at the project's top level says each, or the file
`--config` names. Every key has a default, so a project without one is judged as the gate always judged: expected
output, for one, is a file under a `golden` directory inside `tests`, or a `.golden` file under `testdata`, as Go keeps
it; [the gate's settings](docs/quality-gate.md#the-gates-settings) lists them. An unknown key or a value of the wrong
kind exits 2.

octoflow's, for example:

```toml
# Its tests are where the defaults look: Rust's under engine/tests/, in tests.rs files and in #[cfg(test)] modules,
# its golden files under tests/golden/.

[build-config]
Jenkinsfile = "The quality job reads it from `main`, so this analysis ran without the edit."
"ci/gate.pin" = "A quality build takes the gate release from `main`'s pin, so this analysis ran without the edit."

# A script, since a command is an argv with the gate's environment and octoflow's test run sets variables of its own.
[[test]]
name = "cargo-nextest"
command = ["sh", "ci/rust-tests.sh"]
junit = ["target/nextest/ci/junit.xml"]
coverage = ["coverage-rust.xml"]

# The defaults, written out: a quality round's timeout is sized for them.
[budgets]
mutation = 600
base-run = 120
```

A CI that passes `main`'s `gate.toml` with `--config` judges by it and by the rules of the `pyproject.toml` beside it,
or by the tools' defaults where there is none, never by the change's own, so a change cannot loosen how it is judged:
put `main`'s `pyproject.toml`, if it has one, beside `main`'s `gate.toml`.

## License

MIT or Apache-2.0, at your option: [LICENSE-MIT](LICENSE-MIT), [LICENSE-APACHE](LICENSE-APACHE).
