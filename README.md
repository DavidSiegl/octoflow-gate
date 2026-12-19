<!-- The languages badge repeats the languages the first sentence below names, docs/quality-gate.md's "It reads
     Python, Rust and Go", and the card docs/social-preview.html draws: a change to one changes all four. The image badge repeats the image name ci/image.sh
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
changed since a base commit, then writes two reports. The quality file is Markdown for the person or agent who answers
it, and its first line is `GATE: OK` or `GATE: ERROR`. `quality.json` holds the same report as data for programs.

The gate was written for [octoflow](https://github.com/DavidSiegl/octoflow-ai), whose agents answer the quality file
in a loop. It works in any project and ships as one binary.

## What it judges

The gate judges the change, not the codebase. A linter finding on a line the change did not add is counted but does
not fail the gate, unless the change caused it (below). A check's finding either fails the gate (an `error`) or is
listed for the author to answer and the reviewer to weigh (a `warning`).

### Linters

The gate runs these linters and formatters, each over the files git tracks or does not ignore:

| Tool | Files |
|---|---|
| ruff, mypy, ruff format | Python |
| clippy, rustfmt | Rust, in each Cargo workspace |
| golangci-lint, gofmt | Go, in each Go module |
| pymarkdown | Markdown |
| shellcheck | shell scripts |
| actionlint | GitHub workflows |
| gitleaks | every file, for secrets |

A finding on a line the change added fails the gate. For a formatter, a finding is a hunk it would rewrite. So does a
finding of ruff, mypy, pymarkdown, shellcheck or actionlint on an older line that the same linter, run over the base,
did not have, as a mypy error at an untouched caller of a function whose signature the change altered. The gate also
fails when a linter is missing or fails, or when a Cargo workspace or Go module does not compile.

### Tests, coverage and lock files

These fail the gate:

- A failing test, from the JUnit reports of the project's tests.
- Coverage below 80% of the new lines to cover, the added lines the coverage reports list, when there are 20 or more.
  Branch outcomes count toward the percentage. The gate reads Cobertura, LCOV and Go coverage reports.
- A lock file the change leaves out of step with what it locks: `uv.lock` (`uv lock --check`), `go.mod` and `go.sum`
  (`go mod tidy -diff`), and `Cargo.lock` (clippy runs with `--locked`).

### Checks of what the change did

| Check | Finds | Fails the gate |
|---|---|---|
| `test-integrity` | tests the change weakened: skipped, an assertion that cannot fail, an error swallowed; also removed tests, fewer assertions, added tests with none, tests left out on other platforms, and expected values or golden files edited or deleted together with the code | yes, but those after "also" only to weigh |
| `test-sleeps` | calls that wait a fixed time, such as `time.sleep(0.5)`, the change adds to tests or test support | no |
| `cognitive-complexity` | functions the change takes over a cognitive complexity of 15; also functions it edits whose score it raises by 8 or more below that | yes, but those after "also" only to weigh |
| `dependency-cycles` | imports the change adds that close a cycle between the project's Python or Rust modules | yes |
| `import-layers` | imports the change adds between the project's Python or Rust modules that `gate.toml`'s `[layers]` rules forbid; off without rules | yes |
| `doc-references` | links and backticked paths in the tree's Markdown that named a file the change renamed or deleted | yes |
| `doc-names` | backticked names of functions, methods and types in doc comments, docstrings and Markdown that the change removed or renamed | no |
| `never-ran` | tests the change adds or edits that no JUnit report lists; also ones that ran skipped, and projects whose tests the gate could not judge because it could not read their manifest | yes, but those after "also" only to weigh |
| `duplicated-blocks` | blocks of code the change adds that the tree already holds, or that it adds twice, names and literals aside | no |
| `slow-tests` | tests the change adds or edits that ran longer than `gate.toml` allows, 5 seconds by default | no |
| `flaky-tests` | tests the change adds or edits that pass in one order and fail in another | no |
| `passes-at-base` | tests the change adds or edits that pass without the rest of the change | no |
| `misses-change` | tests the change adds or edits that run none of the code it adds or edits, by their coverage | no |
| `surviving-mutants` | mutants of the functions the change edits that no test kills | no |
| `vague-names` | names the change binds that fit anything, such as `data` or `raw_info` | no |
| `untested-edit` | code edits with no test added or edited | no |
| `generated-edit` | hand edits to Python, Rust or Go files a tool generated, by `// Code generated ... DO NOT EDIT.` or a comment opening with `@generated` or `This file is @generated` in their first 5 lines, unless the change also edits what `gate.toml`'s `[generated]` names as their source; the linters but gitleaks, the other checks and coverage leave such files out | no |
| `declared-dependencies` | runtime dependencies the change adds to a `pyproject.toml` or a `Cargo.toml` that no code imports, and imports it adds to Python code of packages the project does not declare | no |
| `advisories` | known vulnerabilities, from OSV's database, in the package versions the change's lock files bring in; off unless `gate.toml` turns it on | no |
| `licenses` | package versions the change's lock files bring in under a license `gate.toml`'s allow list does not take, from deps.dev; off unless `gate.toml` turns it on | no |

Go gets every check but `dependency-cycles`, since Go's compiler refuses import cycles itself, `import-layers`, which
golangci-lint's `depguard` covers, and `declared-dependencies`, since `go mod tidy -diff` judges a module's
requirements. Rust gets every check but `flaky-tests`. `slow-tests` and `never-ran` need JUnit reports.

The quality file also lists, without judging them, the suppressions the change adds, the build configuration it edits,
what its edits to `gate.toml` and to ruff's, mypy's, pytest's, coverage's and mutmut's settings in `pyproject.toml`
loosen, and the packages it adds, removes or moves to another version in its lock files.

[docs/quality-gate.md](docs/quality-gate.md) says what each of these judges and why.

## Running it

```bash
gate --base REV [--config GATE_TOML] [--tests JUNIT]... [--coverage XML]... [--out FILE] [--json FILE]
     [--mutation-budget SECONDS] [--base-run-budget SECONDS] [--test-reach-budget SECONDS]
     [--test-contexts COVERAGE] [--python PATH]
```

`--base` names the commit the change is measured from. The change is the working tree of the git repository around
the current directory. The gate writes the quality file to `--out`, or to standard output without it. It writes
`quality.json` to `--json`, or beside `--out`'s file, its `.md` replaced by `.json` or `.json` added (`quality.md` gives
`quality.json`). It writes each file whole or not at all. `gate --help` describes each option, and `gate --version`
prints `gate <version>`.

