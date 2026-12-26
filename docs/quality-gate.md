# Quality gate

What `gate` judges and why: the [gate](#the-gate) itself, its [Rust tests and
coverage](#rust-tests-and-coverage), a Go project's [tests and coverage](#go-tests-and-coverage), how it [reads Rust,
Python and Go](#reading-the-source),
[whose rules judge a change](#whose-rules-judge-a-change), and [the report as a contract](#the-report-as-a-contract)
with the programs that read it back. [README.md](../README.md) and [usage.md](usage.md) say how
to run it in a project.

The quality file is for whoever answers it, the change's author, a person or an agent, and for whoever reviews the
answer; `quality.json` is for programs. The gate was written inside
[octoflow](https://github.com/DavidSiegl/octoflow-ai), whose orchestrator has one agent answer the quality file and
another review the answer, and where a decision was made on octoflow's pull requests and measurements, this document
cites them as that decision's history.

## The gate

`gate --base REV` judges the change from `REV` to the working tree and writes the quality file:

```bash
gate --base main --out quality.md
```

The working tree it judges is the files git tracks and those it neither tracks nor ignores: a file not yet added
counts as one the change adds, so a change judged before it is committed is judged as it would be committed. The gate
lists that tree once, before the tests run, and every check takes the list: the linters read it, the changed lines are
diffed from it, and the tools that run in a copy get a copy of it. A file the tests write is not judged, and git's own
index is left as it was. An untracked directory that holds a repository of its own goes into the copies whole, as a
submodule does, and adds no changed line, as `git add` would add it as one entry, not its files. So whatever a tree
leaves neither tracked nor ignored is judged: a virtual environment or `node_modules/` is linted, a `mutants/` a local
mutmut run left fails the gate as mutmut state the change commits (below), a `quality.md` an earlier run wrote is
linted, and a `Cargo.lock` cargo wrote makes clippy run `--locked`. Ignore such files in `.gitignore`.

`gate` is one binary, which a release ships built ([README.md](../README.md), "Running the gate in a project"); it runs
in the tree it judges, and reads the tree's Rust, Python and Go [itself](#reading-the-source). The tools it runs it
finds on `PATH`, git 2.34 or later among them, but for the judged project's Python, in which that project's pytest,
pytest-randomly and mutmut are installed: `--python PATH` names it, else the `python` key of [the
settings](#the-gates-settings), else it is `python3`.

It first runs the tests, with the commands the project's `gate.toml` lists as `[[test]]`
([running the tests](#running-the-tests)). This repository's lists one, `cargo llvm-cov nextest`, which runs the
workspace's tests and measures their coverage and takes [cargo-llvm-cov and
cargo-nextest](#rust-tests-and-coverage).

### The linters

The gate runs eleven linters over the working tree's files outside `mutants/` (below), each over the files it reads, and
keeps the findings on lines the change adds, and the lineless ones on files it touches. Findings on older lines are
counted, never listed and never held against the change, so the gate judges the change rather than the codebase, but for
those the change caused there, which the base did not have (below). Every linter but gitleaks also drops its findings on
a Python, Rust or Go file a tool generated, as [reading the source](#reading-the-source) tells one, as golangci-lint
does: such a file is fixed in what the tool generates it from, and a hand edit to it is [generated
edit](#generated-edit)'s to weigh. gitleaks keeps them, since a secret is one wherever it is pasted. The files in the
table are each linter's default, which a project's [settings](#the-gates-settings) can replace.

A finding of ruff, mypy, pymarkdown, shellcheck or actionlint on an older line can still be the change's: a mypy error
at an untouched caller of a function whose signature it altered, ruff's F401 on an `import` whose last use it removed.
So each of these five linters with such a finding runs once more, over a copy of the base, with the same rules, copied
to the same place in the copy, and the same files as at the head, each base file taken or left by the path the change
gives it, renamed or not; a linter with no finding off the added lines starts no such run. Nothing else of the working
tree goes into the copy, so a report a linter writes stays there. The copy has no `.git`, but for an empty one while
actionlint runs, which looks up the local workflows and actions a `uses:` names only in a tree that has one, and the
copy's path in what it says is read as the working tree's. Where it fails so, as on a `.github/actionlint.yaml` of the
base's that it cannot parse, it runs again without the `.git`, and old findings on such a `uses:` then count as the
change's. A finding off the added lines fails the gate when the base had fewer findings of its
[fingerprint](#the-report-as-a-contract) (path, rule and message without its digits, so a finding that moved still
matches) than the working tree has, on added lines or not. Where the base had some, every finding of that fingerprint
fails, none being guessed to be the new one, and its message ends by saying how many the base had. When in doubt the
gate does not fail: a base run that cannot be made, as when the copy fails, the rules cannot be copied into it or the
linter fails over the base, is a `linters-at-base not-run` finding to weigh naming the linter, whose older findings are
then only counted. So, for ruff, mypy and actionlint, whose findings in a file depend on what other files hold (modules,
or the local workflows, actions and sourced scripts a workflow uses), is a copy that may lack a file the working tree
has: a submodule, at the base or the working tree, whose checkout in the working tree has files, or a file the base
tracks and they lint that the copy lacks, as a link to a file git does not track. For ruff and mypy so is, at any depth
outside the directories below, a Python file git ignores in the working tree, such as a generated module, an ignored
link to a directory, or an ignored directory that cannot be read. For actionlint so is [a link a workflow leads
to](#links-a-workflow-leads-to). For pymarkdown and shellcheck only the findings on a file the copy lacks are counted.
`timings` gives the base runs as the step `linters-at-base`. clippy and golangci-lint are not compared, as their base
run would be a second build, nor gitleaks and the formatters.

What git ignores where a tool installs packages keeps no comparison off, as its Python is taken for none of the
project's modules:

- a virtual environment (a directory holding `pyvenv.cfg`) or a conda environment (one holding `conda-meta/`), or a link
  to either;
- a directory named `.pixi`, `node_modules` or `.direnv`, but not a link of that name;
- a link into `/nix/store`, such as the `result` of `nix build`, but not one named `*.py` or `*.pyi`;
- the directory `CARGO_HOME` names in the gate's environment, when it lies in the tree. A cargo home there that the
  variable does not name counts as any other ignored directory.

A project can still import from such a place: through a setting such as mypy's `mypy_path`, or with none by the place's
own name, as `from gen.proto import foo_pb2` does where `gen` links to generated modules in `/nix/store`. The base's copy
lacks those modules, so an older finding that rests on them can fail a change that did not cause it.

| Linter | Files | Rules |
|---|---|---|
| ruff | `**/*.py` | `[tool.ruff.lint]` in `pyproject.toml` |
| mypy | what `[tool.mypy]` names in `files`, `packages` or `modules`, here `crates/gate/src`; where it names none, or without rules, `**/*.py` | `[tool.mypy]` |
| pymarkdown | `**/*.md` | `[tool.pymarkdown]` |
| shellcheck | `**/*.sh` | its defaults |
| actionlint | `.github/workflows/*.yml`, `*.yaml` | its defaults |
| clippy | `**/*.rs` and `**/Cargo.toml`, in each Cargo workspace, here the one at the top level | the workspace's `[lints]` and `clippy.toml` |
| golangci-lint | `**/*.go` and `**/go.mod`, in each Go module | the module's `.golangci.yml`, `.yaml`, `.toml` or `.json`, the nearest inside the tree |
| gitleaks | `**/*` | `.gitleaks.toml` and `.gitleaksignore` at the top level, else its default rules |
| rustfmt | `**/*.rs` | the `rustfmt.toml` or `.rustfmt.toml` nearest the file, the edition its package's `Cargo.toml` says |
| ruff-format | `**/*.py` | `[tool.ruff.format]` in `pyproject.toml` |
| gofmt | `**/*.go` | none |

ruff's rules include the coding rules the agents are given as prose that a linter can apply, so that every harness
gets them, every time: a docstring on every public module, class, method and function (`D100`-`D104`, `D106`,
presence only, since the repository's docstrings are prose rather than a convention). A blind
`except Exception` (`BLE001`) is in ruff 0.17's default rules, which `extend-select` adds to and a `select` would
drop; an `except` that does nothing (`S110`, `S112`) and `subprocess.run` without `check` (`PLW1510`) come with the
`S` and `PLW` rules it selects. `D105` and `D107` are not selected: a class's docstring documents its magic methods
and its `__init__`. Which rule to mechanize next is a question for the run metrics: the findings that recur.

clippy runs as `cargo clippy --workspace --all-targets --message-format=json -- --cap-lints warn` in each workspace, its
tests and examples included, and with `--locked` where the working tree holds the workspace's `Cargo.lock`, so that it
judges the versions the change commits and never rewrites the file. Which lints are on is the workspace's own choice, as
ruff's rules are the project's; the gate caps each at warn, so that a lint at `deny` or `forbid`, which would fail its
crate's build and stop cargo before the crates after it, is a finding like the rest. The cap also lets an
`#[allow(...)]` override a `forbid`, which rustc otherwise refuses, so such an allow silences its lint for the gate;
it is listed under the suppressions added only where its added line holds the allow itself, not a lint added inside an
existing wrapped `#[allow(` list. That gap is left open: this repository sets no lint to `forbid`, and a test command
that builds uncapped, as `cargo llvm-cov nextest` does, still fails such a workspace. The top-level
`Cargo.toml` sets its `[workspace.lints]`, which every member takes, to `warn` all the same, since rustc's
`unsafe_code` at `deny` would stop `cargo test`. Its
table adds to clippy's defaults the lints `main` passed when it was set, so that clippy found nothing on old lines. A
workspace that still
does not compile is a failed condition naming the compiler's first error in a tracked file, wherever it is, else
cargo's own: a change that deletes a function an old line calls breaks the build on no line it added. A linter
that outlives its timeout is killed with every process it started, such as cargo's rustc.

golangci-lint runs as `golangci-lint run --allow-serial-runners --output.json.path stdout --show-stats=false
--max-issues-per-linter 0 --max-same-issues 0 --issues-exit-code 1 --fix=false --path-mode abs ./...` in the directory
of each go.mod among its files, its tests included, but for a module the go tool leaves out of `./...`, as one under
`testdata` or `vendor` (`linted_module` in `crates/gate/src/golangci.rs`). Which linters it runs, and how, is the
module's own choice, as clippy's lints are the workspace's: the gate passes `--config` with the configuration
golangci-lint would find itself from the module's directory up, but no higher than the tree's top, or `--no-config`
where there is none (`config_flags`), so that a `.golangci.yml` above the tree or in the home directory, which no change
shows, cannot change the findings. Without one it runs its standard set (errcheck, govet, ineffassign, staticcheck,
unused). The gate asks for every finding, none held back as a repeat of another, and for exit status 1 on findings,
whatever the configuration says, and each is an `error` named by its linter, as `golangci-lint errcheck`. Code that does
not compile is a failed condition naming the type checker's first error, as clippy's is, since golangci-lint places it
at the package clause, on no line the change added. A module with no Go file of its own, its code all in modules nested
in it, has nothing to lint (exit status 5). A run that exits with any other status but 0 or 1, or prints no JSON report,
as for a configuration it cannot read, is a failed condition quoting what it said. A configuration it looks for, from
the module's directory up, that cannot be stat'ed, as a link to itself, is one naming the file and the error, and
golangci-lint is then not run on that module: the one above would decide in its place. Another golangci-lint running
with the same `TMPDIR`, where golangci-lint keeps its lock, as another gate's on a CI agent whose executors share one,
makes it wait for that one to finish, within its timeout, rather than fail with "parallel golangci-lint is running".

gitleaks looks for secrets, such as an API key or a private key, in the files as the working tree holds them, not in
git's history. It scans a directory rather than a list of files, so it runs as `gitleaks dir . --config FILE --redact
--report-format json --report-path - --exit-code 0` in a copy of the files it reads, made in a directory of the gate's
own under the system's temporary directory (`crates/gate/src/gitleaks.rs`), of hard links where that shares the tree's
filesystem and a full copy otherwise; a symbolic link is not followed, as gitleaks does not follow one. Which secrets it
looks for is the project's own choice, as clippy's lints are the workspace's: `--config` names the `.gitleaks.toml` at
the tree's top, else a configuration of gitleaks' default rules, so that a `GITLEAKS_CONFIG` the gate inherits, which no
change shows, cannot change the findings. A `.gitleaks.toml` or `.gitleaksignore` that cannot be stat'ed, as a link to
itself, is a failed condition naming it, and gitleaks does not run. The fingerprints the `.gitleaksignore` at the top
lists are left out, and an edit to either file is noted under build configuration. Each finding is an `error` named by
its rule, as `gitleaks aws-access-token`, its message the rule's description and then the finding's fingerprint, as
``(fingerprint `notes.txt:aws-access-token:2`)``, the line a `.gitleaksignore` takes to leave it out: the secret is
redacted, and no finding quotes it, nor does the listing of a `gitleaks:allow` line; a line that holds another
suppression, as `# noqa`, is quoted under suppressions added as any is, a secret on it included. The judged
`.gitleaks.toml` and `.gitleaksignore` apply whatever files `[linters]` narrows gitleaks to, but a file the
`.gitleaks.toml` extends by `[extend] path` is read from the copy, so narrowed globs must take it in. A run that exits
with any status but 0, or prints no JSON report, is a failed condition quoting what it said.

rustfmt, ruff-format and gofmt are formatters, run because a line no formatter has seen is noise in every later diff of
its file, once a formatter is run over it. Each is asked what it would rewrite (`rustfmt --check`, `ruff format --check
--diff`, `gofmt -d`), and each hunk of that rewrite is one `error` named by the formatter, as `rustfmt: would reformat
lines 3 to 5`. The finding lies at the first of the hunk's lines that the change added, so that a rewrite reaching an
added line fails the gate, and at the hunk's first line otherwise, where it is only counted; a line it would insert
counts the two either side of it. A line rustfmt says it cannot format, an `error[internal]` such as trailing
whitespace it leaves behind, is one `error` at that line too, as `rustfmt: cannot format line 2: left behind trailing
whitespace`. A file whose text rustfmt would leave but whose line ends it would change, by its configuration's
`newline_style`, is one `error` at the first added line that ends otherwise, as `rustfmt: would change the file's line
ends`, or counted with the older findings when none does. rustfmt runs as `cargo fmt` would: each file with its
package's edition (the nearest `Cargo.toml` above it with a `[package]`, inheriting `[workspace.package]`'s; 2015,
Cargo's default, without one or when the nearest cannot be read), and with the `.rustfmt.toml` or `rustfmt.toml` nearest
it within the tree, passed as `--config-path`, else `/dev/null`, so that a configuration above the tree or the user's
own under `~/.config/rustfmt`, which no change shows, cannot change the findings; a module with a configuration of its
own is judged by that one alone, where `cargo fmt` would format it by its crate root's, so that each file has one form
that passes; an edit to one in the tree is noted under build configuration. ruff's formatter takes the `pyproject.toml`
whose rules decide, as ruff's linter does. gofmt leaves out what the go tool leaves out of a module's packages: a file
under a `testdata` or `vendor` directory, or one whose name starts with `.` or `_`, where a project keeps Go that need
not parse. A file the formatter cannot read, as one that does not parse, is a failed condition quoting what it said, and
so is a run that says it would rewrite something and prints nothing the gate can read; a project that tracks a file that
does not parse on purpose leaves it out of the formatter's files in its settings. So is each `.rustfmt.toml`,
`rustfmt.toml` or `Cargo.toml` that could decide a file's settings above and cannot be stat'ed, for a reason other than
not being there (a loop of links, an I/O error, a directory without search permission), naming it and the error: rustfmt
is then run on no file, since which settings judge them cannot be told. One that is not there, a dangling link included,
is passed over as described above. A warning, as rustfmt's for an option of its configuration only nightly takes, is not
one.

What a change leaves unfinished, a stub or a debugging leftover, has no check of the gate's own: the linters have the
lints, and a linter's finding on a line the change adds fails the gate. A project switches them on in its own rules,
clippy's in `[workspace.lints.clippy]`, ruff's in `extend-select` and golangci-lint's in `linters.enable`:

| Leftover | clippy | ruff | golangci-lint |
|---|---|---|---|
| A stub | `todo` for `todo!()`, `unimplemented` for `unimplemented!()` | none | none |
| A debugging call | `dbg_macro` for `dbg!` | `T10` for `breakpoint()`, `pdb.set_trace()` and their imports | none |
| A print | `print_stdout`, `print_stderr` | `T20` for `print` and `pprint` | `forbidigo` for `fmt.Print`, `print` and `println` |
| A `TODO` or `FIXME` comment | none | `FIX`, also `XXX` and `HACK` | `godox`, also `BUG` |

None of them finds a body of only `pass` or `...`, a `raise NotImplementedError` or a Go `panic("TODO")`, which an
abstract method or a test double may rightly hold. A print is a leftover only where printing is not what the code is
for, so the print lints suit a library, with the files that print by design left out (ruff's `per-file-ignores`, an
`#[allow(clippy::print_stdout, reason = "...")]` on a module). This repository takes `dbg_macro`, `todo` and `unimplemented`, and `T10`, `T20` and `FIX`,
with `T201` left out for the gate's own Python, scripts that answer it on stdout.

Nor has the gate a check of its own for a function's size, unsafe code, an error thrown away or a public item without
docs: these too are lints, which a project switches on where it does the leftovers' lints, with rustc's own, as
`missing_docs`, in `[workspace.lints.rust]` rather than `[workspace.lints.clippy]`:

| Measure | clippy | ruff | golangci-lint |
|---|---|---|---|
| A function's size | `too_many_lines` (over 100), `too_many_arguments` (over 7, on by default) | `PLR0915` (over 50 statements), `PLR0913` (over 5 arguments) | `funlen`, `revive`'s `argument-limit` |
| Unsafe code | rustc's `unsafe_code`, `undocumented_unsafe_blocks` for one without a `// SAFETY:` comment | `S`, as for `eval`, `pickle` and a shell | `gosec` |
| An error thrown away | `let_underscore_must_use` for `let _ =` | `S110` for an `except` that does nothing, `BLE001` for a blind `except Exception` | `errcheck` |
| A public item without docs | rustc's `missing_docs`, on what a crate exports | `D100`-`D107` | `revive`'s `exported` |

This repository takes `too_many_lines`, `too_many_arguments`, `let_underscore_must_use`, `unsafe_code` and
`missing_docs`, and ruff's `PLR0915`, `PLR0913`, `S`, `BLE001` and `D100`-`D104` and `D106`, without `D105` and `D107`
as said above, each at its default limit. A must-use value it throws away on purpose says why, as
`#[expect(clippy::let_underscore_must_use, reason = "...")]`, and an `unsafe` block as
`#[allow(unsafe_code, reason = "...")]`. It has no Go, so no golangci-lint configuration.

The gate runs each linter as a process, found on `PATH`, and actionlint as one for each workflow, since a single one
over several reports a broken local action or a missing reusable workflow at only some of its uses, not the same ones
each time. In this repository ruff, mypy and pymarkdownlnt are in uv's `dev` group, and `scripts/gate` starts the gate
with `uv run`, which puts them there, ruff's formatter with ruff; shellcheck, actionlint, cargo, clippy and rustfmt come
from the machine, in Jenkins the agent image, and so do go, gofmt and golangci-lint. gitleaks comes from the machine
where it is on `PATH`, else `ci/install-tools.sh` downloads it, pinned, as Jenkins's agent image has none.

#### Links a workflow leads to

actionlint reads the local workflows and actions a `uses:` names, and has shellcheck follow the files a `run:` step
sources, whatever they are named. So its comparison is also off when the base tracks a link, outside the workflows
actionlint takes, for which all of this holds:

- it leads nowhere in the copy, and the working tree has something at its path;
- the working tree has something where the base's link leads, taken from the link's place there, whatever that is;
- a searched file names it. Searched are the workflows, then every tracked file whose own name a searched file holds,
  whatever its extension, in the copy and in the working tree: the first mebibyte of each, and of a link both the path
  it holds and what it leads to.

A file names a link when the last component of the link's path stands in it between characters other than ASCII letters,
digits, `.`, `_`, `-`, `+` and `@`, wherever that is and whatever it means there, so a common name, as `docs`, can turn
the comparison off for nothing. A file or link whose name holds any other character, as a space, counts as named always,
and so does a link named `action.yml` or `action.yaml`, which a `uses:` reads by its directory's path.

Nothing is parsed, so two ways to write a name are missed: in pieces, by a shell's quotes, as `lib'.inc'`, and with a
YAML escape in it or right before it, as `"source\tshared/lib.inc"`. So is a name past a file's first mebibyte. Where a
workflow leads to a link by such a name alone, an older finding that rests on what is behind it can fail a change that
did not cause it.

It can too where a change re-points a link whose old target went through another tracked link, and leaves nothing at
that other link's path, as by deleting it, replacing a directory above it by a file, or re-pointing it to a path that
does not exist. The other link then does not count, and the old target is not found through it, so the first does not
either, though the file itself may still be in the working tree and the workflow reach it by the new path. Where the
change leaves something else at the other link's path, that link still counts by the rule above.

### The checks

After the linters come the checks in the table below, in its order, which judge what the change did rather than how
the tree reads. Each either fails the gate or only reports: a failing check's findings are issues,
like the linters', listed as `error`, and a reporting check's are findings to weigh, listed as `warning`, which the
author answers and the reviewer judges without the gate failing. A failing check may weigh some of its rules
instead, as `test-integrity` does for what a spec can ask for. Either kind is listed wherever it is,
not only on added lines, and names the check that raised it. A check that cannot run says so as one of its
findings, so a failing check that cannot run fails the gate.

A gate that has already failed skips `flaky-tests`, `surviving-mutants`, `passes-at-base` and `misses-change`. Their
findings fail nothing, so nobody must answer them to pass, and their runs can take most of the time a build has. Any
failed condition known before their turn skips all four: a linter's, a lock file's, a failing test or one that could not
be judged, coverage below the minimum, or a failing check's before them in the table. A failing test is no exception,
though `flaky-tests` might have explained it: its hint then comes once the rest passes. The quality file says under its
first sentence that they were skipped and why, and quality.json in `timings.skipped`. Only `advisories` and `licenses`
fail the gate after them, when they cannot run, and that skips nothing.

The gate reads the change without what the tree holds under `mutants/`, mutmut's state (`Change::from_tree` in
`crates/gate/src/judge.rs`), and every part of it reads that one change: no linter finding, suppression, line end or
coverage counts there, no check selects a test, a function or a changed line there, or counts an edit there as a change
to the code, and a file moved out of it counts as added. A change that adds or edits files there, or moves files into
it, fails the gate with one condition naming them, since a committed `mutants/` is always mutmut's scratch state
committed by accident. Deleting such files is no fault.

| Check | Fails? | Finds |
|---|---|---|
| `test-integrity` | yes, but for removed tests, fewer assertions, tests with no assertion, changed expected values and Rust and Go tests left out on other platforms | tests the change weakened, in test files (by default `tests/**`, `test_*.py`, `*_test.py`; Rust's below) |
| `test-sleeps` | no | calls that wait a fixed time the change adds to test code or to files that go with the tests |
| `cognitive-complexity` | yes, but for a rise below the limit | functions the change edits or adds that it takes over a cognitive complexity of 15, and functions it edits whose score it raises by `complexity.growth`, 8 by default, without taking them over |
| `dependency-cycles` | yes | imports the change adds that close a cycle of imports between the project's Python or Rust modules |
| `import-layers` | yes, and off unless the settings hold `[layers]` rules | imports the change adds between the project's Python or Rust modules that a rule of the settings forbids ([import layers](#import-layers)) |
| `duplicated-blocks` | no | blocks of code the change adds that the tree already holds, or that it adds twice, names and literals aside |
| `doc-references` | yes | links and backticked paths in the tree's Markdown files that named a file of the tree at the base and lead nowhere now |
| `doc-names` | no | backticked names of functions, methods and types in doc comments, docstrings and Markdown that the change removed or renamed |
| `never-ran` | yes, but for skipped tests, unreadable manifests, Python tests no command is marked to judge and the warning at a Rust test told from a module of its name by names alone | tests the change adds or edits that the JUnit reports show never ran: listed by none, or skipped |
| `slow-tests` | no | tests the change adds or edits that the JUnit reports show running longer than gate.toml allows, 5 seconds by default |
| `flaky-tests` | no | tests the change adds or edits that pass in one order and fail in another |
| `surviving-mutants` | no | changes to the functions the change edits that no test notices |
| `passes-at-base` | no | tests the change adds or edits that pass without the rest of the change |
| `misses-change` | no | tests the change adds or edits that run none of the code it adds or edits, by their coverage |
| `vague-names` | no | names the change binds that fit anything, such as `data` or `raw_info` |
| `untested-edit` | no | a change that edits code and adds or edits no test |
| `generated-edit` | no | files a tool generated that the change edits by hand ([generated edit](#generated-edit)) |
| `declared-dependencies` | no | runtime dependencies the change adds that no code imports, and imports it adds of Python packages the project does not declare ([declared dependencies](#declared-dependencies)) |
| `advisories` | no, and off unless the settings turn it on | known vulnerabilities the change brings in with the packages of its lock files ([advisories](#advisories)) |
| `licenses` | no, and off unless the settings turn it on | packages the change adds to its lock files, or moves to another version, under a license the settings do not allow ([licenses](#licenses)) |

### Test integrity

**Test integrity** compares each test file the change touches, outside `mutants/` as above, with its base, so a
change cannot weaken its tests unseen. Each of these is a finding:

- `removed-test`: a test function, method or class is gone, at its line at the base. A class whose tests all
  went is one finding, and so is a deleted file. A test that reappears with the same body under another name or
  in another file was renamed or moved, not removed. A test removed together with the code it tested is still a
  finding. It is one to weigh: the gate cannot see the spec, so the author says why in the answer and the
  reviewer judges;
- `skip`: a `skip`, `skipIf`, `skipUnless`, `skipTest`, `SkipTest`, `xfail` or `expectedFailure` on an added
  line;
- `fewer-assertions`: a test with fewer `assert` statements, `self.assert*` calls and `pytest.raises` calls than at
  the base. It is one to weigh, like `removed-test`: a test the spec reshapes may need fewer;
- `swallowed-error`: a bare `except:`, or an `except Exception:` that does nothing, on an added line, or one whose
  body the change emptied (below);
- `no-assertions`: a test the change added, neither kept nor renamed or moved, with none of the assertions
  `fewer-assertions` counts, so that it may check only that the code it runs does not raise. It is one to weigh, like
  `removed-test`: a smoke test may be what the spec asks for. In a file whose base does not parse, no test counts as
  added;
- `tautology`: on an added line, an assertion that holds whatever the code under test does: an `assert` or a
  `self.assertTrue` of a literal that is true (`True`, a number other than zero, a string with text), or an `assert` of
  `==`, `is`, `<=` or `>=` between two operands written with the same tokens, or a `self.assert*Equal`,
  `self.assert*Equals` or `self.assertIs` (not `assertNot*`) of two such first arguments, where neither operand holds a
  call, so `assert f() == f()` is none. A parser knows no types, so a value not equal to itself, as a float's NaN, or a
  class whose `__eq__` is its own, is not told apart. `assert x != x` and `assert False` always fail, and are none;
- `expected-value-changed`: an assertion whose literals changed while the rest of it stayed, in a change that also edits
  code outside the tests, which is Python source as **Passes at base** below counts it, on either side of the change:
  the "update the expected value to match the output" move. A value written of literals alone is one literal, its sign
  and its brackets with it, so `-5` becoming `5` and `("a",)` becoming `"a"` count; parentheses around such a value
  change nothing. The finding names the assertion before and after. The two sides' assertions are paired in order, each
  with one of its own shape, in every language: of the pairings that pair the most, the one that leaves the most
  unchanged. So raising every value of a sequence by one is a finding at each, even where the new values repeat old
  ones, and an assertion added or removed, of any shape, as a case appended to a table, leaves the others paired with
  themselves. Where two pairings tie, the earlier assertions are paired first, so an edit beside an added assertion of
  its shape is reported against whichever of the two comes first. The assertions left unpaired are then paired whatever
  their order, first each with one left unchanged, then with one of its shape, so an assertion only moved past one of
  another shape is no finding, and hides no edit of that one. An assertion without literals takes no part in the
  pairing. An expected value held in a constant counts too: when
  a kept test's assertions name a constant of its own file at the base and still name it, bare or as `module.NAME` (the
  module by its dotted name or a module-level import alias of it), and the constant's expression changed other than in
  layout, or it is no longer a constant, that is one finding per constant and test, at the test's first assertion naming
  it, naming the constant and its line. A constant whose name the test binds anywhere, even by a binding that does
  nothing (`global NAME`, a comprehension target, a lambda parameter), is not checked, so such a line hides an edited
  constant; a reviewer sees it in the diff. Neither is a `module.NAME` whose `module` the test binds. Only a top-level
  import statement's alias counts as the module; one imported under a module-level `if` or `try` does not. A constant is
  a module-level assignment of one name, bound nowhere else in the module's scope, to an expression with no call in it.
  One the change adds, one imported from another module or computed by a call, one reached through a local or a helper,
  an edit to another constant one is built from, and a fixture's return value do not count. It is one to weigh, like
  `removed-test`, since the spec may ask for the new value. A golden file, by default one under a `golden` directory
  inside a `tests` directory, as this repository's `tests/golden/`, or a `.golden` file under a `testdata` directory, as
  Go's tests keep their expected output, is an expected value too, one that a suite can usually rewrite to whatever the
  code now writes: a change that edits or deletes one and also edits code outside the tests gets one such finding per
  file, on the whole file, also to weigh. A golden file added, or renamed unedited, is none.

What weakens a test is on an added line when the change added any line of it, as the condition of a wrapped `skipif` or
a mark added inside a case's wrapped `marks=[...]`, and the finding points at the first such line. A change also makes
one of lines it kept, all of them, by an edit outside them, where the base held no weakening of the same code on those
lines, whatever its kind, though they were test code, and the finding points at its first line: an `except Exception:`
whose body the change emptied to `pass`, or an `if err != nil` block whose statements it deleted or commented out. A
block or body that did nothing at the base stays no finding whatever the change does to its comments. A file whose diff
shows no line, as one only renamed, gives none of these. A test kept, renamed or moved carries what weakened its old
self: a `skip`, `platform-only`, `swallowed-error` or `tautology` on an added line is no finding when its old self had
the same code there, its arguments included, whatever the layout, in Go and Python whatever its comments, and in Python
whatever a string's quotes or a list's closing comma. A mark in a parametrized case, `pytest.param(2,
marks=pytest.mark.xfail)`, is that case's, so one moved to another case is new. On the test's own decorators or
attributes, above its `def` or `fn`, that holds always; in its body only when the body is the same, since an edited
body's `cfg` or skip may now cover other statements. So moving a test with its `#[cfg(unix)]` or its `t.Skip` adds no
skip, but an `#[ignore]` added on the way is still one, and so is a `skipif` whose condition changed.

It reads Python, Rust and Go, and golden files whatever their language; another language is another front end beside
`crates/lang-python`, `crates/lang-rust` and `crates/lang-go` ([reading the source](#reading-the-source)).

**Rust tests** it reads as [reading the source](#reading-the-source) says. A Rust test is a `fn` with an
attribute whose path ends in the segment `test`, as `#[test]` and `#[tokio::test]` (not `#[rstest]`), in a `.rs` file of
Rust's test files, by default under a `tests` directory or named `tests.rs`, or in a file that only test code takes in,
or anywhere inside an item marked as test code (any item marked `#[cfg(test)]`, as `mod tests { ... }`, a `fn`, an
`impl` or a `const`) in any other `.rs` file, on either side of the change. A file only test code takes in is one that
opens with `#![cfg(test)]`, or that every `mod name;` declaring it is test code, as `#[cfg(test)] mod fakes;`, or lies
in such a file, resolved as rustc resolves it: `name.rs` or `name/mod.rs` beside the declaring file, or below the
directory of its own name, or the file a `#[path = "..."]` names. The declarations are read across the tree's tracked
`.rs` files on each side apart, so a change that adds or removes the `#[cfg(test)]` makes the file test code on one
side only, and the lines it adds or removes on the side where it is code are code. A file with test items
holds both: the check compares the tests inside them, and the rest of the file is code. Rust code
outside the tests is any other `.rs` file in a directory that holds a `Cargo.toml`, or below one, `build.rs` included,
and a change edits it when it adds, deletes or renames such a file, or adds or removes a line of it outside its
test code; so a change to the tests of `lib.rs` alone edits no code. A
test is known by its file and the names of the items that hold it, joined by `::`, as `tests::adds`; tests of one name
in one file, as under two `cfg`s for two platforms, are each a test of its own, matched with the other side's in their
order. The findings are Python's, read of Rust:

- `removed-test`: a test gone from its file. Its body is compared by a digest of its tokens, the same whatever the
  layout and comments, so a test moved to another file or module, or renamed, with the same body, is not removed. An
  inline module whose tests all went is one finding, at its `mod` line, as a class is, and so is a deleted file, or one
  that is no longer Rust;
- `skip`: an attribute added that skips a test or turns it off: `#[ignore]`, a `cfg` other than `cfg(test)` itself,
  `cfg(all(test, feature = "slow"))` included, which turns tests off as Python's `skipIf` does, or a `cfg_attr` that
  writes `ignore`, as an argument after its predicate. It counts among a test's attributes, the inner ones, `#![...]`,
  that open its body included; inside a test's body, on a statement or an expression or opening a block in it, where a
  `cfg` turns an assertion off; among the outer attributes of an inline module holding a test, those on its `mod` line
  included; and as an inner attribute inside such a module or anywhere in a file under `tests/`. A `cfg` on a helper
  `fn` is no skip, nor `#[cfg(test)]` on a new test module. The parser places each attribute, whole however it wraps,
  so one inside a string literal is none. Attributes that start on one line are one finding, at that line;
- `platform-only`: a `cfg` that would be a `skip` but names only platforms (`unix`, `windows`, `target_os = "…"`,
  `target_family = "…"`, and `any`, `all` and `not` of them, `test` allowed beside them in an outermost `all`) and holds
  on at least one, on a test, a test module or a file of tests, read whole when rustfmt wraps it. It leaves a test out
  only on platforms where what it tests is not built, as a test of a Linux-only system call, so it is one to weigh: the
  reviewer checks that the code under test is as limited. The platforms are a list of common `target_os` values with
  their families (`TARGET_OSES` in `crates/lang-rust/src/skips.rs`); one it lacks, as a misspelt os, and a predicate
  that holds on none of them, as `all(unix, windows)`, are still a `skip`. So is a platform `cfg` inside a test's
  body, other than an inner one opening it, and one starting on a line where another skip starts;
- `fewer-assertions`: a kept test with fewer assertions than at the base. It is one to weigh, as Python's. A Rust
  test's assertions are the assertion macros it calls (`assert!`, `assert_eq!`, `assert_ne!`, their `debug_` forms,
  and `panic!`), its `#[should_panic]`, outer or opening its body, when that names the message the panic must hold,
  by `expected = "…"` or `= "…"` (an empty message, which every panic's holds, names none), and each `?` that
  returns from the test, failing it with an `Err`; a `?` inside a closure, an async block or a `try` block returns
  from that instead and is none. So a `?` replaced by `.unwrap()`, which the gate does not count, is one fewer;
- `no-assertions`: as Python's, a test the change added with none of those assertions. A bare `#[should_panic]` is
  none, nor is a `Result` the test returns without a `?`;
- `tautology`: on an added line in a `fn` among the tests, an `assert!` or `debug_assert!` of `true`, or of `==`, `<=`
  or `>=` between two operands of the same tokens, or an `assert_eq!` or `debug_assert_eq!` of two such operands, where
  neither calls a fn or a macro (a constructor, as `Some(x)`, is no call), as Python's;
- `swallowed-error`: on an added line, a `#[should_panic]` on a test that names no message the panic must hold, which
  any panic passes, a failed assertion's included; or, in any `fn` among the tests, a value thrown away
  (`let _ = expr;`, `_ = expr;`, `expr.ok();`) whose expression holds one of that `fn`'s assertion macros or a call of
  `catch_unwind`, which throws away the panic or the `Err` that would fail the test. A parser knows no types, so a
  `Result` thrown away that holds neither, as `let _ = check();` or `check().ok();`, is not seen, since that is
  also how a test's cleanup ignores a failure, nor a `catch_unwind` whose result is bound to a name and never read;
- `expected-value-changed`: a kept test's assertion, its macro and its shape the same, whose literals changed, in a
  change that also edits Rust code outside the tests, on either side, the two sides' assertions paired as Python's
  are. An expected value held in a constant counts too, as Python's does: when a kept test's assertions name a
  constant of its own file at the base and still name it, bare or by a path ending in it, as `super::EXPECTED`, and its
  value changed other than in layout or comments, or it is no longer a constant, that is one finding per constant and
  test, at the test's first assertion naming it. A constant is a `const` or `static` outside any `fn`, `impl`, `trait`
  or other item but inline modules, whose name no other such item in the file binds, and whose value calls no fn and no
  macro; a call of a path whose last name starts with a capital, as `Some(3)` or `Some::<i32>(3)`, is a constructor and
  counts, and a method's call is a call whatever its receiver. One the test binds again, as a `const` of the same name
  in its body, is not checked; nor is one imported from another file, computed by a call, or built from another constant
  the change edits. A golden file changed with Rust code is one such finding, as above. So is a `#[should_panic]` whose
  expected message changed; a `?` has no literals, its operand's being inputs rather than expected values;
- `unparsable`: a test file that does not parse in the working tree while its base held tests, at the line of the
  first token the parser could not place, failing the gate: those tests cannot be compared. One whose base held none
  has none to lose, as a fixture under `tests/` that is not Rust on purpose, and is not judged; nor is a base that
  does not parse. A Python test file that does not parse is judged the same way.

**Go tests** it reads as [reading the source](#reading-the-source) says, in a `_test.go` file of a Go module, which is
test code whole: the go tool fixes which files are tests, so the settings have no key for them. Go code outside the
tests is any other `.go` file of a module outside a `testdata` directory, and a change that touches one edits it, also
where the gate does not judge it: a vendored, generated or symlinked file is code the tests run (`GoChange::is_code` in
`crates/gate/src/sources.rs`). A test is a function `TestX(t *testing.T)`, `BenchmarkX(b *testing.B)` or
`FuzzX(f *testing.F)`, as `go test` finds them, and a subtest, `t.Run("name", func(t *testing.T) {...})`, named by its
string literal after the test holding it, as `TestAdd/negative`, with `_` for a space as `go test` writes it. A subtest
named by any other expression, as a table-driven test's `t.Run(tc.name, ...)`, is part of the test holding it. An
example, `ExampleX()`, is a test where `go test` runs it, as it does where the last comment of its body starts with
`// Output:` or `// Unordered output:`: its one assertion is that comment, the output after it its expected value, so
changing `// Output: 3` to `4` beside the code is an `expected-value-changed` finding. The findings are Python's, read
of Go:

- `removed-test`: a test or subtest gone from its file, its body compared by a digest of its tokens as Rust's is; a
  deleted file is one finding. Go has no item that holds tests, so there is no group finding;
- `skip`: a `t.Skip`, `t.Skipf` or `t.SkipNow` on an added line, called on a parameter of type `*testing.T`, `*B`,
  `*F` or `testing.TB` of any function or `func` literal of the file, a helper's included; and a `//go:build` line
  added above the file's `package` clause, which builds the file's tests only where its expression holds, as Rust's
  `cfg` does. In a file with no `//go:build` line, each legacy `// +build` line added there is one too, as go 1.17
  and later still obey it: its space-separated options or'd, each option's comma-separated tags and'd, a tag negated
  by `!`, and the file's `// +build` lines and'd, each line judged by the whole they make. A term that is no tag, as
  `foo-bar`, `!` or `!!linux`, is one no build sets, as go reads it, and a line of more than 100 operators, which go
  ignores, is none. Go reads a `// +build` line only above a blank line before the `package` clause, so one in the
  package's doc comment is none;
- `platform-only`: such a constraint line whose expression names no custom tag, only platforms (`GOOS` and `GOARCH`
  values and `unix`), release tags (`go1.21`, written as go writes them) and the toolchain's tags (`cgo`, `gc`,
  `gccgo`), with `!`, `&&`, `||` and parentheses, and holds on at least one platform and toolchain, as
  `//go:build linux || darwin` or `//go:build go1.21`. A release tag, `go1.1` up to the newest Go release the gate
  knows, `go1.27` (`NEWEST_RELEASE` in `crates/lang-go/src/constraint.rs`, raised with each Go release), is taken as
  set, as on the newest toolchain, where the tests that matter run; a `go1.N` above it, as `go1.99`, is set by no
  toolchain and is a custom tag, so until the constant is raised a test file naming a new release's tag is a `skip`.
  A `platform-only` finding is one to weigh, as Rust's is; a custom tag such as `integration` or `ignore` beside
  those names makes the line a `skip`, as does an expression that holds nowhere, as `cgo && !cgo` or `!go1.21`. A
  test file's name constrains it as such a line does, so a `_GOOS`, `_GOARCH` or `_GOOS_GOARCH` suffix the change
  gives it, as `calc_test.go` renamed to `calc_windows_test.go`, is a `platform-only` finding about the whole file,
  where it names a platform the name at the base did not, by itself or as one it implies, as `android` implies `linux`:
  `calc_linux_amd64_test.go` renamed to `calc_amd64_test.go`, or `calc_android_test.go` to `calc_linux_test.go`, builds
  the tests on more platforms, and is none;
- `fewer-assertions`: a kept test with fewer assertions than at the base. An assertion is a call, in the test's own body
  or a `func` literal in it, of testify's `assert` or `require` packages (`assert.Equal(t, 3, got)`, under the names the
  file imports them by; `assert.New` is none, and a package imported with `.` is not followed, so its unqualified
  `Equal(t, ...)` is none), or of a method of a name the test's function binds to their `New` by `:=` or `var` (`a :=
  assert.New(t)`, then `a.Equal(3, got)`), or of `Error`, `Errorf`, `Fatal`, `Fatalf`, `Fail` or `FailNow` on a testing
  parameter as above. A parser knows no types, so a name such a value is copied to, and a testify suite's methods
  (`s.Equal(3, got)`), are not followed. Such a call that is a statement of an `if`'s block makes that `if` one
  assertion, however many it holds, since the `if` holds the expected value: `if got := Add(1, 2); got != 3 {
  t.Errorf(...) }` is one. A call of a helper of the same file by its name, with a testing variable among its arguments,
  is one too where its result is not kept, its literals the call's, as `check(t, Add(1, 2), 3)` where `check` holds
  the `t.Errorf`, `if !ok(t, got, 3) { return }` or `defer check(t)`, and not a fixture whose result is bound,
  passed on or returned in the test, as `srv := newServer(t, ":8080")`: a helper is a
  top-level function that holds a failing call or a testify assertion outside any test, or calls another helper so. A
  helper of another file, a method, or a `func` value is not followed. Each case of a table of cases in the test's body
  is an assertion too (`expected-value-changed` below), so a case removed is one fewer;
- `no-assertions`: as Python's, a test the change added with none of those assertions, its own or its subtests'; a
  benchmark, `BenchmarkX`, which measures rather than checks, and its sub-benchmarks need none;
- `tautology`: on an added line anywhere in the file, a testify assertion of `True` of `true`, or of `Equal`,
  `EqualValues`, `Exactly`, `Same`, `ElementsMatch`, `Subset`, `LessOrEqual` or `GreaterOrEqual`, or their `f` forms, of
  two operands of the same tokens, neither holding a call or a channel receive (`<-ch`), as Python's. An
  `if x != x { t.Error(...) }` that cannot fail is not seen;
- `swallowed-error`: on an added line anywhere in the file, `_ = err`, or an `if err != nil {}` whose block holds no
  statement, its lines those from the `if` to the block's `{`, `err` being a name Go gives an error by habit: `err`,
  `err` then a capital or a digit, or a name ending in `Err`. A parser knows no types, so an error thrown away under
  another name, or as `v, _ := f()`, is not seen. A block whose statements the change deleted or commented out is
  one too, at its `if`, as test integrity says of what a change makes of lines it kept;
- `expected-value-changed`: as Rust's, an assertion whose literals (numbers, runes and strings) changed while its shape
  stayed, an `if`'s initializer and condition included, in a change that also edits Go code outside the tests. A
  table-driven test's cases are such assertions. A table is a composite literal that a `for … range` in the test's
  function ranges over, written in the `range` or bound to the name it ranges over by a `:=` or a `var` in that
  function, as `for _, c := range []struct{ in, want int }{{in: 2, want: 4}}`; each of its elements written in
  braces of its own, with its key in a map's, is a case, quoted on one line, so `{in: 2, want: 4}` becoming
  `{in: 2, want: 5}` is a finding at the case. A literal in a case is part of that case. Any other composite literal
  is no table: an input passed to the code, or an expected value in an assertion, which is that assertion's. A table
  outside the test, as a package-level `var`, and a local such as `want := 3` are not read. An expected value held in
  a constant counts as Rust's does, at the test's first assertion naming it: a top-level `const` given a value of its
  own that calls nothing (a conversion, as `int64(3)`, is a call), not `_` and not one an `iota` run gives its value
  implicitly. A name the test's function binds anywhere, as a parameter, a `:=` or a `var`, hides the constant it
  shadows, as does a field's name keying an element, `want` in `{want: 4}`; a map's key, as `keyA` in
  `map[string]int{keyA: 1}`, is read as any other name;
- `unparsable`: as Rust's.

Go's tests run through a `[[test]]` command, as [Go tests and coverage](#go-tests-and-coverage) says, golangci-lint
lints Go as the table above says, and the surviving-mutants check mutation-tests the functions a change edits with
gremlins (**Go's mutants**, below). The flaky-tests check reruns the Go tests a change adds or edits, and passes-at-base
runs them at the base (**Flaky tests** and **Passes at base**, below).

### Test sleeps

**Test sleeps** finds the calls that wait a fixed time a change adds to test code, which slow every run and, on a loaded
host, wait too little, so that a test fails by luck; waiting for the condition itself, with a deadline, does neither.
Each is a finding to weigh, `test-sleeps`, on the call's first line the change added, naming the call. A call is one of
`sleep` by that name alone or as an attribute of `time`, `asyncio`, `trio`, `anyio` or `gevent` in Python; one of a path
that ends in `sleep` in Rust, as `thread::sleep` or `tokio::time::sleep`, in a macro's arguments too, but not a method;
and `time.Sleep` in Go. A module imported under another name, as `import time as t`, is not followed. A Python call
whose first argument, by position or by keyword, or a Go call whose argument, is a number literal that is zero, as
`asyncio.sleep(0)`, yields rather than waits, and is none. Test code is what test integrity reads as such: a test file,
by gate.toml's test files or Go's `_test.go`, and a Rust `#[cfg(test)]` item; and the whole of a file
`test-files.support` names, as a conftest.py. A polling loop's sleep is found too: the reviewer weighs it. A sleep that
moves with its function is not found: where the change removes a line of sleeps from the test code of a language, as
many of the same call, whitespace aside, in a function of the same name, the last part of its qualified one, go
unreported, the first in the order of the change's files; so a test moved to another file, or into a class, keeps its
sleep unreported, and one renamed does not.

### Cognitive complexity

**Cognitive complexity** scores the functions the change edits, so that a change cannot pile branches into the function
it is editing rather than split it. A function counts when the change adds a line to it, decorators included, in a
Python file, a `.py` file or a script whose `#!` line names python (a first line `#![`, whitespace allowed before the
`[`, is a Rust inner attribute, no `#!` line), outside the files the settings exempt, by default `tests/`: any function
that no other function holds, a method of a nested class and a function under a module-level `if` or `try` included. A
function nested in another is part of that one. Files are decoded by their byte order mark or coding cookie, as [reading
the source](#reading-the-source) says. Its score is G. Ann Campbell's [cognitive
complexity](https://www.sonarsource.com/docs/CognitiveComplexity.pdf), which SonarQube's rule S3776 measured: a point
for each `if`, `elif`, `else`, ternary, loop, `except`, `match`, sequence of like boolean operators and recursion, and
one more for each level of nesting on those that nest. Recursion is a function that calls itself, or one on a cycle of
calls through other functions of its module, each of which then scores the point. Calls are followed by name, as
Python's scopes resolve them, so a call to a parameter or a local of the same name is not one to the module's function;
not through an alias, nor into another module.

Rust is judged the same way, with the same limit, base and findings. A function is a `fn` with a body that no other `fn`
holds, in an `impl`, a `trait` or an inline module or not, named by them as `checks::Workflow<T>::poll`; a `fn` or
closure inside it is part of it. Its lines start at its first outer attribute, doc comments included. Rust's tests are
exempt as Python's are, where the spec of the Rust checks places them: by default every file in a directory named
`tests`, at any depth, or named `tests.rs`, every file only test code takes in, as a `#[cfg(test)] mod fakes;` does (see
"Rust tests" under test integrity), and every `fn` in any item marked `#[cfg(test)]`, an inline module, a `fn` or an
`impl` among them. A `#[test]` `fn` outside those is judged. Each `if`, `else if`, `else`, `if let`, `match`, `loop`,
`while`, `while let`, `for` and `let ... else` scores as Python's branches do; a `match` arm adds nothing, as a
`switch`'s case does not in the paper; a run of `&&` and `||` is a sequence of boolean operators, a labelled `break` or
`continue` a point, and `?` nothing. Recursion follows calls by path within the file: `f(...)`, `self.f(...)`,
`Self::f(...)` and `Type::f(...)`, not `crate::f(...)` or a module's `m::f(...)`; a call to a parameter, a variable or a
nested `fn` of the same name, where that is in scope, is not one to the module's function.

Go is judged the same way too, in the `.go` files of a Go module but its `_test.go` files, which are tests. A function
is a function or method with a body, a method named by its receiver's type as `Stack.Push`; a `func` literal inside it
is part of it and nests its body as a closure does. Its lines start at its doc comment. Each `if`, `else if`, `else`,
`for` of any form, expression `switch`, type switch and `select` scores as Python's branches do, a `case` adding
nothing; a run of `&&` and `||` is a sequence of boolean operators; a labelled `break` or `continue`, and a `goto`, a
point. Recursion follows calls by name within the file: `f(...)` and `f[T](...)`, and `r.m(...)` on the method's own
receiver `r` to a method of its type; not `pkg.F(...)`, nor a method on any other variable.

`Flow` in `crates/model` says how the paper's rules score, and each front end which of its language's constructs
is which. Each of these is a finding:

- `over-limit`: a function over 15, at its `def` line, when it is new or the change raised its score, as
  "`_poll`: cognitive complexity 19, 14 at the base; the limit is 15". A function already over 15 that the change
  leaves no worse is not a finding, since the gate judges the change. Its base is a function of the base, and each
  base function is the base of one function at most:
  - first, one with the same body, since an unchanged function is that function whatever its name: of its name in
    its file's base, then of its name in the base of another file of its language that the change touches, a file it
    deletes included, which counts as Python by its `.py` or its `#!` line at the base, then of any name in its file's
    base, then elsewhere. So a function moved to another module, renamed or made a method, but otherwise
    unchanged, keeps its score, and a new function given its old name is new. Its score itself can rise with the
    move: two functions that call each other from two modules score no recursion, and moved into one they each
    score its point. Of a function moved unchanged and a
    copy of it, the one that kept the name takes it, and a function moved unchanged into a file the check does not
    judge, such as one under `tests/`, takes its own before
    any copy can, whatever the copy's name. A function takes the base of a function in another file only when that
    one's body is gone from it, so an unchanged copy takes nothing from an original still in its place, under its
    name or another; an original edited in place is gone by its body, which is the cost below;
  - failing that, the highest-scoring function of its name left in its file's base, under the file's old name,
    whatever that name, when the change renamed it. So with a name defined more than once, as a property's getter and
    setter or `@singledispatch` registrations named `_` are, adding or removing one never makes a function the change
    left no worse a finding; the cost is that a rise below a higher-scoring namesake goes unseen;
  - failing that, the function is new: a copy whose original is still in place, a function moved and edited, and a
    function whose base is under `tests/`, which was never held to the limit.

  Bodies pairing first has a cost: a copy of a function whose original the change edits keeps the old score and
  passes, as if it were the original renamed and the edited one new, even when the edit takes the original below the
  limit, and wherever the copy is, in a file the check does not judge too. The cost is accepted (gate-standalone/06):
  telling a copy from a rename would take git's copy detection.
- `grew`, to weigh: a function the change edits that it leaves at 15 or under but whose score it raised by at least
  `complexity.growth` in `gate.toml`, 8 by default, at its `def` line, as "`_poll`: cognitive complexity 11, 3 at the
  base, a rise of 8; the change may raise a function's by less than 8, and the limit is 15". A function reaches the
  limit over several changes, and the last of them would carry the blame for all; this names each change that does
  much of the climbing. Its base is found as `over-limit`'s is, a function over the limit taking a namesake first, and
  a function with none, a new one among them, is left to the limit alone. A function taken over the limit is
  `over-limit`'s, never this.
- `not-scored`: a file the change adds lines to that could not be decoded or parsed, at the line the parser stopped
  at. Like any finding of the check, it fails the gate: a check that cannot do its work says so rather than pass. A
  base that cannot be decoded or parsed is not a finding: its file's functions are judged as new, as `test-integrity`
  takes a base that does not parse to have no tests.

ruff's `C90` stays beside it. It counts branches without their nesting, so it misses a deeply nested function that
cognitive complexity catches, but it still catches a flat function of many branches, which cognitive complexity scores
lower. It reports at the `def` line, and the gate keeps a linter's finding only on a line the change adds: when a change
grows an existing function, only this check reports it. A function whose `def` line the change adds, such as a new
one, and that both flag, is two findings at its `def`.

### Dependency cycles

**Dependency cycles** finds the import a change adds that closes a cycle between the project's own modules: two
modules that import each other, directly or through others, can no longer be read, tested or moved apart. It runs on
the languages the change holds Python or Rust of, `crates/checks/src/cycles.rs` judging the import graphs the front
ends read (`imports` in `crates/lang-python` and `crates/lang-rust`) over every file of the language the gate judges
outside `mutants/`, named `.py` or `.rs`: once as the base holds them and once as the working tree does, the base's
files under the names the change gives them. Each node is a file; a `dependency-cycles` finding, which fails the gate,
lies on an import that closes a cycle where the import is from one file of another the base's file did not import and
the change added a line of the statement that writes it, and names the cycle's files in order from it, `a.py` →
`b.py` → `a.py`. It lies at the import's own line, the imported name's in a statement of several lines, where the
change added that, else at the statement's first added line, as where only `from a import (` above the names was
edited. Two imports that close cycles of the same files are one finding. A cycle is new, and so a finding, where it
goes through such an import, also where every file of it was in a cycle at the base: an import from `a` of `c`, added
where `a` → `b` → `c` → `a` was already, closes `a` → `c` → `a`. A cycle the change only adds an import to between
two files already joined is not one, nor is a cycle the base holds that the change adds no import to, as nothing
outside a change's added lines is a finding anywhere else in the gate. Nor is a cycle closed by an edit only to a line
outside the import's statement that decides whether it is read at all, as `#[cfg(test)]` above a `use` rewritten to
`#[cfg(feature = "x")]`, or `if TYPE_CHECKING:` to `if FLAG:`. A generated file ([reading the
source](#reading-the-source)) is in the graphs, as its imports are real, but a line the change adds to it is not
judged: a cycle is found only where a line added outside generated files closes it (`changed_by_hand` in
`crates/gate/src/sources.rs`), as import layers' forbidden imports are. The files the settings exempt, by default the
tests, take part in no cycle.

- Python: `import a.b` and `from a import b`, absolute from the tree's top or from `src/`, and relative ones (`from .
  import x`, `from ..a import b`), are imports of the file `a/b.py` or `a/b/__init__.py`: `import a.b.c` of the
  deepest of `a.b.c`, `a.b` and `a` that has one, and `from m import n` of the submodule `m.n` where there is one,
  else of `m`. An import that names no file of the tree is a third party's and none. An import inside a function
  counts, the finding saying it is deferred, as the modules depend on each other all the same; one in the body of `if
  TYPE_CHECKING:` does not, as it never runs. A package's `__init__.py` and its submodules are modules like any other.
- Rust: a path that starts at `crate`, `self` or `super`, in a `use` or in code, is an import of the file of the
  longest of its prefixes that is a module, the module tree read from the `mod` declarations as rustc reads it (a
  `#[path]` outside inline modules too), an inline module being its file's. A path that starts anywhere else, as at
  another crate, is none: cargo already refuses a cycle between crates. An import between a module and one it holds,
  at any depth, as `super::` from a child, is none either, so a crate root takes part in no cycle; nor is any in test
  code, an item marked `#[cfg(test)]` and a file only such items declare. A macro's arguments are not read.
- Go: none. The compiler refuses an import cycle.

### Duplicated blocks

**Duplicated blocks** finds a block of code a change adds that the tree already holds elsewhere, or that the change adds
twice: a copy is logic that has to be fixed twice, and a change is where it enters. It runs on each of Python, Rust and
Go where the change adds a line to a file it judges, `crates/checks/src/duplicates.rs` comparing the tokens the front
ends read (`code_tokens` in `crates/lang-python`, `crates/lang-rust` and `crates/lang-go`) of every file the gate
judges outside `mutants/` that holds the language as the other checks tell it: a `.py` name or a `#!` line naming
python, a `.rs` name, a `.go` name inside a Go module, generated Go left out. A name stands for what kind of name it is
and a literal for what kind of literal, so a copy whose names and values were changed is still a copy; keywords,
operators and punctuation stand for themselves. Comments, `use`, `extern crate` and `import` statements, Go's `package`
clause and Rust's test code (whatever `#[cfg(test)]` marks) are no tokens.

A `duplicated-blocks` finding, never failing, lies at the first line of a run of at least `min-tokens` tokens, 50 by
default, all on lines the change added, that equal a run elsewhere: in another file, in the same file where the two do
not overlap, or a second time in the change. It names the other place as `path:line` and the run's length in tokens.
Overlapping copied runs of a file are one finding, naming the place that matches most of them, one the tree held before
one the change added. A block the change adds twice, and the tree holds nowhere else, is one finding, at the later copy
by path and line; where the tree holds it too, each copy is a finding naming the tree's. A stretch of `min-tokens`
tokens that the judged files hold more than 32 times is a pattern, a table or a row of like statements, not a copy. The
files the settings exempt, by default the tests, fixtures and `testdata`, are neither judged nor matched: tests of one
shape repeat each other by design. Nothing is read at the base: a block the change moves leaves no copy behind. No
comment suppresses a finding; it is one to weigh.

### Doc references

**Doc references** finds the references of the tree's Markdown files to its own files that the change broke: a rename
or a deletion leaves a doc pointing nowhere, and the change that made it is the one to fix the doc. It reads every
judged `.md` file of the working tree (`crates/gate/src/doc_references.rs`), whether the change touched it or not, but
for those the settings exempt, by default the changelogs, whose entries name the files of their day. A reference is the
destination of a link or an image that is no URL, `#anchor` and `?query` dropped, from the file's own directory, or
from the tree's top when it opens with `/`; or an inline code span that holds one path, with no space or `:`, from the
tree's top or from the file's directory. A one-word span such as `` `main` `` is a path too, which only a file or
directory of that name at the base makes a reference. Code blocks are no references, nor is a `path:line` span. A
reference is broken when it named a file or directory git tracked at the base, read from where the base held the
Markdown file, and names none of the files the gate judges, but for those the change deleted or renamed, nor a
directory holding one. Each is a finding at its line, an inline link's at the line of its destination, which fails
the gate, naming the path it led to and, when git saw a rename of it, or of a file under it, where it went, or that the
change moved the Markdown file away from it. A reference that never resolved, as one to a file still to be written, is
no finding.

### Doc names

**Doc names** finds the names of code in the tree's docs that the change left naming nothing: a function, a method or
a type it removed or renamed is still named in a doc comment, a docstring or a Markdown file, which now tells its reader
something untrue (`crates/gate/src/doc_names.rs`). The docs are the doc comments of Rust (`///`, `//!`, `/** */`,
`/*! */`) and Go (the comments right above a top-level declaration or the `package` clause, with no blank line between),
the docstrings of Python, and the Markdown files doc-references reads, in the whole working tree, but for those
`doc-references.exempt` matches; an ordinary comment is no doc. A name is an inline code span, read as Markdown reads
the doc, of two or more parts joined by `::` or `.`, as `` `Change::new` `` or `` `report.markdown()` ``, a `()` after
it and a `crate`, `self` or `super` before it aside; a bare `` `new` `` is none, as is a name outside backticks or in a
code block. The definitions are the functions, methods and types the front ends list ([reading the
source](#reading-the-source)), each named by its module and the items holding it: Rust's by its crate's directory,
the one holding `src`, and the modules below it, Python's by its file's dotted path, Go's by its package. A doc names a
definition when its parts are the last parts of the definition's name, so `report.markdown` names `pkg.report.markdown`.
A name is a finding to weigh, `doc-names`, at its line, when it names a definition one of the change's files held at the
base and no source file of the working tree defines or re-exports by that name, wherever the doc is and whether the
change touched it or not. A re-export is a name a module binds by Python's `import` or `from … import` at module level,
outside the body of an `if TYPE_CHECKING:`, of a module the tree holds, or by Rust's `pub use` or `pub extern crate` (or
`pub(crate)`), as `from .render import markdown` in `report.py` keeps `report.markdown` alive. A relative Python import
keeps its names alive even where the tree lacks the module, as a compiled one. An absolute import of anything the tree
lacks, as `import markdown` of the library, keeps none: the tree's modules are found as for dependency-cycles, an
absolute import from the tree's top and from `src`. A glob re-exports the names of the module it reads, those that
module has only by a re-export included, when the tree holds that module: for Python's `from .render import *` the names
`__all__` lists or, without one, those that open with no `_`; for Rust's `pub use ops::*` the ones with a visibility,
and those of the modules it declares with one, as `calc::deeper::far` of a `pub mod deeper` in ops.rs. The module Rust's
glob reads is one of the same crate, or of a crate named as its directory, of which the `pub` names alone count. An item
of the module the glob stands in hides what the glob would bring by its name, a function only a function, a type or a
module only those, and a struct with no braces all three, unless only a test build has the item (`#[cfg(test)]`). Where
the gate cannot tell what `__all__` lists, as when it is imported or added to, every name of the module counts; a
statement that only reads it, as `for name in __all__:`, does not make it so. A Python assignment re-exports when its
right side is a name the tree has, as `markdown = render.markdown` beside `from . import render`, and not when it is
anything else, as a call. When the change's files define, under a name the base held in none of them, exactly one
definition of the same code but its name, its doc comments or docstrings and its comments, and the change removed no
other definition of that code, the finding names it as what may be the new name: `` `Calc::add` names code the change
removed; `Calc::plus`, which it added with the same code, may be its new name ``. Two small definitions, as two empty
classes or two whose body is only a docstring, can share their code, so that is no proof of a rename. A name the gate
cannot resolve, as one of another crate's, names nothing and is no finding.

### Never ran

**Never ran** reads every case of the JUnit reports the gate read, those of gate.toml's `[[test]]` commands or of
`--tests`, and judges the tests the change adds or edits by them, picked as flaky-tests and passes-at-base pick them
(below), so a test that judged nothing does not pass unseen. With no JUnit report read there is nothing to judge, nor
when a `[[test]]` command's tests could not be judged: its cases are not read, and the tests only it runs would be
found unreported. It is a check of its own rather than part of `test-integrity`, which reads only the test files,
before and after the change, and runs nothing: whether a test ran is known only from the reports of a run. Each of
these is a finding:

- `unreported`: no case is the test, or one of its parameter sets, as rstest's `adds::case_1`, or, for a Python method,
  the same method run in a class that inherits it, in any file, and does not override it with one that never calls the
  base's; though the reports hold cases of its language's tests in its project: a case of one of the tree's Python
  files, of its Rust package, or of its Go module. Its file is not collected, as pytest's `test_*.py` and `*_test.py`
  leave out a `tests/check_calc.py`; its module is never declared, or its Cargo target never built, as a `tests/*.rs`
  under `autotests = false` that no `[[test]]` names; or no test command runs it. It fails the gate. So does a Go
  function of a `_test.go` file named as a test, `TestX` or `FuzzX`, whose signature go test does not take, as
  `func TestX(t testing.T)`, whatever the reports hold.
- `skipped`: every case of the test was skipped, the skip's reason quoted; or no case is the test, but something in
  its file turns it off: a skip, `#[ignore]`, a platform-only `#[cfg]` or Go build constraint (the code
  `test-integrity` reads as such: in the test; outside every test and function, on or in the class or module that
  holds it most closely, as a class's skip decorator or a module's `#[cfg]`; or outside every class and module too,
  as a `pytestmark` or a `//go:build`; but not a skip in a helper or fixture, nor an `xfail` mark or `expectedFailure`,
  which runs the test, though an `xfail` mark given `run=False`, or a `pytest.xfail()` call, which ends the test where
  it stands, is a skip), or a Go file name's platform suffix. It is one to weigh: a test that needs a network or another
  platform can be meant to skip here. A platform-only `#[cfg]`, build constraint or file name turns nothing off when
  the platform of a `[[test]]` command that should have run the test meets it, so a test of it that no case is is
  `unreported`: as a new `TestX` in `calc_linux_test.go` on a Linux agent. A command's platform is the one its
  `platform` key names, as `platform = "linux/386"` for `GOARCH=386 gotestsum …`, and without the key the one the gate
  was built for: a command that cross-builds, or runs its tests in a container of another platform, needs the key. The
  key is a `GOOS` and a `GOARCH` as Go names them, for every language; a Rust `cfg` is judged by the `target_os` the
  `GOOS` stands for, `macos` for `darwin`. The commands that should have run a test are those whose JUnit reports hold a
  case of its project, its Go module or Cargo package: with one for `linux/386` and one for `linux/amd64`, a test of
  `calc_amd64_test.go` that neither ran is `unreported`, and with the first alone it is `skipped`, also beside a command
  that runs only another project's tests on amd64. A Go constraint naming a toolchain or release tag is met only where
  it holds for `gc` with cgo and without, whatever the release: `linux && go1.26` is not, as an older toolchain leaves
  the file out. The reports `--tests` names can come from a run on any platform, so there any of them turns the test
  off.

A parametrized test or a Go test with subtests counts as run when any of its cases ran; an xfail ran. The scope of
`unreported` is the project, not the target or package a command selects: a `[[test]]` command that runs only some of a
project's tests, as `cargo nextest run --lib` or `pytest tests/unit`, has the changed tests of the rest reported. A test
is matched to its cases by name: Python's by its module path dotted and its qualified name, as pytest's JUnit classname
ends, among the tests pytest collects by its default names (`test*` functions, `test*` methods of `Test*` classes), a
module skipped or not collected whole counting for its tests; Rust's by cargo-nextest's binary id of each target that
builds its file, read from its package's Cargo.toml as Cargo finds targets, and its whole path in that target, the
modules above its file included, as `calc::tests::adds` of `src/calc.rs` in the library, a file being in the targets of
the crate roots its `mod` declarations reach it from and in its own when it is one, and in none from a crate root where
Cargo looks for a target but its Cargo.toml builds none, as a `tests/<stem>.rs` under `autotests = false`; a Rust file
whose crate roots, as the gate finds them, are all where Cargo never looks for a target, as one a macro declares, by its
package's name and the end of its path, as `tests::adds` ends `calc::tests::adds`; Go's by its package's import path and
its name, as gotestsum writes them. A case is of the tree's Python tests when the `[[test]]` command that wrote its
report says `pytest = true`, and never when another command wrote it, whatever its name: so a `python_files` of pytest's
own, such as `check_*.py`, has its tests judged, and nextest's `calc.adds` is not taken for a case of a `tests/calc.py`.
The key marks every report of the command, whose cases then judge no Rust or Go test: pytest's `calc.test_add` is no run
of a crate `calc`'s root test `test_add`. So a command that also writes another runner's cases must not carry the key:
the Rust and Go tests only it runs would be found unreported, or, where no other report has a case of their project, go
unjudged without a word. A script that runs pytest and another runner is two commands, one for each runner's report. A
report `--tests` names is known by its suites' names: a case in a `<testsuite name="pytest">` is Python's alone, as a
marked command's is, and one in nextest's `<testsuites name="nextest-run">` never is. A suite `pytest` that is a package
of that name, as gotestsum, go-junit-report and nextest name theirs, is not taken for pytest's: gotestsum's has a
`go.version` property, and a case of any of them has the suite's name as its classname. Where the suite has a
`hostname`, as pytest's and go-junit-report's do, only a case that was neither skipped nor an error tells that, as
pytest can name a module it skipped or could not collect so; a package all of whose tests were skipped is then taken for
pytest's. Where the suites' names tell neither runner, as after pytest's `junit_suite_name` or nextest's `report-name`,
or in gotestsum's reports, which name only packages, a case is Python's when it opens with the module path of a
`test_*.py` or `*_test.py` file or of a changed test's file, which can leave out a `check_*.py` or take in a
`calc.adds`. A case is of a Go module when its package lies in the module's directory and in no module nested there, a
directory whose `go.mod` cannot be stat'ed being none, as for the go tool; a case's package ends at the first dot a Go
test's name follows, `Test`, `Fuzz`, `Example` or `Benchmark` and more letters, digits or `_`. A case without one, as
nextest's `calc.tests::adds`, or with a `::` before it, as `calc::cli.TestAdd`, is of no Go module, nor is any of a
report `--tests` names whose suites are nextest's; a case so named, as `calc.TestAdd`, in any other report does not have
a Cargo package `calc` judged. `TestMain` is a package's entry point, not a test, and `ExampleX` is left out: go test
runs one only with an output comment. A Go package whose tests did not build has no case but gotestsum's one failing
`TestMain`, its detail `FAIL <package> [build failed]`; so has one an import of which could not be found, with `[setup
failed]`, under go 1.24 and later. That failure is the finding, and the package's changed tests are not judged, unless a
case of one of the package's tests ran in another report, as of a command with other build tags. Under an older go, a
package an import of which could not be found gets no case, so never-ran cannot tell that it did not load. Two Python
test files that share a name, two Rust tests of one path and target in two Cargo projects whose packages share a name,
or a Rust test in such a file and one whose path ends as its own, can be taken for each other, which can let a test pass
unreported. A Rust case named below a test, as `adds::case_1` is below `adds`, is its parameter set when the test has an
attribute that may be a macro's, as rstest's, unless the tree's Rust files hold a test of that name, or one above it, in
a module named as the test, whatever `#[cfg]` the module is under: it is then that module's.

Names cannot always tell the two apart, as a module's test can be named `case_1` too, be left out by a `#[cfg]`, or be
made by a macro the gate does not read. So where a changed test has such an attribute, the source holds a module of its
name, no case has the test's very name and some are named below it, the gate asks the build. It lists the built tests
with cargo-nextest and has each test binary say where its tests are written; those written from the test's first
attribute to its end are its runs, whatever they are named. This starts the test binaries, though it runs no test.

- For the reports of `[[test]]` commands, the list is what the commands' `list` keys print: the JSON of `cargo nextest
  list --message-format json` for the build the command ran. For a command that runs `cargo llvm-cov nextest --workspace`
  that is `list = ["sh", "-c", 'eval "$(cargo llvm-cov show-env --sh)" && CARGO_TARGET_DIR=target/llvm-cov-target cargo
  nextest list --workspace --message-format json']`, which compiles nothing again.
- For reports `--tests` names, the gate runs `cargo nextest list --workspace` in the test's workspace, with its default
  features and `--locked` where the gate judges its `Cargo.lock`. It builds the tests where they are not built yet.

All of it has `budgets.test-list` seconds, 120 by default. Names decide as above, and a `not-run` finding to weigh at
the test says why, where no list can be had in that time, where it lacks a reported case named below the test, as one of
a build with other features does, or where no built test is written in the test and a reported one named below it is
written in no module or other test of its name that the source shows. A test whose name a `macro_rules!` spells is
written in that macro, and one a module takes in by `include!` in the included file. Such a case can pass for the
test's, though a case the list places in a module or another test never does.

Two things the list cannot tell. When two Cargo projects have packages of one name and only the other's test ran, its
case is taken for this test's, as a JUnit report does not say which project a case is of. And when the list is of a
build with other features than the reported one, and a module or another test of the test's name gives it a case of the
same name, the reported case is taken for that one's, and a test that ran is `unreported`. For tests run with other
features than the default ones, a `[[test]]` command whose `list` key names those features avoids that, where `--tests`
cannot.

Which class a Python class inherits is told exactly only where the tree leaves no doubt of it: the class stands at
module level, and its base is a name, as `Base` or `o.TestOther`, that imports lead from to one class. On the way each
name is bound once in its file, by an import or an undecorated class, and set from no other, as by
`o.TestOther = made()`; no file has a `*` import; and each module imported can be only one file of the tree, at its top
or in `src`. Any other base goes by names: it is every class of the tree that has a name the base is written with, or
the name that an import, or an assignment to one name, gave another in the file or in a file it imports from, as
`TestOther` in `from tests.other import TestOther as Base` and in `Base = o.TestOther`. So never-ran can be wrong
about an inherited test in either direction:

- It lets a test that never ran pass when a class that inherits a namesake of its class, through a base that goes by
  names, ran a method of the test's name; or when a class with the name of one that does inherit it did, in any file, as
  a case is matched by its class's own name.
- It reports a test that ran only in a class whose base has another name by other means than those: a loop's variable, a
  parameter, what a function returns, an assignment to several names, as `Base, SIZE = o.TestOther, 1`, or by `:=`, or
  an attribute of a class or of an assigned name, as `r.Base` after `r = tests.registry`.

The cases of a pytest run can open with more than the test's path in the tree: a `--junit-prefix`, as `unit` in
`unit.tests.test_new`, or, under a rootdir above the tree, the directories from there down to its top, as `repo` in
`repo.tests.test_new`. never-ran and slow-tests know such a case only once the prefix is stated, as the `junit-prefix`
of the `[[test]]` command, or by `--prefixed-tests PREFIX=XML` in place of `--tests XML`, all of whose cases are then
pytest's, whatever its suites are named; a run with both joins them, `unit.repo`. The gate takes exactly that off each
name, once, and matches the rest as any other. A case that does not open with the prefix is no test's of the tree, as
that of a file beside the tree. Unstated, the prefix leaves a test that ran `unreported`: the gate never guesses one, as
the names of another file's tests, in a directory git ignores, say, look the same, and would pass for a test that never
ran.

A Cargo.toml or go.mod of a changed test's project that cannot be read, or a Cargo.toml parsed, leaves that project's
tests unjudged, and is a `not-run` finding to weigh at the manifest. One that cannot be stat'ed, for a reason other than
not being there, leaves them unjudged too, but its `not-run` finding is an `error`, which fails the gate: whose project
the tests are in cannot be told. To weigh are also Python tests the change adds or edits, the finding on no file but
naming theirs, when the reports are of `[[test]]` commands none of which says `pytest = true` and names a `junit`
report: no case is then known to be pytest's. The finding says which of the two is missing. Reports `--tests` names give
no such finding, as the key says nothing of them.

### Slow tests

**Slow tests** reads the same cases and matches them to the same tests as never-ran, judging nothing when never-ran does
not, and weighs each test whose longest case ran longer than `budgets.changed-test` in gate.toml allows, 5 seconds
unless it says otherwise: the time, rounded to hundredths of a second, must be over the limit, and the finding names it.
A slow test slows every run after it, the gate's own among them: flaky-tests reruns it, passes-at-base runs it at the
base, and mutation testing runs it against each mutant. A test is judged by its longest case, not by their sum: a Go
test's case already holds the time of its subtests, and each parameter set of a pytest test is a test of its own. A case
whose report gives no time counts for nothing. A test whose cases may be another's is not judged, as the time could be
the other's: a Python test whose case names a module that two test files could be, as pytest names `a/test_calc.py` and
`b/test_calc.py` both `test_calc` when it roots each in its own directory; or a Rust test in a file whose crate roots
are all where Cargo never looks for a target, matched by the end of its path, unless the list of the built tests
[never-ran](#never-ran) has made tells its cases. A Python test that ran only in classes that inherit it, as a contract
class's does, is judged by the runs of those that surely ran it and nothing in its place. Such a class and every class
it inherits from, the test's own included, have only bases told exactly, as [never-ran](#never-ran) says, so one that
inherits a class from outside the tree, as `unittest.TestCase` or `abc.ABC`, tells nothing, nor does a decorated one or
one inside a class or a function. The test's name is bound in them by one `def` of a class's body alone, not by an
assignment as `test_get = slow`, an import or a `def` under an `if`; no file assigns to an attribute of that name,
whatever it is an attribute of, as `TestMemory.test_get = slow` or `cls.test_get = slow`; and where two of the classes
define it, the one inherits from the other. The run's case is told to be such a class's only where the whole of its name
has one reading: a Python file of the tree and a split of the name into that file's module and the names after it, the
first of which the file may bind. The module can be the last parts of the file's path, as where pytest ran below the
tree's top, or can have directories above the tree before it, so a case `b.test_calc.TestMemory.test_get` may be of an
`a/b/test_calc.py`, a `b/test_calc.py` or a `test_calc.py`; where two of those may bind `TestMemory`, it judges no
inherited test, whichever holds the class. A file may bind a name when anything in its module's own scope does, an
import or an assignment under an `if` included, or a function that declares it `global`; when it has a `*` import; or
when it cannot be read or parsed. The tree's files are here all git lists outside `mutants/`, those it ignores and those
a checked-out submodule tracks included. So an `app/tests.py` that binds no `test_calc` is no reading of
`tests.test_calc.TestMemory.test_get`. A symlinked file is one of the tree's, as is each file of a symlinked directory
by its path through the link, but neither is ever told to have run the inherited test; one whose target is no such file
of the tree may bind any name. A symlink to a directory whose files the tree does not tell, as one outside it, one with
no file git lists, one that is or holds a repository that is no submodule, or one that holds such a link again, or a
symlink that leads nowhere, may hold any test, and with one in the tree no inherited test is judged. Not seen are a
symlink to a directory that git itself ignores, a symlink to a directory inside a submodule, a file a submodule does not
track, and a repository in the tree that is no submodule, by its own path: a case of a test there can be taken for the
inherited test's, which is then blamed for its time. The case of a class inside another judges no inherited test. A name
set by a call, as `setattr(TestMemory, "test_get", slow)`, or through `globals()`, as
`globals().update(TestMemory=made())`, is not seen. A Rust test of a package whose name another Cargo project of the
tree gives its own, which the gate takes for one package, can take the time of the other's test of the same path and
target. A test the change leaves alone is not judged however slow; with no report of the base's run, the gate cannot
tell a test the change made slower.

### Flaky tests

**Flaky tests** reruns the tests the change adds or edits, so a test that passed the build's one run by luck of
the order is caught. A test counts when the change adds or removes a line of it in a test file outside `mutants/`, as
above, from the line after the statement before it to its last: its decorators and the comments above its `def`
count, since a decorator replaced or removed changes the test, and so do lines removed right below it. pytest
decides which of those are tests. It runs them five times, alone, under pytest-randomly with seeds 1 to 5
(`-p randomly -p no:cacheprovider --randomly-seed=N`), each run in the judged project's Python (`python -m pytest`
with the Python that `--python` or the settings' `python` names, whatever `pytest` is on `PATH`) and within 30
seconds. They run in
a temporary copy of the working tree, so a report the project's `addopts` write, such as `coverage.xml`, lands in
the copy and the build's own stays as the gate reads it; a test that needs a file git ignores, such as a build
product, does not find it there. Each changed test file takes the configuration pytest would find for it: the first
in its own directory, else in the nearest one above it, up to the copy's top and never above it, in pytest's order
within a directory (`pytest.toml`, `.pytest.toml`, `pytest.ini`, `.pytest.ini`, then `pyproject.toml`, `tox.ini` and
`setup.cfg` with a pytest table or section). The tests are rerun once for each configuration found, given with `-c`
and with `--rootdir` its directory, or with an empty configuration for files under none; pytest runs from the copy's
top, and `--confcutdir` is the copy. So a `tests/pytest.ini` or `pkg/pyproject.toml` configures the tests under it,
and no `pytest.ini` or `conftest.py` that another account put above the temporary directory is read. A group that
cannot run is a finding about its tests alone:

- `mixed-results`: a test that failed under some seeds and passed under the others, at its `def`, naming the seeds
  of each. It depends on the order of the tests, on state another test leaves, or on randomness pytest-randomly
  seeds. An xfail counts as an outcome of its own, so a test that xfails under every seed is consistent, and one
  that xfails under some seeds and passes or xpasses under others is mixed. A run that skips a test, or leaves it
  out of its report (an `addopts` with `--maxfail`, say), neither passed nor failed it;
- `failed-every-run`: a test that failed under every seed that judged it, at least two, in the copy. It is not
  flaky. If the build failed it too, the failing tests list it; if the build passed it, it needs something the copy
  lacks, such as git's metadata, a file git ignores or a build product, and the reruns could not judge it.
  The gate does not compare the two, so the finding says both;
- `not-rerun`: the reruns could not judge the tests: a file that may be pytest's configuration could not be stat'ed,
  which the finding names, pytest could not start, took longer than 30 seconds, ended in a usage or collection error, or
  collected tests without listing their ids; a changed test file could not be read or parsed; or the temporary copy
  could not be made. After a run that went wrong, the finding says which earlier runs were judged, and the reruns stop
  there. A test that is not mixed and that fewer than two runs passed or failed is one of these too, at its `def`, once
  any run has told something. pytest runs at `--verbosity=-1`, which a `-v` or `-q` in the project's `addopts` or
  `PYTEST_ADDOPTS` does not change, nor its `verbosity_test_cases`;
- `not-removed`: the copy could not be removed afterwards; the reruns' results stand.

A change to a helper or fixture outside the tests' `def`s reruns nothing. The check adds at most six pytest runs of
30 seconds to the gate, the collection included, and only when the change touches a test. pytest-randomly must be
installed in the project's Python, so every pytest run there shuffles the tests too, printing the seed it used;
`-p no:randomly` turns it off, and `--randomly-seed=N` repeats an order.

Go's changed tests are rerun the same way, with go's own shuffling. A test counts when the change adds or removes a line
of it in a `_test.go` file, from the line above its `func` to the line before its closing brace: a top-level `TestX`,
`FuzzX` or `ExampleX`, which `go test -run` selects, its subtests running with it. In the same temporary copy of the
working tree, each package's tests are first built, as `go test -c`, within five minutes, so that a run's time goes to
the tests; then its changed tests run five times, alone and together, from the package's directory, as `go test -json
-count=1 -shuffle=N -run '^(TestA|TestB)$' .` with N from 1 to 5, each run within 30 seconds; `-count=1` keeps go's test
cache from answering in place of a run. A test that failed under some seeds and passed under others is `mixed-results`,
one that failed under every seed that judged it `failed-every-run`, and one that fewer than two runs passed or failed
`not-rerun`, as above; go reports no xfail. A run that cannot start, takes longer than 30 seconds, exits with a status
other than 0 or 1, fails without a test failing (a `TestMain` that exits does), or finds that the package's tests do not
build in the copy, ends that package's reruns with a `not-rerun` finding saying which earlier runs were judged; the
other packages' tests are rerun still. A build that takes longer than five minutes is a `not-rerun` finding on the
package's tests. The Go reruns add at most a build of five minutes and five runs of 30 seconds for each package the
changed tests are in.

### Surviving mutants

**Surviving mutants** mutation-tests the functions the change edits, so that code its tests run without checking what
it does is found; coverage counts such code as tested. A function counts when the change adds lines to it or removes
lines from it, decorators included, since a deleted guard clause needs a test as much as an added one: a top-level
function, or a method of a top-level class, in a Python file outside the test files and, as above, `mutants/`; but
not one whose file's base has a function of its name with the same code, its decorators, parameters, defaults,
annotations and body, whatever its comments and layout, as an edit to those alone changes nothing mutmut mutates; a
signature edited alone is an edit. A file that holds a `# pragma: no mutate` at the base or in the working tree has
each function the change touches mutation-tested, since where such a comment sits decides which lines mutmut mutates.
mutmut, installed in the project's Python, makes small changes to each, one at a time - an operator
swapped, a number or a string altered, an argument dropped - and runs each of these mutants against the tests that
call the function:

- `survived`: a function with mutants no test failed on, at its `def`: how many of its mutants survived out of how many
  were tried, and what the first three change, each as a line before and after. No test checks what those lines do;
- `untested`: a changed function that no test calls, at its `def`, with how many mutants it has; under
  `--test-contexts`, when no test of the selection reaches any changed function, each is one without that number, and
  mutmut is not started;
- `budget-reached`: mutmut ran out of time, as "budget reached after N of M mutants", N counting the mutants it tried
  against a test, as the `survived` counts do. What the N showed is listed; the others may survive too. It also names,
  with their files, the changed functions in modules mutmut had not reached when it was stopped: it saves a module's
  mutants, none or more, in `mutants/<path>.meta` once it has made them all, and theirs had none;
- `not-mutated`: a changed function mutmut does not mutate, at its `def`, with the reason: its file is outside
  `[tool.mutmut]`'s `source_paths`, a script with no `.py`, which mutmut never reads, or left out by `only_mutate` or
  `do_not_mutate`; it is decorated, other than with
  `@staticmethod` or `@classmethod` alone; or it is `__new__`, `__getattribute__` or `__setattr__`. And a function
  mutmut was given but made no mutant of, with the cause where the gate can tell it, a `# pragma: no mutate block` on
  the line its header ends on, the one form of mutmut's pragmas the gate recognises and names as the cause, or
  `do_not_mutate_patterns` matching each statement in it, else every cause there can be: it has nothing mutmut
  mutates, `do_not_mutate_patterns` or `mutate_only_covered_lines` leave its lines out, a `# pragma: no mutate` keeps
  them out, or the gate could not read mutmut's names for its mutants. A block pragma on a line of its own above the
  `def` or atop its body, one on its class, and a `start`/`end` pair around it keep a function out too, and get that
  list;
- `not-run`: mutmut could not start, as where a file that may be pytest's configuration cannot be stat'ed, failed, as it
  does when a test fails, or left results the gate could not read; the rules name no `source_paths`, or give a key the
  gate reads a value that is no list of strings; there are no rules, no `pyproject.toml` beside the settings ([whose
  rules judge a change](#whose-rules-judge-a-change)); the directory to copy the tree into could not be made; or a
  changed file could not be read or parsed;
- `not-removed`: the copy mutmut ran in could not be removed afterwards, named so that it can be; the findings stand;
- `not-narrowed`: `--test-contexts` was given, but its file could not tell which tests reach the changed functions, so
  mutmut was given its whole test selection, with the reason (see below). The other findings stand.

mutmut runs in the project's Python, on a copy of the working tree, so the working tree stays as it was; its state,
`mutants/`, goes into the copy too, where gremlins, run there after it, removes it first. Its own selector, mutant names
such as `pkg.x_parse__mutmut_*`, picks which mutants run only after mutmut has made a mutant of every function, which
took minutes for octoflow's Python engine. So in the copy, each function and class the change does not touch in the
files mutmut mutates gets mutmut's `# pragma: no mutate block` at the end of its header, and mutmut skips it; the copy's
other files, the tests among them, are neither read nor changed. The rules' `[tool.mutmut]` says what can be mutated
(`source_paths`, `only_mutate`, `do_not_mutate`), which tests run (`pytest_add_cli_args_test_selection`), what the tests
read beside the code (`also_copy`), and which lines are left alone (`do_not_mutate_patterns`); see [whose rules judge a
change](#whose-rules-judge-a-change). Python files are decoded by a byte order mark or a coding cookie, as [reading the
source](#reading-the-source) says. mutmut runs pytest in the copy's `mutants/`, where it puts the mutated code. Its runs
get, with `-c`, the configuration of the tests mutmut runs, found as the reruns find a test file's: from each path the
test selection (`pytest_add_cli_args_test_selection` and `tests_dir`) names, a directory looked up from itself, or from
the copy's top when it names none; or, with `--test-contexts` (see below), from the files of the tests it records under
those paths. An option's value given apart from it, as `--ignore tests/legacy`, counts as a path. That is the project's
own, which `also_copy` puts in `mutants/` so that paths in it, such as `pythonpath`, name the mutated code, or an empty
one; and `--confcutdir` is `mutants/`. Both are added to the table's `pytest_add_cli_args`, so these runs too read no
`pytest.ini` or `conftest.py` from above the copy. mutmut takes one configuration for all its runs, so tests under more
than one get a `not-run` finding, as does a change to a function where the project's Python has no mutmut, or the
settings have no `pyproject.toml` beside them.

**Which tests mutmut runs.** Before it tries a mutant, mutmut runs its whole test selection three times: to find which
tests call each function, to check that they pass, and once more with `-x` until the first test that calls a mutated
function. Over a large suite, those runs alone can take longer than the budget. With
`--test-contexts COVERAGE`, the gate narrows `[tool.mutmut]`'s selection first, to the tests that both:

- the coverage.py data file `COVERAGE` records running a line of a mutated function's body, by their pytest node ids;
- pytest collects in the copy, run with `--collect-only` and the selection and `pytest_add_cli_args` that mutmut's own
  runs get, so pytest itself applies their paths, `--ignore`, `--deselect` and the rest.

A project's pytest `[[test]]` command writes the file, by default `.coverage`, when it runs with pytest-cov's
`--cov-context=test`, and whoever starts the gate passes it. pytest names the tests from its rootdir, which must be the
tree's top, as it is for mutmut's runs: a command such as `pytest tests/` that finds a configuration in `tests/` roots
them there unless it is given `--rootdir=.`.
mutmut then runs those tests three times. For octoflow's PR #113, 253 mutants of 7 functions of its Python engine, that
is 312 tests of 1351, and mutmut took 77 seconds instead of 709 on the build host, with the same verdicts, mutant by
mutant. The cost grows with the tests that reach the change, not with the suite: a change to a function nearly every
test calls still costs about as much as before. The collection runs in the gate's copy of the tree, which holds every
tracked file, where mutmut's own copy holds `source_paths`, `also_copy` and `tests/`; a selection that reaches
outside those is collected wider than mutmut runs it.

The file must hold the run's contexts as pytest-cov writes them (`<node id>|run`, `|setup`, `|teardown`), recorded by
coverage's C tracer: `[tool.coverage.run] core = "ctrace"` in `pyproject.toml`. Under Python 3.14, coverage's default
core, `sys.monitoring`, records each line for only the first few tests to run it, so mutmut would miss tests that kill
its mutants and report them as survivors. Any of these makes a `not-narrowed` finding, and mutmut runs the whole
selection: the file cannot be read, holds no test's context, names none of its tests from the tree's top, or does not
measure a changed function's file; no line in it is recorded for at least a tenth of the tests it records, as that
core writes it; or pytest's collection of the selection fails or does not finish. Without `--test-contexts`, as in a
local run, mutmut runs the whole selection.
Tests that reach a function only in a subprocess count neither in mutmut's own record nor in the file.

`--mutation-budget SECONDS`, else the settings' `budgets.mutation`, 600 by default, bounds mutmut's run, counted from
the start of the check: what readies the run, copying the tree, reading `--test-contexts` (at most 35 seconds) and
collecting the selection (at most 35 more), takes from it. Stopping mutmut takes at most 15 seconds more: SIGINT, 10
seconds to exit, a kill of its process group, and 5 seconds to read what it printed. Listing its results then takes at
most 60 seconds, its stop included; what each survivor changes is read from the mutants mutmut wrote, as `mutmut show`
reads it, with no process started. So the check takes at most the budget and 75 seconds; when readying the run outlasts
the budget, mutmut does not start, and the check takes as long as readying did, with a `budget-reached` finding saying
so. The defaults were set for octoflow, whose orchestrator gives a quality build 1200 seconds (its `QUALITY_TIMEOUT`):
with the flaky-tests check's three minutes, passes-at-base's two, misses-change's two and the test run, such a build
stays inside them when Jenkins starts it without a wait in the queue. A build whose gate has already failed spends none
of the four's time, as it skips them.

**Mutants mypy refuses.** No test needs to kill a mutant that the type checker refuses, so where the rules'
`[tool.mutmut]` sets no `type_check_command` and mypy judges a mutated file, as `[linters] mypy` or its own globs say,
the gate gives mutmut mypy as its type check: once mutmut has made its mutants, mypy runs over them in the copy's
`mutants/`, by the rules' `[tool.mypy]`, as the gate lints with it. mutmut runs no test on a mutant mypy refuses, which
is neither a survivor nor among the mutants tried, and counts in `metrics.mutation`'s `untried`. A mutant is refused
when mypy finds more errors in it than in the function as the change leaves it, so an error the function already has,
or one outside it, refuses none. mutmut puts all of a method's mutants into its class, where one can clash with the
others over an attribute's type, so a method's mutant that looks refused there is a suspect only: mypy then checks the
code as the change leaves it, and once more for each suspect with that one edit made in its place, and refuses the
suspect when the edit adds an error.

mypy's runs take from the budget, at most a quarter of what is left of it when mutmut starts. The run over the mutants
and the one over the code without them each cost about what linting those files does. Each suspect costs one more run,
which checks again only the edited module and what depends on it: about a second for a module of 627 lines that imports
none of the project's, on a busy host with mypy 2.4. The suspects mypy has not reached when its quarter is up are tried,
not refused, and when it runs out before the first run ends, all mutants are. The same holds where mypy is missing,
fails, or is to check a file that mutmut does not copy into `mutants/` (`also_copy` adds one). A `type_check_command` of
the rules' own runs in place of it, as mutmut runs it, and an empty list, `[]`, turns the type check off.

A table can keep mutmut off texts that no test reads word for word, such as argparse's help and descriptions:
`do_not_mutate_patterns = ['\bhelp=', '\bdescription=']`. mutmut matches each pattern against each source line and
skips every expression that starts on a matching line, with all it holds, so a text's later lines are skipped too, and
so is a whole `add_argument(...)` or `add_parser(...)` call that starts on its `help=` or `description=` line. A change
to such a text alone makes no mutant. Flag names that start a line of their own are still mutated.

**Rust's mutants.** After mutmut, with what is left of the one `--mutation-budget`, the check mutation-tests the Rust
functions a change edits outside the tests with [cargo-mutants](https://mutants.rs/): a `fn` with a body, from its `fn`
line to its closing brace, that the change adds a line to or removes lines from, as Python's are chosen, outside test
code in a `.rs` file of a Cargo package that is not among the tests (as for test integrity). A file the gate cannot
parse is a `not-run` finding, its functions not mutated. The languages share the one budget in turn, Python, Rust, then
Go (below): each has an equal share of what those before it left, among itself and the languages after it that have
something to mutate, so it also takes whatever an earlier one left unused. With Python and Rust to mutate, mutmut gets
half the budget and cargo-mutants the rest; with Go as well, mutmut a third, cargo-mutants half of what is left and
gremlins the rest; a change with no Python functions to mutate gives cargo-mutants all of it, or half with Go to mutate.
A `budget-reached` finding names the seconds of the share its tool was stopped at. cargo-mutants mutates only those
functions, given as one `--re` each that matches its mutants by their file and line (`^src/lib\.rs:(?:5|6|7):`),
`--in-place` in the gate's copy of the working tree, once per Cargo workspace (that of the nearest `Cargo.toml`
above the file, as `cargo locate-project` tells it), with `--test-tool nextest`, `--minimum-test-timeout 60` and
`--timeout-multiplier 2`: each mutant's tests have twice as long as the unmutated baseline's took, and at least 60
seconds, while the baseline runs bounded only by the budget, so a workspace whose tests take longer than a minute still
has its mutants tried. Its outcomes, from `mutants.out/outcomes.json`, count as mutmut's do: a missed mutant survived; a
caught one, and a timeout, did not; an unviable one, which does not build, was not tried. A change outside functions,
such as to a `use` or a `const`, gives nothing. The findings are mutmut's kinds:

- `survived`: a function with missed mutants, at the line its `fn` starts, with how many of its tried mutants survived
  and the first three, each by its line and cargo-mutants' description, such as `replace > with == in unchecked`;
- `budget-reached`: the budget ran out, before cargo-mutants started (it needs the 15 seconds of its stop, as mutmut
  does) or while it ran, with how many mutants it had tried; the workspaces after it are `not-run`;
- `not-run`: cargo-mutants could not start, wrote no outcomes the gate can read, or found the unmutated baseline not
  passing, as for tests that fail or code that does not build in the copy, with what its log says went wrong: the first
  test's panic, cut as a failing test's detail is, or the first compiler or cargo error with its location, whichever
  comes first, else the log's last line, since the log goes with the gate's copy; the copy could not be made; or a
  changed `.rs` file could not be parsed;
- `not-mutated`: a changed `.rs` file with no `Cargo.toml` above it, one below a `Cargo.toml` that cannot be stat'ed,
  naming it, one whose workspace cargo cannot tell, or one whose workspace's directory is not above it, as a
  `package.workspace` can name;
- `not-removed`: the copy could not be removed afterwards; the findings stand.

cargo-mutants' own skip attribute, `#[mutants::skip]`, also inside a `cfg_attr`, wrapped or not, is a suppression: the
quality file lists the change's, as it lists an `#[allow(...)]`. Each run builds into a new target directory outside
the copy, so it builds the workspace and its dependencies anew within the budget. That rebuild is accepted: no build
read on 2026-12-12 (octoflow-ai `main`'s, gates 0.21.0 to 0.25.0) showed this check's budget reached, though none of
them gave the check a function to mutate.

**Go's mutants.** After cargo-mutants, with what is left of the budget, shared as for Rust's, the check mutation-tests
the Go functions a change edits with [gremlins](https://gremlins.dev/): a function or method, from its `func` line to
its closing brace, that the change adds a line to or removes lines from, as Python's are chosen, in a `.go` file of a Go
module that is not a `_test.go` file nor in a `testdata` directory, and that the gate reads ([reading the
source](#reading-the-source)), so not a vendored, generated or symlinked one; but not one whose file's base has a
function of its name with the same declaration, its receiver, parameters, results and body, whatever its comments and
layout, as an edit to its comments or layout alone changes nothing to mutate; a signature edited alone is an edit.
gremlins runs as `gremlins unleash --silent=false --output-statuses lctkvsref --output= --threshold-efficacy 0
--timeout-coefficient 10 --diff <base> --coverpkg ./... --integration --dry-run=false`, and with those of
`--threshold-mcover=0 --threshold-mutant-coverage=0 --fail-on= --timeout-min=0s --timeout-max=0s --mutant=
--coverage-profile= --compile-allowance=0s` that `gremlins unleash --help` defines (the first up to 0.9 and the second,
its new name, from 0.10; of the others none in 0.6, all but the last in 0.8, all from 0.9), with `-count=1` added to
`GOFLAGS`, in the directory of the go.mod nearest above the functions' files, once per module, in the gate's copy of the
working tree. It first runs the module's tests for their coverage of the whole module, then each mutant against all of
the module's tests, so a mutant only another package's tests catch is caught, at the cost of the budget; and mutates
only what it reads as changed from `git diff --merge-base <base>` (from gremlins 0.7.0, `git -C <module> diff --relative
--merge-base <base>`): the gate puts a `git` first on its `PATH` that answers either with the edited functions' lines,
answers the question gremlins asks from 0.8.0 for the files git does not track, `git -C <module> ls-files --others`,
with none, and passes any other to git, so gremlins mutates the edited functions whole, though the copy has no
repository. gremlins 0.9 asks only inside a repository, the nearest directory up from the module with a `.git` or a
`.jj`, and asks jj where that has a `.jj`: so the gate puts an empty `.git` file in the module's directory in the copy,
where it has none, and removes any `.jj` there. The flags pin what a module's `.gremlins.yaml` could otherwise change
under the gate: every mutant's line printed, on standard output, where gremlins 0.9 would print them on standard error
for a JSON report there; no dry run, which tries no mutant; no coverage profile in place of gremlins' first run of the
module's tests, without which tests that fail anyway would count every mutant caught; no bounds on a mutant's timeout
but gremlins' own; and a timeout for each mutant's tests of ten times what gremlins' first run of the module's tests
took, a run the test cache cannot shorten to milliseconds, which would time out every mutant and count it caught. Up to
gremlins 0.8 that timeout also covers building the mutant; from 0.9 the build has two minutes of its own on top, and the
60-second floor 0.9 puts under a package's own timeout does not apply, since `--integration` times every mutant by the
whole run. Which mutators run stays the module's choice, and so does its `exclude-files`, but what that key hides is a
finding: where gremlins printed no mutant of some changed function and the module's `.gremlins.yaml` mentions the key,
once every module's mutants were tried, the gate runs it there again, with `--dry-run=true --exclude-files=` in place of
`--dry-run=false`, which lists the mutants there would be without the key and tries none, at the cost of the module's
tests once more, out of the budget the mutants left; it adds nothing to quality.json's counts. A function with a mutant
there is `not-mutated`; one that holds nothing to mutate, or whose every mutant a `//nomutant:` directive skips, gives
no finding, as without the key. gremlins writes its report only when it finishes, so the gate reads the line it prints
for each mutant, which a run the budget stopped has printed for those it tried. A mutant that LIVED survived; a KILLED
one, and one TIMED OUT or, from gremlins 0.9, RUN TIMED OUT, did not; a FLAKY one (0.9), killed and then passing every
test when rerun, which only a `.gremlins.yaml` setting `confirm-kills` brings about, survived, since the module asked
for kills to be confirmed and this one was not; one NOT COVERED is on a line no test runs; a NOT VIABLE one, which does
not build, was not tried, nor was an ERRORED one (gremlins 0.8.0), whose tests could not run or ended without a verdict.
gremlins 0.6.0 and 0.7.0, which have no ERRORED, print every mutant for the unknown `e`, and 0.8, which has no FLAKY,
for the unknown `f`. A run with no mutant KILLED or LIVED but one at least TIMED OUT, RUN TIMED OUT, ERRORED, NOT VIABLE
or FLAKY, which gremlins ends with exit status 19 from 0.8, is a finished one, its mutants counted the same way, and so
is one that ends with 10 or 11, a threshold missed, or 12, a mutant in a `fail-on` status: no flag reaches gremlins
0.9's `unleash.threshold.packages` and `unleash.threshold.min-mutants`. Any other status but 0, of a run the budget did
not stop, is a failure, as where gremlins refuses a key of the `.gremlins.yaml`: a package it cannot find in the module,
or `mutant`, which only its command line may set. The findings are mutmut's kinds:

- `survived`: a function with mutants that lived or were FLAKY, at its `func` line, with how many of its tried mutants
  survived and the first three, each by its line, column and gremlins' kind, such as `line 13, column 11:
  CONDITIONALS_BOUNDARY`;
- `untested`: a function with mutants on lines no test runs, with how many;
- `budget-reached`: the budget ran out, before gremlins started (it needs the 15 seconds of its stop, as mutmut does)
  or while it ran, with how many mutants it had tried, or before it had listed what `exclude-files` hides; the modules
  after it, whose mutants were not tried or whose hidden ones were not listed, are `not-run`;
- `not-run`: gremlins could not start, or failed, as it does when a test of the module fails or it refuses a key of the
  module's `.gremlins.yaml`, quoting its `ERROR:` line, which names the key; it could not list its flags, or what
  `exclude-files` hides; the module's `.gremlins.yaml`, or a `.gremlins` of another extension that gremlins would read
  first (`CONFIGURATION_NAMES`, `crates/gate/src/surviving_mutants/go.rs`), cannot be stat'ed, which the finding names,
  gremlins then not being run, since it passes over such a file without a word; a function with
  ERRORED mutants, whose tests gremlins could not run, at its `func` line, with how many and the first three, as for
  `survived`; a changed file could not be parsed; the copy could not be made; mutmut's state, `mutants/`, which
  gremlins' `./...` would take for more of the module's packages, could not be removed from it; or the module's
  directory in the copy could not be given its `.git` file or rid of its `.jj`;
- `not-mutated`: a changed function whose file lies under no go.mod in the copy, or under one that cannot be stat'ed,
  naming it, or one that `exclude-files` in its module's `.gremlins.yaml` keeps from being mutated, at its `func` line,
  naming the key and the file;
- `not-removed`: the copy could not be removed afterwards; the findings stand.

### Passes at base

**Passes at base** runs the tests the change adds or edits, picked as flaky-tests picks them, against the base's code,
since a test that passes without the change cannot be what shows the change works: coverage counts the lines it runs,
surviving-mutants sees only the functions the change edits, and test integrity only tests getting weaker. For a bug
fix, a test that fails at the base is the proof the bug was reproduced. The check runs only when the change edits,
adds or deletes Python source outside the tests: a `.py` file, or a script whose `#!` names python in the working
tree or at the base, that is not a test file (as for test integrity) or a file that goes with the tests, by default a
`conftest.py` or one under a `tests` directory.
A change to the tests alone, or to the tests and the docs, has no "without the change" a test could see. The base
is every file git tracked at `--base`, as a checkout writes it, one `.gitattributes` marks `export-ignore` included,
with every one of the change's files that belong with the tests (those three kinds) taken from the working tree, or
removed where the change removed it, so the changed tests keep their fixtures and data. A submodule holds the files of
the commit the base records for it, from its own repository in the working tree, unless it is one of those files, as a
fixture repository under `tests/` whose commit the change moves, which then holds the files of the commit its checkout
in the working tree is at; one that is not initialised there, or lacks that commit, is left empty, and a `not-run`
finding names it. pytest, in the project's Python, with the configurations flaky-tests' reruns get, found the same way
in the base, once for each, and the copy's own `TMPDIR`, first collects the changed test files with
`--continue-on-collection-errors`, then runs those of the changed tests it collected, all within the one time limit:

- `passes-at-base`: a test that passed at the base, each of its parameter sets that pytest did not skip included, at
  its `def`. A test that fails or errors there tests the change and gives nothing; so does one pytest does not collect
  there: a test whose file cannot be imported at the base, or that lies under a `conftest.py` that fails to load there
  through a file the change edits, the `conftest.py` itself or a helper it imports, whatever it raises, typically
  because it reaches for what the change adds (such a `conftest.py` hides only the tests under it, and the others are
  collected in one more run), and a `test_*` method of a class pytest does not take for a test class. A refactor that
  keeps behaviour gives these findings rightly: the author says it is one, and the reviewer judges;
- `budget-reached`: `--base-run-budget SECONDS`, else the settings' `budgets.base-run`, 120 by default, shared by the
  collection and the run, ran out; the finding says when, and how many of its test cases the run had run. pytest runs in
  a session of its own, and is killed with every process it started;
- `not-run`: pytest could not start, stopped before it collected (as for a plugin a `conftest.py` names that cannot be
  imported), failed to load a `conftest.py` through no file the change edits, as the base itself fails there, stopped
  with another usage error, or wrote no readable report; the run imported the project's code from the working tree
  (below); a submodule was left empty (above); a changed test file could not be read or parsed; a file that may be
  pytest's configuration could not be stat'ed, which the finding names; or the copy could not be made;
- `not-removed`: the copy could not be removed afterwards; the findings stand.

The base's code is what the copy's import roots, its top and its `src/` when it has one, and its configuration, such
as `[tool.pytest.ini_options] pythonpath`, put on the path. The roots go on `PYTHONPATH`, ahead of site-packages and of
what an editable install puts there, so a `src/` layout installed editable into the project's Python is judged at
its base. A project whose code the run still imports from the working tree cannot be judged: one installed editable
from a directory other than those roots, or through an import hook placed ahead of Python's own path search. The run
writes where each module it imported came from, and one that took a project file of the working tree's, whether for a
changed test, a `conftest.py` or a helper, is one `not-run` finding naming the packages, with no test judged.

Rust's tests are judged the same way after Python's, with what is left of the one `--base-run-budget`, when the change
edits Rust code outside the tests: a `.rs` file of a Cargo package that is not among Rust's tests (as for test
integrity), edited outside its test code, added, deleted or renamed. The changed tests are the tests, read as test
integrity reads them, whose lines, attributes included, the change adds to or removes from. They run in the copy of the
base made as above, which takes these files from the working tree too: Rust's test files, the files that go with the
tests (by default any file under a `tests` directory), and a `.rs` file the change edits only inside its test code. A
test in a file the change also edits outside its test code cannot be separated from the code it tests, and is a
`not-run` finding at its `fn`. Each Cargo target the changed tests are in is built and run on its own, with `cargo
nextest run --no-fail-fast`, and `--locked` where the base tracks the workspace's `Cargo.lock`, as clippy, filtered to
its tests (`-E 'test(=path::name)'`, with the parameter sets of one a macro may run in several, told from the tests of a
module of its name as [misses change](#misses-change) tells them), in the copy's package directory, with a target
directory and a nextest store outside the copy and the gate's own nextest configuration in place of the copy's. The
targets are found from the copy's module tree and `cargo metadata`: each crate root whose `mod name;` items, a `#[path]`
on one included, reach the file (a crate root being a `.rs` file no such item reaches), matched to the target of the
package nearest above it whose root file it is, so a `[[test]] path`, a module of `src/main.rs` beside a `src/lib.rs`,
benches and examples are each run in their own target. A test in a module several targets share, as a
`tests/common/mod.rs` two integration tests declare, is run in each, and passes at the base only if it passes in every
one. A build script's crate root, as one that `#[path]`s a module of the library, adds no target. A test no target
builds is a `not-run` finding, and so is one reached from a crate root whose target cannot be told, since that target
may build it too: one whose package `cargo metadata` cannot read, one below a `Cargo.toml` that cannot be stat'ed, which
the finding names, or that the package nearest above it lists as no target's root. A target whose tests do not compile
at the base (rustc's `could not compile`) counts as failing there, which is what the check expects of a test that needs
the change, and gives no finding: so a change that adds a function and a test file calling it is judged as one whose
tests fail at the base. Any other cargo error, as a lock file `--locked` refuses, is a `not-run` finding. The findings
are those above, `cargo nextest` in place of pytest; a test passes when every case nextest reports of it passed, and a
test it did not report, as one a `cfg` leaves out at the base, gives nothing. A test edited by removing its first
attribute, as an `#[ignore]`, counts as edited. The target directory is new for every run, so each run compiles the
package's dependencies anew, within the budget. That rebuild is accepted: no build read on 2026-12-12 (octoflow-ai
`main`'s, gates 0.21.0 to 0.25.0) showed this check's budget reached, though none of them gave the check a test to run.

Go's tests are judged after Rust's, with what is left of the same `--base-run-budget`, when the change edits Go code
outside the tests: a `.go` file of a Go module that is not a `_test.go` file and lies in no `testdata` directory. The
changed tests are those flaky-tests reruns: a top-level `TestX`, `FuzzX` or `ExampleX` of a `_test.go` file whose lines
the change adds to or removes from. They run in the copy of the base made as above, which takes the change's `_test.go`
files, the files under a `testdata` directory and the files that go with the tests from the working tree too, so a
Python test that reads a Go package's `testdata/` sees the working tree's; but a file there that is code under test of a
language whose changed tests run in the copy, as a `.py` module when Python's do, is the base's, while one that
`test-files.support` matches is always the working tree's. The copy is made once, only when one of the three languages
has tests to run at the base. Go has no test code inside a file of code, so no Go test is inseparable from what it
tests. Each package's changed tests run together, once, from the package's directory, as `go test -json -count=1 -run
'^(TestA|TestB)$' .`, killed when the budget runs out. A package whose tests do not build at the base counts as failing
them, which is what the check expects of a test that needs the change, so a change that adds a function and a test
calling it gives no finding; a test that fails or is skipped there, or that the run does not report, gives none either.
The findings are those above, `go test` in place of pytest: a stop at the budget is `budget-reached`, and each package
after it `not-run`; a go test that cannot start, exits with a status other than 0 or 1, or fails without a test failing,
is `not-run`.

### Misses change

**Misses change** asks of each test the change adds or edits, picked as passes-at-base picks them, whether it runs any
of the code the change adds or edits at all: passes-at-base asks whether a test needs the change, and a test added
beside a code change that executes none of the changed lines tests something else. It judges each of Python, Rust and Go
whose code under test (as for passes-at-base) the change adds lines of code to: lines the language's front end reads as
code, outside test code, so a change to comments, blank lines or docstrings alone gives the language nothing to reach,
as for untested-edit. A test is judged by that language's changed code alone, and its reach is its own coverage:

- Python: the coverage contexts of `--test-contexts`, a coverage.py data file of the tree's test run with a context per
  test, as `pytest --cov-context=test` writes it, when it is given, with no pytest run; a test's node ids, each
  parameter set, count together. Without it, the changed tests run once more, once for each pytest configuration they
  fall under (as for passes-at-base), those pytest collects, in a copy of the working tree, by the project's Python with
  pytest-cov (`--cov=<copy> --cov-context=test`) and coverage.py's `ctrace` core, which records each line for every test
  that runs it, with the copy and its `src/` ahead of an editable install on `PYTHONPATH`, as for passes-at-base; a
  project without pytest-cov gets a `not-run` finding at each test saying so;
- Go: one `go test -json -count=1 -coverprofile=<file> -coverpkg=<module>/... -run '^TestX$' .` per changed test, from
  its package's directory in the copy, so that the profile counts every package of the test's module;
- Rust: one `cargo llvm-cov nextest --ignore-run-fail` per changed test and Cargo target that builds it, the target
  found as passes-at-base finds it, filtered to the test, with the parameter sets of one a macro, as rstest, may run in
  several (`-E 'test(=path::name) | (test(/^path::name::/))'`; where the source holds a module of its name, the tests
  that the target's build says are written in the test's lines instead, as for [never ran](#never-ran), or, when it does
  not say, less each test the source shows in that module), `--locked` where the copy holds the workspace's
  `Cargo.lock`, with an LCOV report of the whole workspace (`--workspace`, every other member given to
  `--exclude-from-test`), read as `--coverage` reads one, and one target directory and nextest store outside the copy
  that every run builds in (`--no-clean`). Where the working tree's target directory holds a build of cargo-llvm-cov's
  own, in `llvm-cov-target`, as a `[[test]]` command that runs it there has just made, the compiled dependencies that
  build last used for the test's package are first copied into the runs' target directory; the tree's build is never
  written. The workspace's own packages are not copied, since Cargo would compile them again for their newer sources in
  the copy. Cargo also compiles again, within the budget, each dependency whose copy does not fit the run: one built
  with other flags, or with features only another member asks for, as in a `--workspace` build; and all of them where
  there is no such build.

The runs share one copy of the working tree, made only when a language has tests to run, so a coverage file a run
writes never replaces the build's. They run in turn, Python's, Rust's, then Go's, within one budget,
`--test-reach-budget SECONDS`, else the settings' `budgets.test-reach`, 120 by default, counted from the check's start;
quality.json's `timings` gives the check's `budget` with each language's seconds. A test that fails still ran its
lines, and is judged. The findings:

- `misses-change`: a test whose coverage reaches none of its language's changed lines of code, at its `def`, `fn` or
  `func`, naming the files of that code;
- `budget-reached`: the budget stopped a run or left no time to start it, at each test the run was for;
- `not-run`, each at its test: a test the budget left unrun; a Python test pytest does not collect; a test its run
  skipped or did not report, or that `--test-contexts` records no context of; a test whose coverage could not be
  collected or read: the tool could not start or failed, as on a compile error or a package whose tests do not build,
  its report or data file did not parse, its Cargo target cannot be told, or a go.mod, a Cargo.toml or a file that may
  be pytest's configuration cannot be stat'ed, which the finding names; `--test-contexts` that cannot tell the tests'
  reach, for the reasons surviving-mutants gives; a test whose coverage data measured none of its language's changed
  files, as when the project's coverage settings omit them all. A changed test file that could not be read or parsed is
  one on the file, and a copy that could not be made one with no place. Never a `misses-change` in its place;
- `not-removed`: the copy could not be removed afterwards; the findings stand.

The files the data measured decide: a changed file it did not measure, beside one it did, counts as run by none of
the test, as a file of another Go module or of a Rust package the test's program does not hold is. A changed Python
file that no test imports is measured all the same, as `--cov` measures a file under it. A Rust report also lists the
files of each workspace member whose test binaries an earlier run left in the shared target directory.

### Vague names

**Vague names** lists the names a change binds that tell a reader nothing about what they hold: `data`, `info`, `value`,
`status`, `handle` and `manager` (`VAGUE_WORDS` in `crates/checks`), in any case, or a name ending in one after an
underscore, such as `raw_info` or `MAX_VALUE`, or as its last CamelCase word, such as `InfoManager`, `UserData` or
`HTTPStatus`, but not `InfoStore` or `Username`; the CamelCase rule holds for a variable too, as `rawInfo`. A name
counts where a line the change adds to a Python file, a `.py` file or a script whose `#!` line names python, binds it:
an assignment to a name or to an attribute of `self` or `cls`, a parameter, a `def` or `class`, a `for` or comprehension
target, a `with`'s or an `except`'s `as`, an import's `as`, a `match` pattern's capture, or a type parameter. Each is a
`vague-name` finding once per file, at its first such line; a binding on a line the change did not add is never
reported, though an added line binding the same name is. An import without `as`, as `from http import HTTPStatus`, binds
a name its module chose and is never reported. A function marked `@override` (PEP 698) is skipped, name and parameters,
since its base class fixes them; an override without the mark is reported. `result` is not on the list,
since the rules allow it for what a function returns. A file the change adds lines to that cannot be decoded or parsed
is a `not-read` finding.

Rust is read the same way, by the bindings [reading the source](#reading-the-source) lists: a name counts where a line
the change adds to a `.rs` file binds it, by any kind of binding listed there, from a `let` to a `use ... as`. The name
and parameters of each `fn` of an `impl Trait for T` are skipped, as `@override` is in Python, since the trait fixes
them, and so is the name of each `type` and `const` it holds, as serde's `type Value`; what such a `fn`'s body binds is
still read, as is every item of an inherent `impl`. A `.rs` file that does not parse is a `not-read` finding at the line
the parser stopped at.

Go is read the same way, in a Go module's `.go` files, tests included: a name counts where an added line binds it by
`:=` (in a statement, an initializer, a `range`, a type switch or a `select` case), `var`, `const`, a parameter, a
receiver, a named result, a function, method, type or interface method, or an import's own name. Which interface a
method implements, and so whether its name was the author's choice, cannot be told from its file, so every method's name
is read, as an override without `@override` is in Python: `func (v Version) Value() (driver.Value, error)` is a finding
to weigh.

### Untested edit

**Untested edit** is one finding to weigh, `untested-edit`, for a change that adds or removes a line of code and adds or
edits no line of a test, whatever its size: coverage is judged only from 20 new lines up, and a test the change did not
touch may run a line it changed without checking what the line does. A line of code is one of a Python, Rust or Go file
that is code under test as **Passes at base** counts it, outside its test code, that holds a token other than a
comment's or, in Python, a docstring's ([reading the source](#reading-the-source)); so a change to comments, docstrings
or blank lines alone, or a rename alone, edits no code, and deleting a file edits its lines of code. Code the change
moves edits none either: a function it adds whole that has the name and the rest of the code, decorators or attributes,
signature and body, layout and comments aside, of one it removes whole from a file of the same language, so that one
whose parameters, result type or decorators change as it moves counts as edited; and, the same way, any item at a file's
top level, a class, a struct, a type or a constant, its name and code compared, Python's docstrings aside; a method
inside a class so moved pairs with nothing else. Nor does a `package` clause or an import (Python's `import` and `from
... import`, Rust's `use`, `extern crate` and `mod name;`) the change adds or removes when all the other code it edits
in that language is moved, and some is, test code not counted either way; one moved alone is no code moved. So splitting
a file, its new file's clause and imports, the imports the old one drops and a `mod` or re-exporting import the split
needs, edits nothing. An item moved out of a group, as one constant of a Go `const (...)` block, is no item moved whole.
Every line of a file of code that cannot be read counts. A line of a test is one of a file's test code that holds code,
in the working tree, as **Rust tests** and **Go tests** under test integrity and gate.toml's test files say, a Rust
`#[cfg(test)]` module's included, but for a test moved as above; a test the change only removes, or whose comments alone
it edits, is no test added or edited. A doctest, in a Rust doc comment or a Python docstring, is neither code nor a
test. A file the change adds or edits that no front end reads, as a fixture's data, counts as a test touched when
`test-files.support` or `test-files.golden` names it or it lies in a `testdata` directory, as a fixture is part of what
a test checks. The finding is on the first line of code the change adds, Python's files first, then Rust's, then Go's,
or, where it adds none, on the first file it removes code from.

### The verdict and the quality file

The gate is `GATE: ERROR` when any of these holds, and `GATE: OK` otherwise:

- a finding on a line the change adds, a finding of ruff, mypy, pymarkdown, shellcheck or actionlint on an older line
  whose fingerprint the base had fewer of ([above](#the-linters)), or a finding of a failing check that it does not
  weigh;
- a linter that is missing, fails, or exits "found something" with nothing the gate can read, or a Cargo workspace
  that clippy cannot compile. A gate that cannot run a check never reports it as passed. mypy's errors only in files
  the gate does not judge, as one git ignores that a judged file imports, fail nothing, unless mypy also prints a line
  the gate cannot read, names a judged file through a link, or a judged file has a `:` or a newline in its name, since
  the errors may then be a judged file's. The later lines of a message that spans several, as a `@deprecated` text can,
  are such lines;
- a file a linter reads, by the globs in the table above or the settings', with a character that linter ends a line at
  and git does not, on any line up to the last one the change adds to it, whichever commit put it there. For every
  linter but clippy that is a carriage return not followed by a newline; actionlint also ends a line at NEL (U+0085),
  U+2028 and U+2029, though YAML 1.2 does not (see the comment on it in `LINTERS`, `crates/gate/src/linters.rs`). rustc
  numbers lines at a newline alone, so clippy's set is empty. Each linter declares its own set. ruff, mypy, pymarkdown
  and actionlint number every later line of the file past git's, and shellcheck stops reading there. Either way the gate
  cannot judge their findings below it. The condition names the file, the first such line and the character. A file no
  linter reads, such as a text file with old Mac line ends, is not held to this;
- a lock file the change leaves out of step with what it locks, the condition naming the file: a `uv.lock` that `uv
  lock --check` says needs updating, where the change touches a `pyproject.toml` or `uv.lock` at or below it, the
  nearest `uv.lock` above each, unless that `uv.lock` is a test's support file (`test-files.support`), as a fixture
  project's under `tests/` is; or a Go module's `go.mod` or `go.sum` that `go mod tidy -diff` would change, where the
  change touches a `.go` file the go tool builds, the `go.mod` or the `go.sum` of the module, in a directory the go
  tool does not leave out of `./...`. A module that a `go.work` uses is not checked, whether the go.work is
  committed, ignored or named by `GOWORK`: `go mod tidy` ignores the workspace, so it cannot resolve a module the
  workspace alone provides. Both are checked before the `[[test]]`
  commands run, since one may lock again, as `uv run` does a stale `uv.lock`. They need uv, and go 1.23 or later for
  `-diff`, on `PATH`, and either may reach the network to resolve what it has not cached. A check that cannot run,
  its tool missing or failing otherwise, is a condition quoting it. A Python project with no `uv.lock`, as one on
  Poetry or pip-tools, is not checked; a Rust workspace's `Cargo.lock` is, by clippy's `--locked` (above);
- a failing test, in any JUnit report a `[[test]]` command writes, or that `--tests` names;
- a `[[test]]` command whose tests could not be judged, as [running the tests](#running-the-tests) says;
- with a coverage report, Cobertura, LCOV or a Go coverage profile, from a `[[test]]` command or `--coverage`,
  coverage of new code below 80%, once the change has 20 or more new lines to cover. Coverage
  of new code is (covered branch outcomes + covered lines) / (branch outcomes + coverable lines), over the added
  lines the report lists, but those of a Python, Rust or Go file a tool generated ([reading the
  source](#reading-the-source)), whose tests are the tool's; a smaller change is not judged on coverage, since a few
  lines swing it too far.
  With more than one, as a project with Python and Rust has, the reports are merged by path and line: a
  line is coverable when any report lists it and covered when any report covers it, and its branch outcomes are
  the most any report counts and covers. A Cobertura report's paths are taken relative to its `<source>`
  directories, an LCOV report's as its `SF:` lines give them, and a Go profile's, which name a file by its package's
  import path, through the `module` line of the go.mod nearest above each changed `.go` file.

Exit status 0 means `GATE: OK`, 1 `GATE: ERROR`, and 2 that the gate could not judge the change (`REV` names no commit,
not a git tree, settings it cannot read, an unreadable report, a source file of the change it cannot read), that an
argument was bad, or that it could not write the report. For a change it could not judge it still writes the report,
where a judged one would go: a quality file of `GATE: UNJUDGED`, a blank line and why, and a quality.json whose `gate`
is `"UNJUDGED"` and whose `reason` says why ([the report as a contract](#the-report-as-a-contract)); it also writes
`error:`, a space and the reason on standard error. For a bad argument or a report it could not write it writes nothing.
130 (`EXIT_INTERRUPTED`) means Ctrl-C, SIGTERM or SIGHUP stopped it, and it wrote nothing either. Stopped so, or by a
panic, it removes the directories it made in `TMPDIR` to run tools in, `gate-<pid>-<n>`, each holding a copy of the
tree; a gate killed by a signal it cannot catch, as SIGKILL, leaves them, and the next gate to make one removes those
whose gate no longer runs.

A change to a file whose contents are not UTF-8, such as a Latin-1 line or a binary file that git diffs as text,
is judged like any other. The gate reads the diff, git's file lists and the linters' output as they were printed,
keeping the bytes it cannot decode, and only a newline ends a line of them. So a carriage return or form feed
inside an added line cannot pass for a diff header that would move the lines after it to another file, and a file
name that holds one keeps its linter findings. In the contents of a file a linter reads, a character that linter
ends a line at is still the failed condition above. A test file that `test-integrity` cannot decode is an
`unreadable` finding of that check, since its tests cannot be compared.

A Python, Rust or Go file is judged by its lines even where git diffs it as binary, as one `.gitattributes` marks
`-diff` or `binary`: the gate has git diff it again as text. Any other file git diffs as binary, such as an image, has
no added lines for a check to read.

A file whose name is not UTF-8 is read the same way, and the quality file writes each byte it cannot decode as
`\xNN`. By the same convention it writes a character that ends a line in some reader, such as `\r`, `\x85` or
U+2028, as `\x0d`, `\x85` or `\u2028`, wherever it appears in a list item or a name, so that each item stays on
its line and reads the same in every round; `one_line` in `crates/gate/src/text.rs` is where that convention
lives. Not
every tool can read such a name:

- ruff prints it with U+FFFD for each such byte, which the gate matches to the tracked file, so ruff's findings
  on it are listed as usual.
- mypy stops with `INTERNAL ERROR` (exit status 2) whenever the file is among those it checks, and
  pymarkdown stops with `Configuration Error: 'utf-8' codec can't encode character` when it has a finding in such
  a `.md` file. Either is a failed condition quoting the tool's first line, which need not name the file; mypy's
  comes back on every change until the file has a UTF-8 name.
- coverage.py collects no data for such a file, so its added lines count as not coverable; the quality file names
  each such `.py` file the change adds lines to under the coverage sentence, as not measured.
- `flaky-tests` collects the tests of such a test file, but pytest-randomly stops with an internal error,
  `UnicodeEncodeError`, when it shuffles them, so a change to one of them is a `not-rerun` finding quoting it.

Any other git output the gate cannot decode, such as a work tree whose own path is not UTF-8, leaves the change
unjudged (exit 2).

The quality file starts with the `GATE:` line and a sentence that names what was judged, "`gate` judged the working tree
at `<commit>` against the base `<commit>`", with "by the rules from ..." and "with the settings from ..." where those
were not the tree's own `pyproject.toml` and `gate.toml`. A sentence after it names the checks a failed gate skipped.
Then it has the failed conditions, the issues (the linters' findings on added lines and those on older lines the base
did not have, then the failing checks' that they do not weigh), the findings to weigh, the failing tests, coverage of
new code, the suppressions the change adds, and the build configuration it edits. Issues and findings to weigh are
numbered as one list, issues first, at most 50 in all, then a count:

- **Suppressions added** (`# noqa`, `# type: ignore`, `# shellcheck disable`, `<!-- pyml disable`, `# pragma: no cover`,
  `# pragma: no branch`, `# pragma: no mutate`, ruff's formatter's `# fmt: off`, `# fmt: skip` and `# yapf: disable`,
  and Rust's `#[allow(`, `#[expect(`, `#[rustfmt::skip]` and its older `#[rustfmt_skip]`) are listed, not failed, so the
  reviewer weighs each one. A `# pragma: no cover` or `no branch` is listed because it takes lines or branches out of
  the coverage condition, a `# pragma: no mutate` because it takes them out of the surviving-mutants check, and a
  formatter's skip because it takes them out of the formatter's. Each counts only in the syntax of the files that what
  it silences reads: in a Python file (a `.py` file or a `#!` python script), only within a comment, so the same words
  in a string or a docstring are not one, and in each spelling the tool takes, as `# NOQA`, `# PRAGMA: NO COVER` and
  `# pragma no cover`, but in a file that does not parse, where the two cannot be told apart, on any
  line; `# shellcheck disable`, also after other directives, as `# shellcheck shell=sh disable=SC2086`, on one line of a
  `.sh` file, or of a `run:` script of a workflow under `.github/workflows/`, as YAML decodes the script, so also one
  that only its escapes or folded lines make, listed at the line of the `run:`, as `# shellcheck disable=` with its codes
  alone where YAML joins it from several lines, since the others may hold a secret; a workflow's scripts are those of its
  first YAML document, the one GitHub and actionlint read, and one that does not parse as YAML is read line by line; in
  Markdown, a `<!-- pyml disable` pragma that is a line of its own, from its first column, as pymarkdown reads one; the
  attributes in Rust; in Go, golangci-lint's `//nolint`, with or without a space after the `//`, staticcheck's
  `//lint:ignore` and `//lint:file-ignore`, and the generated-code header `// Code generated ... DO NOT EDIT.`, also as
  `// Code generated DO NOT EDIT.`, on a line of its own wherever it stands, below the `package` clause and in a raw
  string too, or older cgo releases' `// Created by cgo - DO NOT EDIT`, as staticcheck reports nothing on a file with
  such a line, though only the full header, before the clause, takes the file out of the gate's own checks ([reading the
  source](#reading-the-source)); in a Python or Rust file, also a line among its first 5 that holds the generated-file
  marker, a comment opening with `@generated` or `This file is @generated` (the full rule under [reading the
  source](#reading-the-source)), which takes the whole file out of the linters but gitleaks, the parser checks and
  coverage. A marker or full header the base already holds is listed as well when the change makes the gate take the
  file for generated by it, as by taking it out of a string, moving it up to where it counts or renaming the file; a
  line that only staticcheck reads is listed only where the change adds it. Any other file has none of these. In every
  file, a line that holds `gitleaks:allow`, anywhere on it, is listed too, since gitleaks leaves out what it finds on
  it; its text is shown as `gitleaks:allow` alone, since the rest of it may be the secret.
- **Build configuration**: an edit to `pyproject.toml` or `uv.lock` (`BUILD_CONFIG_FILES`), to the `gate.toml` at the
  top level, or to a file the settings add with a note of their own is noted, since each can change how the change was
  judged, as is one to a file anywhere in the tree that clippy takes its rules or its toolchain from
  (`Cargo.toml`, `clippy.toml`, `rust-toolchain.toml`, `.cargo/config.toml`; `CLIPPY_CONFIG_NAMES` in
  `crates/gate/src/config_edits.rs`),
  and cargo's `config.toml` in the `CARGO_HOME` clippy runs with when that lies inside the tree, as `scripts/gate`'s
  `.cargo-home` does in a Jenkins build; and, anywhere in the tree, a `go.mod` or a `go.work`, which the go tool builds
  a module by, its `replace` directives swapping a dependency for other code, a file under the `vendor` directory of a
  Go module (one beside a go.mod, or beside one that cannot be stat'ed), which the go tool builds in place of the
  dependency's download without checking it against go.sum, or golangci-lint's `.golangci.yml`, `.yaml`, `.toml` or
  `.json` (`GO_CONFIG_NAMES` and `tool_config`, beside clippy's); a `rustfmt.toml` or `.rustfmt.toml` anywhere in the
  tree (`RUSTFMT_CONFIG_NAMES`); and gitleaks' `.gitleaks.toml` and `.gitleaksignore` at the top level, the only place it
  reads them.
  For each `Cargo.lock`, `uv.lock` or `go.mod` the change edits, adds or deletes, anywhere in the tree, it lists the
  packages whose locked versions the change alters, each added, removed or moved from one version to another, the
  quality file naming the first ten and quality.json's `packages` all of them (`crates/gate/src/lock_edits.rs`). Only a
  package fetched from outside the tree counts: a crate with a `source`, a uv package from a registry, git or a URL, and
  every module a go.mod requires, which since Go 1.17 is every module of its build; the tree's own crates and projects,
  whose version a release raises, do not. A version fetched from git or a URL is followed by its source, so a swap of
  source at one version, as to a fork, shows as a move; a swap from one registry to another does not. So is a go.mod
  module's version followed by what a `replace` swaps it for, after `=>`, as `v1.0.0 (=> example.com/fork v1.2.0)` or
  `v1.0.0 (=> ../fork)`, so adding, retargeting or removing a `replace` moves the module it replaces; as for the go
  tool, a `replace` naming the required version wins over one naming none, and one naming another version, or a module
  the go.mod does not require, moves nothing. A lock file whose packages keep their versions is not listed, and one
  whose packages could not be listed, as one that does not parse or is a symlink on either side, is named with why. A
  rename from one of those names to another, as from `Cargo.lock` to `uv.lock`, is listed as the one deleted and the
  other added.
  For an edit to the top-level `gate.toml`, it lists what the edit loosens, comparing the settings at the base with
  those in the working tree key by key, a key left out standing for its default (`crates/gate/src/loosened/mod.rs`): a
  glob added to `test-files.python`, `.rust`, `.support` or `.golden`, to any `exempt`, or as a `generated` entry or
  a generator of one, which lets [generated edit](#generated-edit) take more edits for regenerations; a glob dropped
  from `test-files.golden`, so that test integrity no longer reads those files as expected values, which makes both
  directions of a golden glob a loosening; a glob dropped from a `linters.<name>`, the whole entry's removal included,
  or the list set to `[]`; `budgets.mutation`, `budgets.base-run`, `budgets.test-reach` or `budgets.test-list` lowered,
  or `budgets.changed-test`, `complexity.growth` or `duplicated-blocks.min-tokens` raised; `licenses.allow` grown or
  `[licenses]` removed; `[advisories]` removed; a `layers` rule removed, or a glob dropped from its list; a `[[test]]`
  removed, matched by `name`, a report path dropped from its `junit` or `coverage`, or its `pytest` changed, as from
  true to false its cases no longer judge Python tests and from false to true no longer Rust or Go tests, or its
  `platform` changed, as a test only the former one keeps on is then no longer `unreported`, or its `list` removed, or
  its `junit-prefix` changed, as cases that were no test's can then be taken for a changed test's; and a `build-config`
  entry removed.
  For an edit to the top-level `pyproject.toml`, the one whose rules judge the change, it lists likewise what the edit
  loosens in ruff's, mypy's, pytest's, coverage's and mutmut's settings (`crates/gate/src/loosened/pyproject.rs`). A
  list of codes, globs or paths left out reads as empty, pytest's `testpaths` included, not as the tool's default, while
  a mypy flag left out takes mypy's default, and coverage's `fail_under` 0. Ruff's: a code dropped from `select` or
  `extend-select`; a `select` set where the base set none at either placement, listed as replacing ruff's default rules
  even where it narrows nothing, since the gate does not work out which rules went; a code added to `ignore` or
  `extend-ignore`; a glob, or a code under one, added in `per-file-ignores` or `extend-per-file-ignores`; and a glob
  added to `exclude` or `extend-exclude`. Ruff takes each of the keys that pick rules, all but the two excludes, from
  `[tool.ruff.lint]`
  where that sets it and else from `[tool.ruff]`, and they are compared where ruff takes them from, so moving one
  unchanged from one placement to the other lists nothing, while a `[tool.ruff.lint]` `select` narrower than the
  `[tool.ruff]` one it replaces lists what it drops; the excludes of both placements apply, and each placement's are
  compared on their own. Mypy's are read at `[tool.mypy]`: `strict` from true to false or removed; a flag of
  `--strict` (as of mypy 2.4: `disallow_any_generics`, `disallow_subclassing_any`, `disallow_untyped_calls`,
  `disallow_untyped_defs`, `disallow_incomplete_defs`, `check_untyped_defs`, `disallow_untyped_decorators`,
  `warn_redundant_casts`, `warn_unused_ignores`, `warn_return_any`, `implicit_reexport`, `strict_equality`,
  `extra_checks`) moved away from the value `--strict` gives it, which is true for all but `implicit_reexport`, or
  removed where it had that value; `ignore_missing_imports` to true; `ignore_errors` to true, which silences mypy
  for every module; a pattern added to `exclude`; and a code added to `disable_error_code`. A flag is read as mypy reads it: under its own name, or under a spelling mypy takes as its
  inverse, `no_<flag>` or, for a `disallow_` flag, `allow_…`, as `allow_untyped_defs = true`, and set to a boolean or
  to a string or integer mypy reads as one, as `"yes"` or `0`; the sentence names the key as written. Each
  `[[tool.mypy.overrides]]` is read by module, each pattern its `module` names, by the value mypy takes for the
  module, its overrides' where they set one and else the global one, `strict` standing for its flags: a flag of
  `--strict` that an override can set (all but `warn_redundant_casts`, which mypy ignores there),
  `ignore_missing_imports` or `ignore_errors` moved as above, or a code added to `disable_error_code`, where an
  override for the module sets it on either side. So a new override that sets `disallow_untyped_defs = false` under
  a global `strict = true` is listed for each module it names, while turning `strict` off is listed once, at
  `tool.mypy`, not again for each module or flag. Pytest's are read where pytest 9 takes them from, its native
  `[tool.pytest]` table where that holds a key other than `ini_options`, else `[tool.pytest.ini_options]`: an option
  added to `addopts` that leaves tests out, `--deselect`, `-k`, `-m`, `--ignore` or `--ignore-glob`, with its value;
  an entry dropped from `testpaths`; and one added to `norecursedirs`. Their values are split as pytest splits them, a
  list item by item and, in `ini_options` only, a string by shell rules, as `"-k 'not slow'"`; an option and its value
  are compared as one, whichever way they are written (`-k EXPR`, `-k=EXPR`, `-kEXPR`, `--ignore PATH`,
  `--ignore=PATH`), so rewriting one form as another lists nothing, while short options run together in one argument, as
  `-vk EXPR`, and arguments after `--` are not read. Coverage's are read where coverage reads each: `fail_under` at
  `[tool.coverage.report]` lowered, its removal included; an entry added to `omit` at `[tool.coverage.run]`, which
  leaves files unmeasured, or at `[tool.coverage.report]`, which leaves them out of the report; and an entry added to
  `exclude_lines` or `exclude_also` at `[tool.coverage.report]`. Mutmut's are read at `[tool.mutmut]`, which the
  `surviving-mutants` check runs mutmut by: an entry added to `do_not_mutate` or `do_not_mutate_patterns`;
  `mutate_only_covered_lines` turned on, read by Python's truth as mutmut reads it; an entry dropped
  from the paths mutmut mutates, `source_paths` where it lists any and else `paths_to_mutate`, as mutmut 3.8 reads
  them, so renaming the one to the other lists nothing; and `only_mutate` narrowed, by being set where it was left
  out or empty, which restricts mutation to what it matches, or by dropping an entry while it stays set. An entry
  added to a set `only_mutate`, or emptying it, widens what is mutated and lists nothing. A value of a type the tool
  refuses or misreads, as a string where coverage or mutmut wants a list or pytest's native table does, reads as left
  out. Other keys, `follow_imports` among them, and other files, as `ruff.toml`, `mypy.ini`, `setup.cfg`,
  `pytest.ini` or a nested `pyproject.toml`, are not read.
  Each loosening is one sentence naming the key and what changed, as `` `complexity.exempt` adds `gen/**` `` or
  `` `tool.ruff.lint.ignore` adds `E501` ``; the quality file lists the first ten under the item and counts the rest,
  and quality.json's `loosened` holds all of them. Globs, names, module patterns and codes are compared as written: a
  glob replaced by a wider one reads as one dropped and one added, not as a widening, and ruff's `select` going from
  `E` to `E501` reads as `E` dropped, prefixes and ruff's own rule selection not resolved. A tightening, and an edit
  to any other key, lists nothing, and an edit that loosens nothing has no `loosened`. A `gate.toml` the change adds is
  compared against the gate's defaults, and a `pyproject.toml` against absent tables, so that its ruff `select` is
  listed as replacing the defaults; one it deletes is compared the other way, its base against those defaults, which the
  gate and the tools then judge by: deleting a `gate.toml` that holds `[licenses]` or a `[[test]]` lists their removal,
  and deleting a `pyproject.toml` lists each code its ruff `select` had as dropped. When either side does not parse or
  is no regular file, nothing is listed and the item's text says what the edit loosens could not be compared. A
  loosening is listed, never failed, as a suppression is: a CI that passes `main`'s settings with `--config` judges this
  change by them already, and what the edit loosens bites on the changes after it, so it is shown to whoever reviews
  this one.

### Generated edit

**Generated edit** is a finding to weigh, `generated-edit`, without a line, at each Python, Rust or Go file whose base
a tool generated, as [reading the source](#reading-the-source) tells one by its marker, and that the change edits: one
it leaves in the working tree, under its name or another, with a line added or removed. The next run of the tool
undoes such an edit, and an agent fixing a finding at the line it points to makes exactly that edit; the fix belongs in
what the tool generates the file from (`generated_edits` in `crates/gate/src/generated_edit.rs`). A file the change
adds, deletes or only renames is no edit, and neither is one whose marker the change adds. The gate cannot tell a
regeneration from a hand edit without running the tool, so the finding is only weighed, and it is left out in two
cases:

- the change removes every line the base held, as a whole regeneration would. A real regeneration seldom does, since
  it keeps the marker line, so the next case is the one that excuses it;
- an entry of the settings' `[generated]` table matches the file, by either of its paths, and the change also adds,
  deletes or edits another file one of the entry's globs matches. Each entry is a glob of generated files and the
  globs of the files a tool generates them from, the tool's own included:

```toml
[generated]
"api/*.pb.go" = ["proto/**/*.proto", "buf.gen.yaml"]
```

### Import layers

**Import layers** finds the import a change adds that a project's own rules forbid, as a domain package's import of
its web layer: a line no cycle shows, which an agent reaching for the nearest function crosses unseen. The rules are
the settings' `[layers]` table, each a glob of the files that may not import and the globs of the files they may not
import:

```toml
[layers]
"src/domain/**" = ["src/web/**", "src/cli/**"]
```

The check runs only where the settings hold a rule, on the import graphs dependency cycles reads (above), Python's
where the change holds Python and Rust's where it holds Rust, no file exempt (`import_layers` in
`crates/gate/src/parser_checks.rs`, `crates/checks/src/layers.rs`). An `import-layers` finding, which fails the gate,
lies on an import from a file the rule's key matches of a file one of its globs matches, where the base's file did not
import that file and the change added a line of the statement that writes it, at the line dependency cycles would give
it, and quotes the rule. A forbidden import the base held is not one: the check judges what a change adds, as the rest
of the gate does.

A rule judges the graph as the front ends read it: Python's imports of the tree's own files, from its top or from
`src/`, and Rust's within one crate, a path that starts at `crate`, `self` or `super`. Neither reads an import of
another crate, so layering between crates is their Cargo.toml dependencies' to say, and Go is golangci-lint's
`depguard`'s. So that a rule never sits there forbidding nothing, the gate fails, whatever the change, with a condition
naming the rule and the glob, for each glob of a rule, its key's or its list's, that matches no `.py` or `.rs` file it
judges in the working tree; and with one naming the rule and the pair, for each pair of its key's glob and a glob of its
list that no import it reads can join: the two do not each match a Python file, and no Rust file the key's glob matches
could import one the list's matches, as where they are in two crates, where one's module holds the other's, or where the
key's are test code whole.

### Advisories

When [the settings](#the-gates-settings) name an `advisories.database`, the `advisories` check matches the packages of
every `Cargo.lock`, `uv.lock` and `go.mod` the change edits, adds or deletes, on both sides, against
[OSV](https://osv.dev)'s database of known vulnerabilities, with [osv-scanner](https://google.github.io/osv-scanner/)
from `PATH` (`crates/gate/src/advisories.rs`). It is off by default, since a database that is up to date comes over the
network. An advisory the change brings in is a finding to weigh, on the lock file, with no line: one that affects a
version of a package the working tree's file locks and no version of that package the base's file locks. So a move into
a version that its old version's advisory still affects brings in nothing, and neither does a package the change leaves
alone, nor one of the tree's own crates and projects, which osv-scanner would match against the registry's package of
the same name. Advisories are compared by every id and alias osv-scanner groups them under, so a flaw known as a CVE at
the base and as a GHSA in the working tree is the same one. The finding's rule is `advisories` and the id osv-scanner
names the advisory by, and its message names the package, the version, the record's summary and the advisory's other
ids.

`database = "download"` has osv-scanner bring its copy of OSV's database for each ecosystem it meets up to date before
it matches (`--offline-vulnerabilities --download-offline-databases`): it downloads the database whole, so OSV learns
nothing of the project's packages. `database = "local"` matches against the copy osv-scanner already holds, without
the network (`--offline`), for a CI that keeps one: osv-scanner looks for it in `OSV_SCANNER_LOCAL_DB_CACHE_DIRECTORY`,
else in the user's cache directory, at `osv-scalibr/<ecosystem>/all.zip` below it, the ecosystems being `crates.io`,
`PyPI` and `Go`. osv-scanner missing, failing, as it does for an ecosystem it has no database of, or printing a report
the gate cannot read is a failed condition, as is a copy of the working tree or of a base's side that cannot be made,
and a base `osv-scanner.toml` (below) git cannot show or that cannot be written for osv-scanner to judge; files that
lock no package, which osv-scanner exits 128 for, hold no advisory.

osv-scanner reads the working tree's side of each lock file in a copy of the working tree, so that its call analysis
for Go (`--call-analysis=go`) can read the module's code there: an advisory brought in is left out when the module
never calls a function any of its records names. So a change that moves a require into a version with an advisory in
code the module never calls brings nothing in. The analysis runs `go`, which needs the module's dependencies in its
module cache or from its proxy; when it cannot run, osv-scanner says nothing of what the module calls, and the advisory
stays. The base's side is read from its bytes alone, without the analysis: an advisory the base had stays known, called
or not, so a change that starts calling its code, with no version moved, brings nothing in.

An advisory the project has weighed and ignored in an
[`osv-scanner.toml`](https://google.github.io/osv-scanner/configuration/) beside a lock file is not found, on either
side, but only as the base has the file: for both sides of each lock file osv-scanner reads the base's
`osv-scanner.toml` in the directory the lock file has at the base, never the working tree's. So only a change already
merged can silence an advisory. A change that adds an ignore together with the dependency it ignores, or edits the file
to ignore what it brings in, still gets the finding, for its reviewer to weigh; the ignore takes effect for the changes
after it. Reading the working tree's file would let any change hide what it brings in. A base file beside a lock file
the working tree still has that osv-scanner would not read, as TOML that does not parse or a key it does not know, is
not read at all, so nothing it ignores is ignored, and is a finding to weigh on that file, `advisories config-not-read`,
saying why; the change that repairs it still sees those findings. Where the working tree puts two lock files into one
directory whose base files differ, as a change that moves `a/Cargo.lock` and `b/uv.lock` into `c/`, neither is read
there, so the advisories either ignored come back as findings: osv-scanner reads one file beside a lock file.

### Licenses

When [the settings](#the-gates-settings) give a `licenses.allow` list, the `licenses` check weighs each package the
change adds to a `Cargo.lock`, `uv.lock` or `go.mod`, or moves to another version, whose license the list does not
take (`crates/gate/src/licenses.rs`): the packages the quality file lists as added or moved under build configuration,
at the versions they move into, so a package the change leaves at its version is not weighed, whatever its license.
[osv-scanner](https://google.github.io/osv-scanner/) from `PATH` looks each package of the working tree's side of
those files up at [deps.dev](https://deps.dev) (`--licenses`, with its matching of advisories turned off), so the check
needs the network on every run, and is off by default. The list holds SPDX license ids, such as `MIT` and
`Apache-2.0`; a package whose license is an SPDX expression is taken when the list satisfies it, so `Apache-2.0 OR MIT`
passes a list of `MIT`. A package whose license deps.dev does not know, or knows by no SPDX id (`non-standard`), is
weighed too. A module a go.mod replaces with another, by a `replace` directive, is judged by the license of the module
that replaces it, which is what the build fetches; since the quality file lists the module with what replaces it, a
`replace` the change adds, retargets or removes moves it, whether or not its required version moves, and what the build
then fetches is weighed.

Each is a finding to weigh, `licenses`, on the lock file, with no line, naming the package, its version as the quality
file lists it, which names the module that replaces it, if any, and each of its licenses the list does not take, or
that deps.dev does not know it. A lock file whose packages could not be listed, as one that does not parse, is a
finding to weigh too, `licenses not-run`, saying why, as its licenses were not weighed. osv-scanner missing, failing,
as it does without the network or for an id on the list that is not SPDX's, or printing a report the gate cannot
read is a failed condition; it is not run for a change that moves no package into a version.

### Declared dependencies

The `declared-dependencies` check weighs two things a change does to what a project depends on: a runtime dependency
it adds to a manifest that no code of the project imports, weight every build and every advisory scan then carries,
and an import it adds of a Python package the project does not declare, which breaks once whatever brought the
package in stops doing so (`crates/gate/src/declared_dependencies.rs`). [deptry](https://deptry.com/) judges a Python
project and [cargo-machete](https://github.com/bnjbvr/cargo-machete) a Rust crate, each over the whole project, and
the check keeps what they find of what the change added. A Go module has neither: `go mod tidy -diff` already fails a
change that leaves its `go.mod` declaring a module it does not import or lacking one it does ([the
gate](#the-gate)'s lock files), and a Rust crate that uses one it does not declare does not compile, which clippy's
failed condition reports.

A Python project is the directory of a `pyproject.toml` with a `[project]` table, and its code each Python file
outside the tests (`test-files.python` and `test-files.support`) of which it is the nearest such project above, so a
`pyproject.toml` that holds a tool's settings alone takes no file from the project around it, and one that does not
read as TOML, or cannot be stat'ed, keeps its files from it, though it judges none of them; deptry leaves a nested
project's files out of the project around it. A crate is the directory of a `Cargo.toml` with a `[package]`, and
cargo-machete judges it alone, not the crates below it. A manifest that `test-files.support` matches, as a test's
fixture project, is neither. Findings, each one to weigh:

- `unused`: a dependency the change adds that the project's code never imports, at the manifest's line naming it. Only
  runtime dependencies count: `[project] dependencies` of a `pyproject.toml` and `[dependencies]` of a `Cargo.toml`,
  not dev dependencies, optional ones (`[project.optional-dependencies]`), build dependencies, target-specific ones
  (`[target.'cfg(...)'.dependencies]`) or plugins loaded by entry point. A dependency is added when the working
  tree's manifest names it and the base's did not, names compared as [PEP 503](https://peps.python.org/pep-0503/)
  normalises them, so `PyYAML` and `pyyaml` are one; every one a manifest the change adds names is added. One already
  at the base, used or not, is not the change's.
- `undeclared`: on a line the change adds to a project's Python code, an import of a package its `pyproject.toml` does
  not declare among its dependencies, optional ones included: one not installed in the project's Python, or installed
  only as another package's dependency. An import of a dev dependency is none, nor is an import in the tests.
- `not-run`: deptry or cargo-machete missing, failing or printing no report the gate can read, or a manifest the change
  adds or edits that cannot be stat'ed or does not read as one, on that manifest; a `pyproject.toml` that cannot be
  stat'ed and that the change leaves alone, on it too, where the change adds lines to code whose nearest project it may
  be, which are then not judged, or a dependency to the project around it, which that code may be all to use; a copy of
  the working tree that cannot be made, on none.

deptry runs as `python -m deptry` in the project's Python (`--python`, [the settings](#the-gates-settings)' `python`),
which must have it installed, as it has pytest and mutmut: a distribution's import names, `yaml` for `PyYAML`, come
from the metadata of what is installed there, and so does whether a package is installed at all. A dependency that is
not installed is taken to be imported by its own name. cargo-machete comes from `PATH`. Both run, once a project or a
crate is judged, in a copy of the working tree, and read the project's own configuration of them, `[tool.deptry]` in
its `pyproject.toml` and `[package.metadata.cargo-machete]` in its `Cargo.toml`, as clippy reads the workspace's
lints: a reviewer sees an ignore the change adds there in its diff. Neither compiles anything: deptry reads the imports
and cargo-machete searches the crate's source for each dependency's name, so a name used only in a macro's
expansion can be found unused, which the project's configuration then ignores. In this repository deptry is in uv's
`dev` group, and cargo-machete comes from the machine where it is on `PATH`, else `ci/install-tools.sh` downloads it,
pinned.

### Rust tests and coverage

The Rust tests run with [cargo-nextest](https://nexte.st/), under
[cargo-llvm-cov](https://github.com/taiki-e/cargo-llvm-cov), which builds them with rustc's `-C instrument-coverage`
and turns what they ran into a Cobertura report with the toolchain's own `llvm-profdata` and `llvm-cov`, from rustup's
`llvm-tools-preview` component. This repository's `gate.toml` runs them in its one Cargo workspace, `xtask`'s
included, whose test holds each golden report under `tests/golden/` to `schema/quality-v2.json`, as a `[[test]]`
command:

```bash
cargo llvm-cov nextest --locked --workspace --ignore-run-fail --profile ci \
    --config-file ci/nextest.toml --cobertura --output-path coverage-gate.xml
```

- **What it measures** is lines, not branches: branch coverage of Rust needs a nightly compiler. Each line of the
  workspace's own crates that the compiler maps to code counts, the dependencies' do not. The report lists the lines
  of test code too, which run whenever its tests pass; the gate leaves out those of each `#[cfg(test)]` item, as a
  module, a fn or an impl, and of each file among the tests, so a change that adds a function and a test of it is
  judged on the function alone (#50).
- **Paths.** cargo-llvm-cov names each file relative to the workspace's directory, which it gives as the report's
  `<source>`, as an absolute path, so the gate reads `src/main.rs` of a workspace in `engine/` as
  `engine/src/main.rs`, as long as the report was written in the tree the gate judges; an absolute path stands as it
  is.
- **Failing tests** do not stop the build, as pytest's do not: `--ignore-run-fail` runs every test and writes the report
  whatever fails, and the `ci` profile of `ci/nextest.toml` writes their JUnit report to `target/nextest/ci/junit.xml`
  in the workspace, here at the top level, which `gate.toml` names as the command's JUnit report. A workspace that does
  not compile is a failed condition naming the command, and so is a run that leaves no JUnit report, since
  `--ignore-run-fail` also passes a nextest that ran no test ([running the tests](#running-the-tests)). A failing
  test's detail is the panic and what the test printed on standard error after it, since nextest's message is only the
  panic's first line, `thread '…' panicked at <file>:<line>:<col>`; the quality file's line for the test adds the
  panic's message, on the line after, and the first line naming `OCTOFLOW_TEST_SEED`, with which octoflow's
  generated-input tests generate a failing case again (`failure_summary` in `crates/gate/src/report.rs`).
  `--config-file` replaces the workspace's own `.config/nextest.toml`, so a change cannot configure how its tests run
  in the gate.
- **Doctests** do not run: cargo-nextest has none, and cargo-llvm-cov runs them only on a nightly toolchain.
- **Where the tools come from**: `ci/install-tools.sh` downloads cargo-llvm-cov and cargo-nextest, and cargo-mutants for
  the surviving-mutants check, each pinned by version and the sha256 of its release's archive; rustup's `llvm-tools`
  component comes with the agent image, as clippy does.

### Go tests and coverage

A Go project runs its tests as a `[[test]]` command with [gotestsum](https://github.com/gotestyourself/gotestsum),
which runs `go test` and writes its JUnit report, the go tool's own `-coverprofile` writing the coverage profile:

```toml
[[test]]
name = "go"
command = ["gotestsum", "--junitfile", "junit-go.xml", "--", "-coverprofile=coverage-go.out", "./..."]
junit = ["junit-go.xml"]
coverage = ["coverage-go.out"]
```

- **Tests.** gotestsum names a test case by its package's import path and the test, a subtest after a slash, so the
  failing tests list `example.com/calc.TestAdd/negative`. gotestsum's message for a failure is only `Failed`, so the
  detail is the test's output instead, without the `=== RUN` and `--- FAIL:` lines `go test -v` frames it with: it
  opens with the test's own first line, such as `calc_test.go:6: got 2, want 3`. A package that does not compile is
  one failing test case, `TestMain`, whose detail is `FAIL <package> [build failed]`; the compiler's words go to the
  command's output, not to the report. gotestsum exits non-zero when a test fails, as the gate expects; a run that
  leaves no report is a failed condition naming the command.
- **What it measures** is the statements of each package that its own tests run, unless `-coverpkg` widens it: a line
  is coverable when a block of statements holds some of it, and covered when such a block ran. Go counts no branches.
- **Paths.** The profile names a file by its package's import path, as `example.com/calc/sub/calc.go`, which the gate
  reads back to a path of the tree through the `module` line of the go.mod nearest above each changed `.go` file; a
  module at the top of the tree or below it is read the same way.
- **One module a command.** A command runs at the tree's top level; a module below it runs its tests from its own
  directory, as `["sh", "-c", "cd tools && gotestsum --junitfile ../junit-tools.xml -- ./..."]`.
- **Where the tools come from**: the machine, as cargo's do; in Jenkins the agent image provides go, gotestsum,
  golangci-lint and gremlins, which `ci/install-tools.sh` does not download. The gate's tests of them fail, rather
  than skip, without them, and this repository's `scripts/gate` refuses to run with any other version of them than
  `ci/image/Containerfile` pins, or without `go` to read their versions with (its header says why).

### Reading the source

The gate parses source itself, on [tree-sitter](https://tree-sitter.github.io/tree-sitter/): Rust with
`crates/lang-rust`, Go with `crates/lang-go` and Python with `crates/lang-python`, which is not Python's own `ast`, so
the checks that only read a change (test integrity, cognitive complexity, dependency cycles and vague names) start no
other program and need no Python. Each front end reads a file into the model of `crates/model`, which the checks of
`crates/checks` judge whatever the language; another language is another front end. What the front ends share in
reading a tree-sitter tree, such as the walk that gives the duplicated-blocks check its tokens, is in
`crates/parse-tree`.

**Which files.** The gate reads, once per run, each file of the change that holds Rust, by a `.rs` name, Python, by a
`.py` name or a first line that is a `#!` naming python, not followed by `[` (a Rust inner attribute), or Go, by a
`.go` name in a directory that holds a `go.mod`, or below one, a go.mod the change deletes included, outside what the
go tool leaves out of a package (a directory named
`testdata`, a name or directory that starts with `.` or `_`) and of `./...` (a directory named `vendor`, which holds the
module's dependencies), and not generated: a Go file with the header [Go's convention](https://go.dev/s/generatedcode)
fixes, a line `// Code generated ... DO NOT EDIT.` before its `package` clause, is the generator's output, not code
written to be judged; an added header is listed among the suppressions, so a hand-written file that gains one is seen.
A Python or Rust file is generated by the marker Meta's tools and prost-build write: on one of its first 5 lines, a line
comment of the file's language, opened by `#` in Python and by `//`, `//!` or `///` in Rust, opens with
`@generated` or `This file is @generated`, the word followed by no letter, digit or `_`, as `# @generated by x` or
`// This file is @generated by prost-build.`; prose that names the marker, as a docstring, a `//!` line saying which
files are tagged `@generated` or a heading `//! # @generated files`, is none, and so is the other language's comment
(`generated_markers` in `crates/parse-tree/src/lib.rs`). Both markers are read from the comments the language's parser
finds, in a file that does not parse from those it still places, so a string or a docstring that holds one marks no
file; a marker the change adds, or makes count, is listed among the suppressions too. A generated file is read by none
of the checks above but as the imports of dependency cycles' and import layers' graphs, whose lines it adds those checks
do not judge, and as the definitions doc names finds still in the tree, its own docs left out; nor by the linters but
gitleaks, nor counted in coverage of new code; it is [generated edit](#generated-edit)'s alone. A
file not read can still be the code a change edits (`GoChange::is_code`). Each is read on each side of the change where
it is a regular file: at the base as git stores it, and in the working tree. A side that is a symbolic link, a
submodule, a directory or a special file is not read: a link's change is the name it points to, a submodule's object is
a commit, and reading a FIFO or a device could block. A file of the working tree that cannot be read, and a base file
git cannot show, leave the change unjudged (exit 2). A `Cargo.toml` above changed Rust code under test, or a `go.mod`
above changed Go source, that cannot be stat'ed in the working tree, for a reason other than not being there (a loop of
links, an I/O error, a directory without search permission), is a failed condition naming it and the error
(`Sources::unstatable_manifests`): whose project the file is in cannot be told. The gate reads the file as in one, and
judges the rest. A check that needs such a manifest, or a tool's configuration, and cannot stat it never takes it for
one that is not there: it names the file, a failing check as an `error` and a reporting one as a finding to weigh. Lines
are numbered from 1, at `\n` alone, as git numbers them.

**What cannot be read as its language.** Rust and Go source is UTF-8. Python source is decoded as its byte order mark or
its coding cookie ([PEP 263](https://peps.python.org/pep-0263/)) says, else as UTF-8; the gate decodes UTF-8, ASCII
and Latin-1, and a cookie that names any other encoding makes the file one that could not be read. A file that does
not parse is named at the line of the first token the parser could not place. Either is a finding of each check that
needed the file, as the check's own text above says: `unreadable` or `unparsable`, `not-scored`, `not-read`.
tree-sitter's grammars are not the compilers': tree-sitter-python also reads Python 2, so `print x` parses, and does
not read a type parameter's default (PEP 696); [port-differences.md](port-differences.md) lists what else is known to
be misread.

**What is read of a Rust file:**

- every `fn` that has a body or could have one: free, in an `impl` or a `trait` (a trait's declaration without a body
  included), and nested in another `fn`, in the order they start. Not a `fn` in an `extern` block, nor one inside a
  `macro_rules!` definition. Each has its name, without `r#`; the line of its first token after its outer
  attributes, the line its first outer attribute starts on, doc comments included, and the line of its last token;
  the items it lies in, outermost first (an inline module, an `impl` with its type and its trait, a `trait`, a `fn`,
  a `const` or a `static`); and its outer attributes other than doc comments, each by its path, as `test`,
  `tokio::test`, `should_panic` or `cfg`, and as written. Which attributes make a test is the checks' to say;
- the assertion macros a `fn`'s body calls: `assert!`, `assert_eq!`, `assert_ne!`, `debug_assert!`,
  `debug_assert_eq!`, `debug_assert_ne!` and `panic!`, named by the last segment of the macro's path, so
  `pretty_assertions::assert_eq!` counts. Each has its text as written, its literals, every literal token in its
  arguments, and its shape, the arguments' tokens with each of those literals blanked, so that two calls that differ
  only in their literals have one shape. An assertion inside a closure the body holds counts, as does one in the
  arguments of another macro whose arguments read as expressions separated by commas, such as `vec![...]` or another
  assertion; one inside a nested `fn` is that `fn`'s, and one inside any other macro, such as `tokio::select!`, is
  not seen;
- each `?` in a `fn`'s body that returns from it, as written, in the same places as the assertion macros but those
  inside a closure, an async block or a `try` block, which return from that, its shape blanking its literals as an
  assertion's does; a `?` has no literals, checking no expected value;
- a `fn`'s `#[should_panic]`, outer or opening its body, naming a message the panic must hold, by `expected = "…"` in
  its parentheses or by `= "…"`, not empty, as written, with that message as its one literal and one shape for both
  spellings;
- the values a `fn`'s body throws away: `let _ = expr;`, `_ = expr;` and a statement `expr.ok();`, each with `expr`
  as written. As for the assertions, those of a nested `fn` are its own;
- a digest of a `fn`'s body, the same for two bodies of the same tokens, whatever their layout and comments;
- the flow of the body of each `fn` that no other `fn` holds, as cognitive complexity weighs it, and the
  path of each call in it. A macro's arguments are read as for the assertions, any other macro's tokens not;
- every inline module, `mod name { ... }`, nested ones included, with its lines;
- the lines of each item that is test code, nested ones included: an attribute of its own is `cfg(P)` with a `P` that
  holds only under `cfg(test)`, which is `test` itself or an `all(...)` with such a `P` among its arguments, or, for an
  inline module, an inner one is. A file that opens with such an inner attribute, and one only test code's
  `mod name;` takes in, read across the tree, is test code whole, as "Rust tests" under test integrity says;
- every name the file binds, with its line: the names of a `let`'s pattern, a `fn` and its parameters, a closure's
  parameters, the pattern of a `for`, of a `match` arm and of a `let` in an `if`'s or a `while`'s condition, a
  `struct`, `enum`, `union`, `trait`, type alias or associated type, a `const`, a `static`, and the new name of a
  `use ... as name`. A pattern binds each identifier in it that does not start with an uppercase letter: a parser
  cannot tell `None` or a `const` from a new name, and Rust names those in CamelCase or capitals, its bindings in
  snake case. `_` binds nothing. Bindings inside a macro's tokens are read only where the assertions are;
- the lines that hold code: each line a token spans, a multi-line string's every line, but for comments, doc comments
  included.

**What is read of a Go file** is what each check's text above names: its functions and methods with a body, with the
flow of each and the calls in it; in a `_test.go` file, its tests and subtests, their assertions, its skips, its
`//go:build` lines and the errors it throws away; every name it binds; and the lines that hold code, as Rust's are.

**What is read of a Python file** is what each check's text above names: its functions, each `def` that no other
`def` holds, named by its classes as `C.D.f`, with the flow of its body; in a test file, its tests, their assertions,
the names that skip a test, the `except`s that swallow an error and the module's constants; every name it binds; and
the lines that hold code, as Rust's are, a docstring's left out with the comments: a string alone, without an `f` or
`b` prefix, that opens a module's, a class's or a function's body.

**What doc-names reads of each file**, across the whole working tree as well as the change's files, in a pass of its
own: the functions, methods and types it defines, with a digest of each but its name, its comments and its docs, and its
doc comments or docstrings. In Rust a definition is a `fn`, with a body or not, that no other `fn` holds, and a
`struct`, `enum`, `union`, type alias or `trait`, inside inline modules, `impl`s (by the impl's type, `Foo` for `impl<T>
Display for Foo<T>`) and traits; in Python a `def` or `class` that no `def` holds; in Go a top-level function, method
(by its receiver's type) or type. A Rust or Go file that does not parse gives what tree-sitter placed in it; a Python
file that does not parse or cannot be decoded gives nothing, so a name only such a file still defines is weighed as
removed. A Python, Rust or Go file a tool generated, as [reading the source](#reading-the-source) tells one, gives the
definitions of the working tree all the same, as code still names them, but not its doc comments or docstrings, which
are its generator's to keep true.

### The gate's settings

Which files are tests and the like is the project's to say, in a `gate.toml` at its top level, or in the one file
`--config` names, a gate.toml under any name but `pyproject.toml`, which must be there (`Settings` and
`JudgedBy::for_tree` in `crates/gate/src/settings.rs`). Each key
has the gate's default, so a project without the file, or a key the file leaves out, is judged as by the defaults
below. A key the gate does not know, or a value of the wrong kind, stops it with exit status 2, naming the key: a
misspelt key never judges by the default. A glob reads as git's `:(glob)` pathspecs do, against the path from the top
level: `*`, `?` and a bracket expression stop at a slash, `**/` stands for any directories, none included, and a
trailing `/**` for all below.

| Key | Default | What it says |
|---|---|---|
| `python` | `python3` | the judged project's Python, which has its pytest, pytest-randomly and mutmut: a path, from the tree's top level unless absolute, or a name without a slash for `PATH` to find. `--python` replaces it |
| `test-files.python` | `**/tests/**/*.py`, `**/test_*.py`, `**/*_test.py` | Python's test files |
| `test-files.rust` | `**/tests/**/*.rs`, `**/tests.rs` | Rust's test files by where they are; a file only `#[cfg(test)] mod name;` takes in is one too, and a `#[cfg(test)]` item holds tests wherever it is |
| `test-files.support` | `**/conftest.py`, `**/tests/**` | files that go with the tests rather than the code, which the checks that run tests take from the working tree |
| `test-files.golden` | `**/tests/**/golden/**`, `**/testdata/**/*.golden` | golden files, which test integrity reads as expected values |
| `complexity.exempt` | `tests/**`, `**/tests/**/*.rs`, `**/tests.rs` | files whose functions cognitive complexity does not score |
| `complexity.growth` | 8 | the rise in a function's score, from its base, at which cognitive complexity weighs a function the change edits without taking it over the limit, a whole number, at least 1; one over 15 weighs none |
| `dependency-cycles.exempt` | `**/tests/**`, `**/tests.rs`, `**/test_*.py`, `**/*_test.py`, `**/conftest.py` | files that take part in no dependency cycle, their imports and the imports of them both left out |
| `layers` | none, the check off | the import-layers rules: a table of glob to a non-empty list of globs, each forbidding the files the glob matches to import those the list's match ([import layers](#import-layers)). A glob that matches no Python or Rust file, or a pair no import can join, fails the gate |
| `generated` | none | a table of glob to a non-empty list of globs: the files a tool generates and those it generates them from, by which [generated edit](#generated-edit) takes an edit of both for a regeneration |
| `duplicated-blocks.exempt` | `**/tests/**`, `**/tests.rs`, `**/test_*.py`, `**/*_test.py`, `**/conftest.py`, `**/*_test.go`, `**/testdata/**`, `**/fixtures/**` | files duplicated-blocks neither judges nor matches a block against |
| `duplicated-blocks.min-tokens` | 50 | the fewest tokens a block duplicated-blocks reports may hold, a whole number, at least 1 |
| `doc-references.exempt` | `**/CHANGELOG.md`, `**/CHANGES.md`, `**/HISTORY.md` | Markdown files doc-references does not read, and files whose docs doc-names does not read |
| `build-config` | none | a table of file to note, a sentence the quality file gives after "The change edits `file`." |
| `linters.<name>` | the table above | the globs of the files that linter reads, for `ruff`, `mypy`, `pymarkdown`, `shellcheck`, `actionlint`, `clippy`, `golangci-lint`, `gitleaks`, `rustfmt`, `ruff-format` or `gofmt`; `[]` runs it on none. gofmt still leaves out the files the go tool does (above), whatever its globs say. Clippy lints the workspaces of the `Cargo.toml` files among its files, and golangci-lint the modules of the `go.mod` files, so their globs must take those in |
| `budgets.mutation` | 600 | seconds, as `--mutation-budget`, which replaces it |
| `budgets.base-run` | 120 | seconds, as `--base-run-budget`, which replaces it |
| `budgets.test-reach` | 120 | seconds misses-change's runs may take, as `--test-reach-budget`, which replaces it |
| `budgets.changed-test` | 5 | seconds a test the change adds or edits may run before slow-tests weighs it, a whole number, at least 1 |
| `budgets.test-list` | 120 | seconds never-ran may take to build and list the Rust tests, where a [test and a module share a name](#never-ran), a whole number, at least 1 |
| `licenses.allow` | none, the check off | the SPDX ids of the licenses [the licenses check](#licenses) takes, at least one, as `["MIT", "Apache-2.0"]` |
| `advisories.database` | none, the check off | where [the advisories check](#advisories) takes OSV's database from: `"download"` over the network, or `"local"`, the copy osv-scanner holds |
| `[[test]]` | none | the commands that run the tests: `name`, `command` (an argv list), `junit` and `coverage` (the reports it writes, JUnit and Cobertura, LCOV or a Go coverage profile, paths inside the tree from its top level), `platform`, the `GOOS` and `GOARCH` its tests are built for, as `"linux/386"`, the gate's own by default, by which [never ran](#never-ran) judges a test left out on other platforms (one the gate does not know is refused), `list`, an argv list run as `command` is, that prints the JSON of `cargo nextest list --message-format json` for the build the command ran, by which [never ran](#never-ran) tells a Rust test's parameter sets from the tests of a module of its name, and `pytest`, `true` when its JUnit reports are all pytest's, `false` by default: of the commands' cases, only such a command's judge the Python tests never-ran and slow-tests weigh, and they judge no Rust or Go test, so a command that runs pytest, through a script or not, must say so, and one that runs another runner too is split in two; where none says so and names a `junit` report, a change to Python tests gets a `never-ran not-run` warning; `junit-prefix`, only beside `pytest = true`, what its cases' classnames open with before a test's path in the tree, as `"unit"` for `--junit-prefix=unit` ([never ran](#never-ran)). Whether a report `--tests` names is pytest's goes by its suites' names, as [never ran](#never-ran) describes. The gate runs them, as [running the tests](#running-the-tests) says |

The linters' rules stay in their own files, as below. A CI that passes `main`'s `gate.toml` with `--config`, with
`main`'s `pyproject.toml` beside it when `main` has one, judges a change by the settings and the rules of `main`, so a
change cannot loosen how it is judged through its own `gate.toml` either. An edit to the tree's own `gate.toml` is noted
under build configuration as one that did not change how the change was judged when the settings came from another file
or from the defaults, and as one that did when they came from the tree's own; either way with what the edit loosens
([Build configuration](#the-verdict-and-the-quality-file)).

`gate init`, run anywhere in a git checkout, writes a starter `gate.toml` at its top level (`init` in
`crates/gate/src/init.rs`), guessed from the files there alone, not from what is on `PATH`, with only keys the same
release reads:

| Found at the top level | `[[test]]` it writes |
|---|---|
| `Cargo.toml` | `cargo-nextest`: `cargo llvm-cov nextest --workspace --ignore-run-fail --profile gate --cobertura --output-path coverage-rust.xml`, with `--locked` when `Cargo.lock` is there and git does not ignore it; JUnit `target/nextest/gate/junit.xml` from the `gate` profile, which it writes in `.config/nextest.toml` |
| `pytest.ini`, `conftest.py` or a `[tool.pytest…]` table in `pyproject.toml` | `pytest`: `uv run pytest` with `uv.lock`, else `python3 -m pytest`, with `--junitxml=junit-python.xml --cov --cov-report=xml:coverage-python.xml`, and `pytest = true`; with `uv.lock` also `python = ".venv/bin/python"` |
| `go.mod` | `go`: gotestsum, as [Go tests and coverage](#go-tests-and-coverage) shows |
| `package.json` | `npm-test`: `npm test`, judged by its exit status alone |

With none of them it writes a commented example. Comments name the release that wrote the file, the tools each command
needs, and that its guesses need checking. Each file is created only where nothing is at its path, and never replaces
one, also one another process makes meanwhile. An existing `.config/nextest.toml` is kept, and standard error and the
comment over the Rust command name the profile it must hold. Unlike this repository's own Rust command, the starter's
reads the workspace's own nextest configuration, so a change can alter how its tests run; the comment says how to give
it a file of its own with `--config-file`. It prints `written <path>` or `kept <path>` per file, the path from the top
level, and exits 0 when it wrote `gate.toml`, 1 when a `gate.toml` was there, having written nothing at all, and 2,
with `gate: error: …`, outside a git checkout, when a file cannot be written, or with any argument after `init`.

### Running the tests

The gate runs each `[[test]]` command of the settings that judge the change, in the order listed, before any linter
or check: the surviving-mutants check reads the test contexts that a pytest run with `--cov-context=test` writes. Each
runs at the tree's top level, as an argv and never through a shell, with no input; its output goes to the gate's
standard error, never into the quality file. No time limit applies to it, and it does not count against a check's
budget. Before a command runs, the reports it names are deleted, so a report an earlier run left is never read.

A failing test fails the gate as one of the failing tests the quality file lists. A command whose tests could not be
judged is a failed condition of its own, naming the command, and none of its reports is read, when it

- could not start, such as a program not on `PATH`;
- left a report it names missing, whatever its exit status: a run that exits 0 and writes no JUnit report would
  otherwise pass tests nobody judged;
- left a JUnit report the gate cannot read;
- exited non-zero while its JUnit reports list no failing test, so that what failed was not a test, such as a build
  that did not compile.

A coverage report a command wrote that cannot be read stops the gate, which exits 2, as one `--coverage` names does.
`--tests`, `--prefixed-tests` or `--coverage`, given at all, replace every command: a CI that has already run the tests
passes their reports, and no command runs. Ctrl-C, SIGTERM or SIGHUP during a command kills its process group, and the
gate exits 130.

A CI that judges a change by `main`'s settings, as below, runs `main`'s commands, so a change cannot alter which
commands judge it.

### Whose rules judge a change

ruff, mypy and pymarkdown get their rules from one `pyproject.toml`: the one beside the `gate.toml` that judges,
which is the tree's own unless `--config` names a gate.toml elsewhere (`JudgedBy::for_tree` in
`crates/gate/src/settings.rs`). Where no `pyproject.toml` is there, the three run on their defaults, reading no
configuration the tree holds (ruff with `--isolated`, mypy with an empty `--config-file`, over the files it reads),
and the surviving-mutants check does not run mutmut (below): no project needs a `pyproject.toml`. One that is there
but is no file leaves the change unjudged (exit 2). Given one, mypy checks what its `[tool.mypy]` names in `files`,
`packages` or `modules`, and where it names none, as in one with only a `[project]` table, the files it reads, as
without one: on its own, mypy would print its usage and fail. Its `exclude` then leaves none of those files out,
since mypy applies it only to files it finds itself; `[linters] mypy` narrows them. mypy stops on two files of one
module name, such as `a/conftest.py` and `b/conftest.py` with no `__init__.py`, with `Duplicate module named`, a
failed condition that names both and what can cure it. `explicit_package_bases = true` in `[tool.mypy]` names a module
outside a package by its path instead, from the top level or from a directory in `mypy_path`. A project whose imports
start below the top level needs both, as `mypy_path = "src"` in a src layout, or mypy no longer finds what they
import; the gate cannot tell where they start, so it does not pass mypy the option itself. Some still clash: two in
directories whose names are no Python identifiers, as `a-b/conftest.py` and `c-d/conftest.py`, two whose directories
are both in `mypy_path`, and a module beside a package of its name, as `pkg.py` and `pkg/__init__.py`. A rename, an
`__init__.py` or another `mypy_path` can keep both checked, depending on the directories' names and on where imports
start. An `__init__.py` can itself move where they start, so that mypy no longer finds what a neighbouring file
imports and type errors go unseen. Otherwise only one of the two is checked, and type errors in the one left out can
go unseen: where `[tool.mypy]` names what mypy checks, its `files`, `packages` or `modules` name fewer, or its
`exclude` leaves one out of a directory they name; where it names nothing, `[linters] mypy` in `gate.toml` leaves one
out. A module that `packages` and `modules` name twice, as `packages = ["p", "p.m"]` does `p.m`, clashes with itself
until they name it once. A quality build passes `main`'s `gate.toml`, with `main`'s `pyproject.toml` beside it, and
runs the release of the gate that `main` pins, so a change cannot loosen the rules it is judged by.
pymarkdown runs in an empty directory of the gate's own, on absolute paths: given a configuration with `--config`,
it still adds what a `pyproject.toml` or `.pymarkdown` in its current directory says, so at the tree's top level the
tree's own `[tool.pymarkdown]` could turn a rule off.
golangci-lint and gitleaks have none there either: like clippy's, their rules are the module's or the tree's own
configuration whatever `--config` names, and an edit to one is noted under build configuration.
shellcheck and actionlint have no table there; they run on their defaults, with `--norc` and an empty config file
so that a `.shellcheckrc` or `.github/actionlint.yaml` added to the tree cannot loosen them either. What a
snapshot still controls is visible in its quality file: tool versions through `uv.lock` (noted under build
configuration), clippy's rules, which are the tree's own `Cargo.toml` and `clippy.toml` whatever `--config` names
(noted there too), and inline suppressions (listed). shellcheck and actionlint versions live in the agent image,
outside this repository, as does clippy's, unless a `rust-toolchain.toml` (noted) names one.

Up to 0.6.0, `--config` could name a `pyproject.toml`, for the rules, and be given twice, once for the rules and once
for the settings. It names one gate.toml, the last when given twice, and a `--config` whose file name is
`pyproject.toml` is refused as a bad argument (exit 2), saying that the rules are those of the `pyproject.toml`
beside the gate.toml.

The surviving-mutants check takes `[tool.mutmut]` from the same file, so a change cannot tell mutmut to leave its code
alone. In the copy mutmut runs on, that table replaces the tree's own, and only that table: the rest of the tree's
`pyproject.toml`, such as `[tool.pytest.ini_options]`, is how its tests run, which a change may need to alter. Without
`--config`, the tree's table judges it, as the linters' do; without a `pyproject.toml` beside the settings, no table
says what mutmut may mutate, and a change to a Python function gets a `not-run` finding in place of mutmut's. What the
tree holds under `mutants/`, mutmut's own state and cache of results, is left out of that copy, so mutmut starts afresh
and a change cannot mark its mutants killed; a change that adds or edits files there fails the gate, as [the
gate](#the-gate) says.

This repository's rule sets are ruff's defaults plus bugbear, simplifications, pyupgrade, bandit, cyclomatic complexity
(`C90`, `max-complexity = 15`; nesting is the `cognitive-complexity` check's) and pylint's errors and warnings, with the
docstring rules [the gate](#the-gate) names and `T10`, `T20` and `FIX`, which catch what a change leaves unfinished, as
its leftovers table says, and `PLR0915` and `PLR0913`, a function's size, as the table beside it says; mypy at its
default strictness on the Python the gate embeds, in `crates/gate/src`, with the bodies of unannotated functions
checked too (`check_untyped_defs`); pymarkdown
without the line-length and inline-HTML rules. Only lines a change adds count, so what `main` already has does not
block.

## The report as a contract

The gate writes one report two ways, and with `--sarif` its findings a third, [as SARIF](#the-report-as-sarif).
`quality.json` is the contract with a program that reads it back: the JSON Schema
[schema/quality-v2.json](../schema/quality-v2.json) says what each field holds, and its `schema_version` is raised on
any change a reader could notice; adding an optional field does not raise it, so a reader ignores fields it does not
know, and neither does a change to the words of a text field, as a finding's message or a failing test's detail, which
may change in any release. It holds everything the quality file shows, as data and without the file's limits: every
finding, with `fails` saying whether it fails the gate and a `fingerprint` that stays the same when the finding moves to
another line or its message counts something else; every failing test, with its whole detail; and the strings as the
gate read them, line breaks included. The failed conditions, and the text each fingerprint is taken over, are instead as
the quality file writes them, a line break escaped, so that a reader gets the same condition and fingerprint from either
file; that text leaves out the "(the base had k findings like this one)" a linter finding's message ends with when it
fails for the base having fewer of it ([the linters](#the-linters)), so the finding keeps the fingerprint it has
without. Beyond the quality file, `timings` gives how long the judgement and each step of it took, each test command,
linter and check that ran (the lock files' check, whose findings are failed conditions, counts in the whole alone), with
how many findings each linter and check raised and how surviving-mutants and passes-at-base spent their budgets, per
language: the run metrics a budget or a rule is chosen by. Its numbers differ on every run; the golden files hold them
as a report that was not timed writes them. Its `skipped`, there when the gate had failed before flaky-tests,
surviving-mutants, passes-at-base and misses-change, names them and says why they did not run, as the quality file does.
`metrics` gives numbers that say how much better or worse the change left the code ([below](#the-changes-metrics)). A
reader checks itself against the `tests/golden/*.json` files, which the gate's tests hold its report to
(`crates/gate/tests/golden_reports.rs`) and a release ships as `golden/`, each beside the quality file of the same
report.

A change the gate could not judge (exit status 2, [above](#the-verdict-and-the-quality-file)) gets an unjudged report:
`gate` is `"UNJUDGED"`, and besides `schema_version` and `gate_version` it holds only `reason`, why, as the gate also
writes it on standard error after `error:` and a space; a reader takes nothing else from it.
`tests/golden/quality_report_unjudged.json` is one. `schema_version` 2 brought it in, and a judged report of version 2
is as one of version 1, which [schema/quality-v1.json](../schema/quality-v1.json) describes and releases before 0.29.0
write; they write no report on exit status 2, so a reader of both takes an exit status 2 without a report as an unjudged
change, or an argument error, and finds why on standard error.

### The report as SARIF

`--sarif FILE` also writes the findings as [SARIF
2.1.0](https://docs.oasis-open.org/sarif/sarif/v2.1.0/errata01/os/sarif-v2.1.0-errata01-os-complete.html), the format
GitHub code scanning, other CIs and editors read findings from. The file is for showing the findings where the code is:
it holds neither the verdict nor the failed conditions, failing tests or coverage, and `quality.json` stays the
contract. It is one run of the tool `octoflow-gate`:

- **Results.** One for each finding quality.json lists, issues first, `level` `error` for one that fails the gate and
  `warning` for one to weigh, with its message as quality.json has it, but for each brace doubled, as SARIF writes a
  literal one. A finding has no column, so its region is its whole line. A finding on no line has the file without a
  region, and one about the whole change no location. A removed test's result (`test-integrity removed-test`) names the
  path and the line the test had at the base, which the judged tree may no longer have.
- **Paths** are relative to the top of the judged tree, `%SRCROOT%`, and percent-encoded, a byte that is not UTF-8 too.
- **Fingerprints.** `partialFingerprints` holds quality.json's `fingerprint` as `octoflowGateFingerprint/v1`, and as
  `primaryLocationLineHash`, the key GitHub follows an alert by, with `:<n>` after it for the n-th finding of that
  fingerprint in the file, since GitHub takes results with the same value as identical.
- **Rules.** One for each `rule` among the findings, such as `ruff F401` or `test-integrity skip`, whose `helpUri` is
  the section of this document, at the gate's own release, on the check, or on [the linters](#the-linters).

A change the gate could not judge gets a run whose `executionSuccessful` is `false`, with the reason as its
notification and without `results`: such a file says nothing of the findings, so a CI uploads the file on exit status
0 or 1 alone. GitHub wants a location of every result it is given, so a CI that uploads the file there first drops the
findings about the whole change, such as a check that could not run, which the quality file and quality.json keep:

```bash
jq '.runs[].results |= map(select(.locations))' quality.sarif > upload.sarif
```

The gate's tests hold the file to `tests/golden/*.sarif`, and those to the schema OASIS publishes
(`crates/gate/tests/golden_reports.rs`).

### The change's metrics

quality.json's `metrics` hold numbers about the change that judge nothing: the verdict is the same without them. An
agent that answers the quality file round after round can see whether a rewrite helped before it crosses a limit, and a
series of reports shows how changes trend. The quality file leaves them out, so that numbers which fail nothing do not
draw the attention of whoever answers it from what does. `complexity`, `mutation` and `duplication` read what the
checks they come from read, so a file a tool generated ([generated edit](#generated-edit)) is in none of them, as it
draws none of those checks' findings. `size`'s lines and files describe the diff, and count every file the change
touches, generated or not; its test counts come from the files the tests' front ends read, so `tests_added` and
`tests_edited` leave a generated test file out, and `test_files` does too unless `test-files.support` names it. Each
group, as [schema/quality-v2.json](../schema/quality-v2.json) words it:

- `complexity`: the cognitive complexity, as the cognitive-complexity check scores it, of the Python, Rust and Go
  functions the change adds, edits or deletes, summed at the base (`base`) and in the working tree (`working_tree`),
  with how many functions the sums cover. A function whose body is still in the working tree, its comments and layout
  aside, is unchanged, moved or renamed and counts on neither side; of the rest, a function and the base function of
  its name in its file's base are one function edited. A deleted function counts in `base`, so deleting code lowers
  it. Test code and the files `complexity.exempt` names are left out, as the check leaves them out.
- `mutation`: for each language whose mutation tool surviving-mutants ran, the mutants of the changed functions its
  tests `killed`, a timed-out one's included, and those that `survived`, with `score`, killed / (killed + survived),
  null rather than 0 when none was tried; the mutants on code no test runs, `untested`, out of the score;
  `budget_reached` when the budget stopped a run, so that the counts are of the mutants it got to; and `untried`, the
  mutants it made that the budget kept it from trying, and for Python those mutmut skipped or its type check refused
  too, where the tool says: mutmut and cargo-mutants do, gremlins does not, so Go's is null. A run the budget kept from
  starting, or whose results its stop lost, still gives its language an entry, with `budget_reached` and nothing
  counted; a language with nothing to mutate, whose tool made no mutant, or whose run failed has none, and no language
  has one when the gate skipped the check.
- `size`: the lines added and removed, as `git diff --numstat` counts them from the base over the files the gate sees,
  an untracked file's lines as added, and those of a Python, Rust or Go file that git diffs as binary counted too; the
  files touched, and of them the test files; and the tests added and edited, as the checks that run changed tests pick
  them, a test being added when its file's base has none of its name.
- `duplication`: the lines the change adds that hold a block the duplicated-blocks check reports, a block
  the change adds twice counted at its later copy.

The quality file is prose for the people and agents who answer it and review the answer, and its wording and layout may
change in any release; a program reads `quality.json`. The parts below are the exception: a reader that has no
`quality.json`, as [octoflow](https://github.com/DavidSiegl/octoflow-ai)'s orchestrator for a build whose quality job
archived none, reads them from the quality file, keeping its own copy of them and checking that copy against
`tests/golden/*.txt`, so a change to one of them is a change to such a reader. The names in parentheses are the gate's
for each part that has one (`crates/gate/src/report.rs` and `text.rs`), and octoflow's copy (`engine/src/quality.rs` and
`checks.rs`) uses the same ones, so a search for one finds both.

- **The gate line.** The first non-blank line is `GATE: OK`, `GATE: ERROR` or `GATE: UNJUDGED` (`QUALITY_OK`,
  `QUALITY_ERROR`, `QUALITY_UNJUDGED`); a reader should tolerate Markdown emphasis around it. The gate writes no other;
  a reader may add its own, as octoflow's `GATE: BUILD_FAILED` for a build that ended before the gate ran.
- **An unjudged report.** After `GATE: UNJUDGED` and a blank line, one line says why the gate could not judge the
  change, written as one line as below; nothing follows it (`UnjudgedReport::markdown`).
- **Sections.** Each starts with a level-2 heading, a line that starts with `##` and a space, and runs to the next.
- **Failed conditions.** Under `## Failed conditions` (`QUALITY_FAILED_CONDITIONS`), one bullet per condition, as
  the file words it.
- **Numbered findings.** Issues and findings to weigh, numbered as one list over the whole file, at most
  `QUALITY_FINDINGS_LIMIT` (50), the rest counted. Each is a line `N.`, then where, then its severity, its rule, a
  colon and its message; where is the path and line in backticks, as `` `a.py:3` ``, the path and
  `(the whole file)` in backticks for a finding on no line, or `The change as a whole:` for one on no file
  (`numbered`). The rule's first word names the check, or the linter, that raised it.
- **Findings to weigh.** In a section, the line `These do not fail the gate. Fix each, or say in your report why
  it should stand.` (`QUALITY_TO_WEIGH_NOTE`) comes before its findings to weigh; the numbered findings above it
  fail the gate.
- **Failing tests.** Under `## Failing tests` (`QUALITY_FAILING_TESTS`), one bullet per test, `` - `name`: detail ``,
  the detail cut to its first line, a Rust panic's message and the first line naming `OCTOFLOW_TEST_SEED`, joined by
  spaces (`failure_summary`).
- **One line per item.** A character that ends a line in some reader, such as `\r` or U+2028, is written as an escape,
  `\x0d` or `\u2028`, in every list item and name (`one_line` in `crates/gate/src/text.rs`), so each item is read back
  as the one line it was written as.

In both files, a byte of a path or a message that is not UTF-8 is written as the four characters `\xNN`.