| Exit status | Means |
|---|---|
| 0 | `GATE: OK` |
| 1 | `GATE: ERROR` |
| 2 | it could not judge the change, and the report says `GATE: UNJUDGED` and why; or its arguments were wrong, or it could not write the report, and it wrote neither file |
| 130 | Ctrl-C, SIGTERM or SIGHUP stopped it; it wrote neither file |

The gate runs the project's tests itself, with the `[[test]]` commands of its `gate.toml` (below), and reads the
JUnit and coverage reports they write. A CI that already ran the tests passes their reports with `--tests` and
`--coverage` instead, and the gate runs no test command.

### Reading the report from a program

Read `quality.json`, not the quality file, whose wording may change in any release. The JSON Schema
[schema/quality-v2.json](schema/quality-v2.json) describes it. It holds the verdict, the failed conditions, every
finding with whether it fails the gate and a fingerprint that survives the finding moving, the failing tests, the
coverage of new code, the suppressions added, the build configuration edited, how long each test command, linter
and check took, and the change's metrics: its size, the cognitive complexity of the functions it changes before and
after, what the mutation tools made of their mutants, and the lines it duplicates. The metrics judge nothing. For a
change the gate could not judge, exit status 2, it holds only `schema_version`, `gate` `"UNJUDGED"`, `gate_version` and
the `reason`. Releases before 0.29.0 write `schema_version` 1, which
[schema/quality-v1.json](schema/quality-v1.json) describes, and no report on exit status 2.

A change a reader could notice raises `schema_version`. A new optional field does not, and neither does new wording in
a finding's message or a failing test's detail. [The report as a
contract](docs/quality-gate.md#the-report-as-a-contract) says more.

## Running the gate in a project

Pin a [release](https://github.com/DavidSiegl/octoflow-gate/releases) by its version and sha256. Each release
`v<version>` has four assets, a tarball and its sha256 for each machine:

- `octoflow-gate-<version>.tar.gz` holds `gate`, a static binary for Linux x86_64, the JSON Schema in `schema/`, golden
  quality files in both formats in `golden/`, and this README with every file it links to: the docs of `docs/` it
  links, the licenses, and the two files of `ci/` named below.
- `octoflow-gate-<version>-aarch64.tar.gz`, from 0.30.0, holds the same with `gate` a static binary for Linux aarch64
  (arm64). Releases before 0.30.0 have none: on aarch64, an older release, or the x86_64 gate run under emulation, is
  fetched by the steps below with the plain tarball's name, not by ci/fetch-gate.sh, which asks for this one there.
- `octoflow-gate-<version>.tar.gz.sha256` and `octoflow-gate-<version>-aarch64.tar.gz.sha256` hold their sha256s.

Pin the sha256 of the tarball for the machine the gate runs on, as `uname -m` names it: the plain one on `x86_64`, the
`-aarch64` one on `aarch64`. A project whose builds run on both pins per machine. Unpack it outside the working tree,
which is the change, and run `gate` in the project:

```bash
v=<version> gate=$(mktemp -d)
release=https://github.com/DavidSiegl/octoflow-gate/releases/download/v$v
curl -fsSL -o "$gate/gate.tar.gz" "$release/octoflow-gate-$v.tar.gz"   # on aarch64: octoflow-gate-$v-aarch64.tar.gz
echo "<sha256>  $gate/gate.tar.gz" | sha256sum -c -
tar -xzf "$gate/gate.tar.gz" -C "$gate"
"$gate/gate" --base main --out quality.md
```

A project without a `gate.toml` can start from the one `"$gate/gate" init` writes, run anywhere in its checkout: a
`[[test]]` for each kind of project the files at the top level show (Rust, Python with pytest configured, Go,
JavaScript), each writing the JUnit and coverage reports the gate judges where the kind has them, and for Rust the
nextest profile its command runs, `.config/nextest.toml`. It replaces no file: it prints `written <path>` or
`kept <path>` for each, and exits 0 when it wrote `gate.toml`, 1 when one was there, writing nothing then, and 2 on an
error, such as outside a git checkout. Its comments name the tools each command needs; check its guesses before
committing it.

[ci/fetch-gate.sh](ci/fetch-gate.sh) does the first five lines from a pin file, as this repository's builds do,
downloading the tarball for `uname -m`. A merge into `main` that raises the version publishes that version's release,
and every release stays published.
Releases up to 0.6.0 ran `gate.py`, the gate's first form, in Python. For a project that raises its pin from one of
them, [docs/port-differences.md](docs/port-differences.md) lists where `gate` judges differently.

The release's `gate` is statically linked from 0.30.0, so it runs on any Linux x86_64 or aarch64, whatever its libc.
On another platform, build it from this repository at the release's tag:

```bash
cargo build --release --locked --manifest-path path/to/octoflow-gate/Cargo.toml --package gate
```

### What it needs on the machine

The gate finds each tool on `PATH`, but for those the table says come from the project's Python. `uv run` puts a uv
project's environment first on `PATH`.

| Tool | Needed for |
|---|---|
| git 2.34 or later, gitleaks | every project |
| ruff, mypy | Python files |
| pymarkdown | Markdown files |
| shellcheck, actionlint | shell scripts, GitHub workflows |
| cargo with clippy and rustfmt, cargo-nextest, cargo-mutants | Rust files |
| go, gofmt, golangci-lint, gremlins | Go files; a Go project runs its tests with gotestsum ([Go tests and coverage](docs/quality-gate.md#go-tests-and-coverage)) |
| go 1.23 or later | a change to a Go module's code, `go.mod` or `go.sum`, for `go mod tidy -diff` |
| pytest, pytest-randomly, mutmut | a change to Python, in the project's Python: `gate.toml`'s `python`, `--python`, or `python3` |
| deptry | a change that adds a dependency or a line of code to a Python project, in the project's Python |
| cargo-machete | a change that adds a dependency to a crate's `Cargo.toml` |
| uv | a change to a uv project's `pyproject.toml` or `uv.lock` |
| osv-scanner | a project whose `gate.toml` turns [advisories](docs/quality-gate.md#advisories) or [licenses](docs/quality-gate.md#licenses) on |

A missing linter is a failed condition naming it. For clippy, a failing `cargo clippy --version` counts as missing,
as it does where rustup's `clippy` component is not installed. A check that cannot run says so in a finding of its
own.

The rules of ruff, mypy, pymarkdown and mutmut come from the `pyproject.toml` beside the project's `gate.toml`, or
are the tools' defaults where there is none ([whose rules judge a
change](docs/quality-gate.md#whose-rules-judge-a-change)).

### The release image

From 0.22.0, each release also publishes `ghcr.io/davidsiegl/octoflow-gate:v<version>`, a Linux x86_64 image of
Debian 13. It holds the release's `gate` and the tools it runs: git, gitleaks, ruff, pymarkdown, shellcheck,
actionlint, golangci-lint, gotestsum, gremlins, cargo-nextest, cargo-llvm-cov, cargo-mutants, cargo-machete and
osv-scanner; a Rust through rustup with clippy, rustfmt and llvm-tools; a Go; and uv with Python 3.14 as `python3`.
The labels `io.github.davidsiegl.octoflow-gate.rust` and `.go` name the Rust and Go versions, and
[ci/image/Containerfile](ci/image/Containerfile) pins the rest. The release notes name the image by digest. Pin that
digest, as a project pins the tarball by its sha256.

The image does not hold every project's toolchain. mypy, pytest, pytest-randomly and mutmut import the project's code,
and deptry reads what the project's Python has installed, so they must come from the project's own environment: run the
gate under `uv run`. A project whose `rust-toolchain.toml` names another Rust gets it from rustup on its first run as
root, and a `go.mod` that asks for a newer Go downloads it on the first run. Anything else the tests need, the project
adds.

Mount the project's checkout and use the image's toolchain:

```bash
image=ghcr.io/davidsiegl/octoflow-gate:v<version>@sha256:<digest>
docker run --rm -v "$PWD:/src" -e UV_PROJECT_ENVIRONMENT=/tmp/venv "$image" uv run gate --base origin/main --out quality.md
```

Or extend the image with what the project needs, and run that the same way:

```dockerfile
FROM ghcr.io/davidsiegl/octoflow-gate:v<version>@sha256:<digest>
RUN rustup toolchain install 1.92.0 --component clippy,rustfmt,llvm-tools
```

Running the image:

- The working directory is `/src`, so a checkout mounted there is the change. It must hold the `--base` commit, so a
  shallow clone needs that commit fetched first.
- `--config`, `--out` and `--json` name paths inside the container, so keep them under `/src`.
- The files the gate writes belong to the container's user: root, unless `docker run --user` names another.
- Another user needs a writable `HOME` and `CARGO_HOME`, and, for a Python other than 3.14, a writable
  `UV_PYTHON_INSTALL_DIR` (`-e HOME=/tmp -e CARGO_HOME=/tmp/cargo -e UV_PYTHON_INSTALL_DIR=/tmp/uv-python`). It
  cannot install another Rust, since rustup's home, `/usr/local/rustup`, is root's: extend the image for one.
- `UV_PROJECT_ENVIRONMENT` keeps the container's Python environment out of the checkout. Without it, uv replaces the
  checkout's `.venv` with one for the container's Python.

## Settings: `gate.toml`

A `gate.toml` at the project's top level, or the file `--config` names, sets:

- which files are tests, test support and golden files (expected output);
- which files the complexity, dependency-cycles, duplicated-blocks, doc-references and doc-names checks leave alone,
  the rise in complexity the complexity check weighs, and the shortest block duplicated-blocks reports;
- which of the project's modules may not import which (`[layers]`);
- which files a tool generates, and from which, so that an edit of both is a regeneration (`[generated]`);
- further files to note as build configuration;
- the files each linter reads;
- the time budgets of the mutation, base-run and test-reach checks (`--mutation-budget`, `--base-run-budget` and
  `--test-reach-budget` replace them), and how long a test may run before slow-tests reports it;
- the project's Python;
- the commands that run the tests;
- whether advisories are checked, and where their database comes from;
- which licenses the packages a change brings in may have.

Every key has a default, so a project without a `gate.toml` is judged as the gate always judged. For example, golden
files default to those under a `golden` directory inside `tests`, and Go's `.golden` files under `testdata`. [The
gate's settings](docs/quality-gate.md#the-gates-settings) lists every key. An unknown key or a value of the wrong type
exits 2. `gate init` writes a starter, with keys the same release reads ([above](#running-the-gate-in-a-project)).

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

A change cannot loosen how it is judged when CI passes `main`'s `gate.toml` with `--config`. The gate then takes its
rules from the `pyproject.toml` beside that file, or the tools' defaults, and never from the change's own. So put
`main`'s `pyproject.toml`, if it has one, beside `main`'s `gate.toml`.

## License

MIT or Apache-2.0, at your option: [LICENSE-MIT](LICENSE-MIT), [LICENSE-APACHE](LICENSE-APACHE).
