# TODO

What is known to be open in the gate (`crates/`), its scripts and its CI, and why. A fixed entry is deleted; git history
keeps what was done. An entry that a fix only narrows is rewritten to say what is left.

## Planned features

Chosen by the user from the project review of 2026-12-18 (`.scratch/project-reviews/2026-12-18.md`, P1, P3, P5, P8).

- **The weigh-only budgeted checks wait while the gate already fails.** surviving-mutants, flaky-tests, passes-at-base
  and misses-change fail nothing (docs/usage.md, "Checks of what the change did"), yet run after `judge_checks` already
  knows the linters' and tests' conditions (`crates/gate/src/judge.rs`), and their budgets fill most of octoflow's
  1200-second quality round (docs/quality-gate.md, the mutation budget's paragraph; octoflow-ai's `QUALITY_TIMEOUT`).
  A round that is `GATE: ERROR` either way spends them on findings nobody must answer to pass. Done when such a run
  skips the four, says so in the quality file and in `timings`, and a run heading for `GATE: OK` runs them as now.
  Open: whether a failing test, which passes-at-base's or flaky-tests' findings may help explain, still runs them.
- **SARIF output.** The gate writes only the quality file and quality.json (`--out`, `--json` in
  `crates/gate/src/main.rs`), so a CI that wants GitHub code scanning alerts, GitLab or an IDE translates quality.json
  itself. Done with `--sarif FILE` writing SARIF 2.1.0 beside the others: the fingerprint as `partialFingerprints`
  ([GitHub's upload docs](https://docs.github.com/en/code-security/how-tos/find-and-fix-code-vulnerabilities/integrate-with-existing-tools/upload-sarif-file)),
  a rule per check and rule with a help link into docs/quality-gate.md, whole-line regions (findings carry no
  column), and a golden checked against the SARIF schema.
- **A shipped recipe for running the gate in a coding agent's loop.** The gate was written for agents that answer the
  quality file in a loop (README.md's opening), but only octoflow wires that loop. Done with a doc and a script in the
  release tarball that run `gate` as a [Claude Code Stop hook](https://code.claude.com/docs/en/hooks), blocking with
  the quality file as the reason on `GATE: ERROR`, written so another agent's hook can reuse it; it says how long a
  run takes and how to bound it with the budgets.
- **surviving-mutants has mutmut drop the mutants the type checker rejects.** mutmut's `type_check_command`
  ([mutmut's docs](https://mutmut.readthedocs.io)) skips mutants that fail mypy, which no test needs to kill. mutmut
  runs by the rules' `[tool.mutmut]` (`crates/gate/src/surviving_mutants/python.rs`), so a project can set it, but
  where it does not, the budget is spent on such mutants and their survivors are weighed. Done with the gate running
  mypy as the type check when the rules set none and mypy judges the change, once checked that mutmut 3.8.0 (uv.lock)
  reads the option, and a test of a mutant mypy refuses.

## Open issues

- **A ruff `select` added where pyproject.toml had none lists nothing, though it can narrow ruff's rules.** As
  cross-review 119 put it (R1-4, 2026-12-18): "base `[tool.ruff.lint]` with no `select`, head adds `select = ["I"]`.
  Ruff now checks only import order, and nothing is listed." `loosened/pyproject.rs` reads a `select` left out as
  empty, not as ruff's default (`E4`, `E7`, `E9`, `F`), since codes are compared as written and reading the default in
  would list `E4`, `E7` and `E9` as dropped for every `select = ["E", "F"]` (loosened-rules/02, Ruling (L): deferred).
  Closes with ruff's rule selection resolved, prefixes included, so that a `select` is compared by the rules it
  enables, or with a decision that only codes as written are compared.
- **A Go module whose mutants all timed out, errored or did not build reads as "gremlins failed".** gremlins 0.8 and
  0.9 exit 19 when it tried mutants but none was KILLED or LIVED: every one TIMED OUT, ERRORED or was NOT VIABLE, and
  from 0.9 RUN TIMED OUT or FLAKY too (`internal/report/report.go` `assess`). `run_findings`
  (`crates/gate/src/surviving_mutants/go.rs`) takes any status but 0 from a run it did not stop for a failure, so such
  a module is a lone `not-run` "gremlins failed … exiting with status 19", though the lines it printed count timed-out
  mutants as caught and errored ones as their own `not-run` (todo/79, found while reading 0.9.2). Closes with exit 19
  read as a finished run, its printed mutants judged as for exit 0.
- **A module's `.gremlins.yaml` can still set what the gate's command line does not pin.** `dry-run` leaves every mutant
  untried, `fail-on` exits 12 (read as "gremlins failed"), `timeout-min` and `timeout-max` (from 0.8) and
  `compile-allowance` (0.9) can time every mutant out, which counts it caught, and `mutant` (0.8) tests one alone.
  `run_module` (`crates/gate/src/surviving_mutants/go.rs`) pins only the flags gremlins 0.6 knows, since an older
  gremlins refuses a flag it does not know, and the gate supports whatever gremlins a host has (docs/usage.md, "What it
  needs on the machine"). Two keys of 0.9 have no flag at all, as cross-review 117 put it (R1-2, 2026-12-18): "gremlins
  0.9.2 adds `unleash.threshold.packages` and `unleash.threshold.min-mutants`. `--threshold-efficacy 0` and
  `--threshold-mcover 0` do not reach them: `assess` exits `EfficacyThreshold` (10) or `MutantCoverageThreshold` (11) on
  a per-package miss, and `CheckPackageThresholds` refuses the run before any mutant is tried when a package key matches
  nothing"; then a function's `survived` finding is lost behind "gremlins failed … exiting with status 10". Closes with
  the gate reading gremlins' version and pinning each key it has a flag for, and reading exits 10, 11 and 12 as a
  finished run whose printed mutants it judges, or with the gate requiring a gremlins that knows every flag and a
  decision on the keys without one (todo/79).
- **Under `cargo llvm-cov --no-rustc-wrapper`, binaries a gate tool builds write `default_*.profraw` into their cwd.**
  In that mode cargo-llvm-cov 0.9.1 instruments through `RUSTFLAGS`, and under `--doctests` through `RUSTDOCFLAGS`
  too, which `process::tool_env` keeps, while it leaves out `LLVM_PROFILE_FILE` (todo/78, case 2; the user chose on
  2026-12-13 to fix only the wrapper). The outer nextest's `NEXTEST_*` variables also reach every tool;
  `crates/gate/tests/python_files.rs` removes only `NEXTEST_PROFILE` by hand. Closes with tool_env taking back what an
  outer coverage or test runner adds to the rustc flags and `NEXTEST_*`, or with a decision that only CI's mode is
  supported.
- **A test file git diffs as binary is judged as if the change added and removed none of its lines.** As
  cross-review 107 put it (R1-1, 2026-12-12): `change_diff` (`crates/gate/src/diff.rs`) runs `git diff -U0` without
  `--text`, so a file marked `-diff` or `binary` in `.gitattributes` comes out as "Binary files … differ", with no
  `@@` hunk, and its `ChangedFile` has empty `added` and `removed`. test-integrity's weakenings, test-sleeps and every
  other check that reads added lines then see nothing added in it, so a `t.Skip()` added to such a test file is no
  finding; todo/76's weakenings made of kept lines skip such a file rather than guess its kept lines. Closes with the
  diff read with `--text` for the files the gate parses, or such a file reported as unjudged.
- **The release image's smoke check never runs deptry.** `ci/image/smoke.sh`'s fixture Python has no deptry, so the
  declared-dependencies check's Python side is a `not-run` warning on its `pyproject.toml`, which smoke lets pass; only
  the Rust side, cargo-machete, must come out with no finding (todo/46, Ruling (L) on C1). A deptry the image's projects
  install but whose report the gate cannot read reaches a release. Closes with the fixture adding deptry to its `dev`
  group, pinned as mypy is, and smoke failing on any `declared-dependencies` finding.
- **A string or docstring line that reads like the `@generated` marker marks a hand-written file.**
  `marks_generated` (`crates/gate/src/sources.rs`) reads a line without telling a string from a comment, so a Python
  docstring line `# @generated` or a Rust string `"// @generated"` among a file's first 5 lines takes the file out of
  the linters, parser checks and coverage. The marker is listed among the suppressions only where the change adds it,
  so one already at the base stays unseen (cross-review 82, F2). The other way round, a `#` or `//` in a string before
  a real trailing comment hides that comment's marker, so the generated file is judged as hand-written. Kept by ticket
  todo/48, which narrowed the marker to a comment's start but left strings alone. Closes with the marker read from the
  comment tokens of each language's parser.
- **Judged at PR's timeout lookup is first evaluated by the first main build after a merge.** The Jenkinsfile's
  stages read their bounds through `minutesOf`, which fails naming a key `stageMinutes()` lacks, but Judged at PR
  reads its own in its steps, behind `when { branch 'main' }`. As cross-review 88 put it (R1-2, 2026-12-10): "A
  mistyped `minutesOf('Judged at PR')` or a renamed key passes the pull request build, auto-merges, and fails the next
  main build before Package and Release." Closes with that lookup made where a pull request build evaluates it, or
  one home for each stage's name.
- **mypy given the judged files stops on two same-named modules outside a package.** Without rules, or with rules
  that name no `[tool.mypy]` target, mypy's entry in `LINTERS` (`crates/gate/src/linters.rs`) passes it every judged
  `.py` file; on a tree that tracks `a/conftest.py` and `b/conftest.py` with no `__init__.py`, a common test layout,
  mypy stops with `b/conftest.py: error: Duplicate module named "conftest" (also at "a/conftest.py")` and exits 2, so
  the gate reports "`mypy` failed with exit status 2" on every Python change (cross-review 84, R1-3). A project with
  rules can set `explicit_package_bases = true` in `[tool.mypy]` (docs/quality-gate.md, "Whose rules judge a change");
  one without has only `[linters] mypy`. Closes with `--explicit-package-bases` passed where the gate gives mypy the
  files, once checked against a src layout, whose imports it changes, or with the failure kept and named as such.
- **Whether a case of a report `--tests` names is pytest's is guessed from file names.** Such a report says nothing
  of what wrote it, so a case of it counts as pytest's when it opens with the module path of a `test_*.py` or
  `*_test.py` file or of a changed test's file (`module_ends` in `crates/gate/src/changed_cases.rs`); a `[[test]]`
  command's are pytest's by its `pytest` key (todo/62). So, with `--tests` only, a changed test under a `python_files`
  such as `check_*.py` that never ran is not reported when the reports hold only other `check_*.py` files' cases, and
  a changed `tests/calc.py` helper holding a `test`-named function makes nextest's `calc.adds` pytest's and the
  function `unreported`. Closes with a way to say which `--tests` report is pytest's, as `--pytest-tests`, or by
  reading the report's own `<testsuite name="pytest">`, which pytest's `junit_suite_name` can rename.
- **A pytest `[[test]]` command without `pytest = true` leaves Python tests silently unjudged.** Since todo/62 only a
  marked command's cases judge Python tests (`pytest_cases` in `crates/gate/src/changed_cases.rs`), so never-ran and
  slow-tests say nothing of them, no finding and no not-run. octoflow's half is closed: its own starter wrote the
  pytest command with no `pytest` key (cross-review 95 R1-1, 2026-12-11), and since octoflow-ai PR #1001
  (gate-init/02) `octoflow doctor --setup-gate` and `POST /setup/gate` write what the pinned release's `gate init`
  writes, `pytest = true` included. A tree whose pytest command lacks the key, written by hand or by an older setup,
  still has a test pytest never collects pass with nothing said, where it got `unreported` before todo/62. Closes with
  the gate saying so itself, e.g. a not-run note when Python tests changed and no `[[test]]` is marked pytest's.
- **Rust's and Go's changed tests take a case of any writer by its name.** `rust_cases` and `go_cases`
  (`crates/gate/src/changed_cases.rs`) do not read `junit::Writer`, so a `pytest = true` command's case can count for
  a Rust or Go test whose names it happens to match, as pytest's `calc.test_x.test_y` for a root Go module `calc`
  (cross-review 95, raised and not recorded). Closes with both leaving out the cases of a command marked pytest's.
- **untested-edit takes an item moved out of a group for an edit of code.** Items pair whole (`moved` in
  `crates/gate/src/untested_edit.rs`), so one constant of a Go `const (...)` or `var (...)` block, or one name of a
  Python `from m import a, b`, moved to another file leaves its block edited on both sides, and the split is found.
  Only weighed. Closes by pairing a group's specs, or a block's lines, as items of their own.
- **untested-edit lets any import ride along with a move.** A `package` clause or import edited in a change whose other
  code is all moved counts as moved (todo/63), whichever file it is in, so `import side_effects` added to a third
  Python module beside a pure move is not found. Only weighed. Closes, if it matters, by keeping an import to the files
  the move touches or by resolving the names the moved code uses.
- **A Go package an import of which cannot be found gets `unreported` errors under a go before 1.24.** Such a go
  prints the package's `FAIL <package> [setup failed]` as a plain line outside go test's JSON, and gotestsum 1.13
  writes no JUnit case for it, where it writes the failing `TestMain` for `[build failed]` under any go, and for both
  from go 1.24 (checked under go 1.23.4 and 1.27.4, cross-review 101 R1-2, 2026-12-11). So never-ran
  (`unbuilt_packages` in `crates/gate/src/changed_cases.rs`) cannot tell the package did not load, and each changed
  test of it gets an `unreported` error, when another case of its module ran. Under a `[[test]]` command the gate
  also fails by gotestsum's exit status, so the errors only blame the wrong cause. For a report `--tests` names,
  which carries neither an exit status nor the output, they are the only failure the gate raises for the package, so
  they must stay until it can raise another. Closes for `[[test]]` commands by reading the line from the command's
  output, which `run_test_command` (`crates/gate/src/test_commands.rs`) does not keep; for `--tests`, when go before
  1.24 is no longer supported.
- **A configuration or manifest whose stat fails is passed over as if it were not there, outside the formatters.**
  Cross-review 81 R1-2: "The same `Path::is_file` lookup still passes over a configuration or manifest whose stat
  fails other than for not-found at `crates/gate/src/golangci.rs:138` (nearest golangci config, the same shape as
  `rustfmt_config`), and in the `project_dir` predicates at `surviving_mutants/rust.rs:130`,
  `surviving_mutants/go.rs:143`, `passes_at_base/rust.rs:336`, `changed_cases.rs:302`, `:315`, `coverage.rs:471`,
  `config_edits.rs:56` and `sources.rs:738`. … Failure: a `.golangci.yml` that is a symlink loop is passed over and
  the config one up, or none, decides golangci-lint's rules, with no failed condition." Ticket todo/54 fixed it for
  rustfmt alone (`file_at` in `crates/gate/src/formatters.rs`). Closes with each of those lookups telling a file that
  is not there from one whose stat fails, and the check that uses it making the second a failed condition, as
  `formatters::run` does.
- **doc-names takes some bindings as keeping a name alive, and misses others** (cross-review 89 R1-2, R1-4). A glob
  (`pub use ops::*;`, `from .render import *`), a Python assignment (`markdown = render.markdown`) and a Rust
  `pub extern crate` still do not keep a name alive: moving `fn sum` to ops.rs behind `pub use ops::*;` still reports
  `calc::sum`. And every module-level Python import counts, a library's too: pkg/report.py deleting `def markdown()`
  while keeping `import markdown` (the library) leaves README's `report.markdown` unreported
  (`lang_python::re_exports`, `lang_rust::re_exports`). Closes, the globs, by resolving the module a glob reads and
  listing its names; the library import, by counting only imports the tree resolves, as lang_python::imports does.
- **Two unit tests fit nextest's one process per test, not plain `cargo test`.**
  `a_scratch_directory_passes_over_those_an_earlier_gate_of_the_process_id_left`
  (`crates/gate/src/scratch_directory.rs`) pre-makes `gate-<pid>-0` to `-7` on the assumption that the process's
  scratch directories are numbered from 0; under `cargo test` other tests' threads have advanced the count past 8, so
  it passes without reaching the `AlreadyExists` branch it is for. And
  `objects_are_read_in_the_order_asked_and_a_missing_one_is_an_error` (`crates/gate/src/git.rs`) makes
  `gate-git-objects-<pid>` in the temporary directory by hand, and leaves it when an assertion before its removal
  fails. Closes with the first pre-making names from the count's current value, and the second taking
  `scratch::ScratchDir` (cross-review 98, raised and not recorded).
- **never-ran judges a platform constraint against the platform the gate binary was built for, not the one its
  `[[test]]` commands built the tests for.** As cross-review 97 put it (R1-2, 2026-12-11): "They differ for a command
  that cross-builds (`GOARCH=386 gotestsum …`, `GOOS=…`, `cargo test --target …`), for tests run in a container of
  another OS, and for an x86_64 gate under Rosetta on arm64 (ci/package.sh builds the host's target only
  [from 0.30.0 it builds x86_64 and aarch64, and the x86_64 gate still runs under emulation on arm64]). Then e.g. a
  new test in `calc_amd64_test.go` under `GOARCH=386` on a linux/amd64 agent is `unreported` (error) for a test that
  was not meant to run" (`here` in `crates/lang-go/src/constraint.rs` and `crates/lang-rust/src/skips.rs`, read
  through model::WeakeningKind::PlatformOnly's `holds_here`). Closes by judging against each command's own platform,
  as its environment and arguments set it, or by a gate.toml key a `[[test]]` command names its platform with.
- **An assertion moved past one whose expected value changed can hide the change.** As cross-review 103 put it
  (round 2, 2026-12-12): "An unchanged assertion with literals moved past one whose expected value changed still wins
  the pairing and hides the change (`assert_eq!(add(1,2), 3); assert_eq!(name(), "k");` → swapped, `3`→`4`)." Of two
  alignments that each pair one assertion, `changed_literals` (crates/checks/src/integrity.rs) prefers the one that
  pairs an assertion left whole, so `expected-value-changed` misses the edited one, in every language. Closes with the
  pairing able to find an edit beside a moved assertion, as one that allows a crossing between assertions of
  different shapes.
- **smoke-release's link check takes a `<!--` inside a raw-text or RCDATA element for a comment's start.** As
  cross-review 106 put it (R3, F10(b)): "`<!--` inside a raw-text or RCDATA element (`<textarea>`, `<script>`,
  `<style>`, `<title>`; `<textarea>` starts a type-1 HTML block) is text to a browser but opens `in_comment` here.
  After `<textarea><!-- paste here</textarea>`, nothing later in the page is checked." `html_destinations` in
  `xtask/src/main.rs` says so. No shipped doc has such an element. Closes with the check skipping such an element's
  contents, up to its end tag, before it looks for a comment.
- **misses-change's Rust runs build the workspace afresh, instrumented, in their copy.** Its copy of the working tree
  has no `target/`, and `CARGO_LLVM_COV_TARGET_DIR` points into the copy's scratch directory, so the first `cargo
  llvm-cov` run compiles every dependency again within `budgets.test-reach`, as passes-at-base's do (a rebuild accepted
  for passes-at-base: docs/quality-gate.md, its Rust paragraph), though the build's own `cargo llvm-cov` run has just
  built the same thing in the tree; the later runs share that build (`--no-clean`). Closes with the runs reusing the
  tree's instrumented build, or measured as cheap enough.
- **Which files a misses-change Rust report measures can depend on which tests ran before.** cargo-llvm-cov 0.9.1
  passes every binary of a workspace member in the target directory as an object (`object_files`, `pkg_hash_re` in
  its `src/report.rs`), and the runs share one target directory (`--no-clean`), so a member an earlier test's target
  built is listed, unrun. A test whose own program holds none of the changed Rust files is then `misses-change`
  rather than `not-run` (docs/quality-gate.md, misses-change); both say it runs none of them. Closes with each run's
  report limited to the binaries it built, or the difference judged not worth it.
- **Ignored Python, and ignored links to directories, that no linter imports and that are not a `pyvenv.cfg`
  environment keep ruff's and mypy's comparison with the base off on every run.** `linters_at_base::ignored_python`
  leaves out only a directory holding `pyvenv.cfg`, or a link to one, so an in-tree conda or pixi environment
  (`conda-meta/`, `.pixi/envs/`), `node_modules/` (node-gyp's `pylib`, pnpm's package links), Nix's `result` link,
  direnv's `.direnv/` profile or an in-tree `CARGO_HOME` whose crates ship scripts is a doubt, and each change with an
  off-line ruff or mypy finding gets a `linters-at-base not-run` warning instead of the comparison. It fails open
  (hold-the-line Decision 3; cross-review 116 R6-4, deferred by the user on 2026-12-18, widened in the ticket's Round
  8). Closes with those left out too, or with only ignored Python the head's runs could resolve counted (mypy's
  `mypy_path` and `files`, ruff's `src`, the judged files' roots).
- **passes-at-base says nothing of tests in files marked `export-ignore`.** `unpack_commit`
  (`crates/gate/src/copies.rs`) writes the base's copy with `git archive`, which leaves such files out, so with
  `/tests export-ignore` in `.gitattributes` the copy lacks the tests' helpers and fixtures, the changed tests fail
  there for want of them, and one that would pass at the base gets no finding (found in the bug hunt of 2026-12-21).
  docs/quality-gate.md describes the copy as `git archive` writes it, and tests hold what it does to submodules.
  Closes with a copy that holds every tracked file, or a `not-run` finding naming the attribute.
- **mypy errors only in files git ignores fail the gate as output it cannot read.** mypy follows an import into an
  ignored file and exits 1 for its errors; `read_run` (`crates/gate/src/linters.rs`) keeps findings in judged files
  alone, so it is left with none and says mypy "reported findings, but none the gate could read". It fails closed, on
  code the change may not have touched (bug hunt of 2026-12-21). Closes with the findings of files not judged told
  apart from output that is no finding.
- **A Rust fn that calls a local of its own name counts as recursive.** `calls` (`crates/lang-rust/src/lib.rs`) does not
  follow local names, so a call of a closure, parameter or nested fn named as the fn around it scores as recursion.
  Leaving out every name bound locally would lose real recursion, as in `let parse = parse(n - 1)` (bug hunt of
  2026-12-21). Closes with the calls resolved by where the binding starts.
- **A shellcheck `disable` that a workflow's YAML escapes or folds is not listed as a suppression.** `SYNTAXES`
  (`crates/gate/src/suppressions.rs`) reads a workflow's raw lines, but actionlint gives shellcheck the script YAML
  makes of them: `- run: "x=$1\n# shellcheck dis\x61ble=SC2086\necho $x\n"`, or a folded `run: >` with `# shellcheck` on
  one line and `disable=SC2086` on the next, silences the finding, and the gate says `GATE: OK` with `suppressions`
  empty (cross-review 126 S4, deferred by the user on 2026-12-22; older than that branch). Closes with the pattern read
  over each `run:` script as YAML decodes it, a suppression listed at the line of its `run:`.
- **slow-tests does not judge a Python test that ran only in classes that inherit it.** Their run of it may be an
  override's, which takes the time itself, so `python_cases` (`crates/gate/src/changed_cases.rs`) marks such a test
  `shared`, and a slow test of a contract class that its subclasses only inherit gets no warning (cross-review 126 R4-2,
  deferred by the user on 2026-12-22). Judging it where no class of the line defines the method blamed it for the time
  of a method the gate did not see, from a base imported under another name or bound by an assignment (R5-3). Closes
  with the bases resolved through the imports and every binding of the name read.
- **A Rust test's parameter sets and the tests of a module of its name are told apart by names alone, and wrongly in five
  shapes.** rstest names a case of `adds` `adds::case_1`, as a `case_1` in a `mod adds` is named; `RustTest`
  (`crates/gate/src/rust_test.rs`) takes a case for the module's when the source holds a test of its name. Each
  shape needs a test with an attribute that may be a macro's and a module of its name (cross-review 126 round 6,
  deferred by the user on 2026-12-22). never-ran fails the gate on a test that ran when:
  - R6-1: "a module left out has a test named as one of its cases", as `#[cfg(windows)] mod adds` with a `case_1`;
  - R6-6: "a test of another project whose package has the same name" is named so, as `v1/` and `v2/` both of a package
    `calc`: `test_case_names` (`crates/gate/src/changed_cases.rs`) tells targets by binary id, which they share.

  A test that never ran passes "by a module's tests", or is credited with their lines, when:
  - R6-3: they are "macro-made tests of a module of its name", which `lang_rust::test_fns` does not read: misses-change
    then gives no warning for a test that runs none of the change, and never-ran none for one that never ran;
  - R6-4: "the module tree cannot place its file", as one a macro declares, whose tests `test_case_names` cannot name;
  - R6-5: "its `tests/<stem>.rs` is also another test's module": `rust_case_names` adds the file as its own crate root,
    `test_case_names` does not.

  Three review rounds each found new shapes in what the round before had fixed, so patch no single one. Closes with the
  parameter sets known from something other than names, as the test list of the built binary beside each test's
  source, or the limits accepted.
- **never-ran reports a Python test run only by a subclass that names its base by another name.** With `from tests.other
  import TestOther as Base` and `class TestMemory(Base)`, `inheriting` (`crates/gate/src/changed_cases.rs`), which goes
  by the bases' written names, does not see that `TestMemory` inherits `TestOther`'s tests, so one that ran only there
  fails the gate as `unreported` (raised in cross-review 126 round 6; 0.30.0 fails on every test that runs only in a
  subclass). Closes with the bases resolved through the imports, as the slow-tests entry above needs too.
- **actionlint's comparison with the base is turned off where it need not be.** For actionlint,
  `linters_at_base::base_runs` counts a tracked file the base's copy lacks as a doubt, whatever the file
  (`Linter::reads_any_file`), and that turns the comparison off with a `linters-at-base not-run` warning, so a finding
  the change causes in an untouched workflow is counted and does not fail. It fails open (hold-the-line Decision 3;
  cross-review 116 R9-1, R9-2, deferred under the ticket's Round 8 closing rule on 2026-12-18). Three cases: a tracked
  link to a local action that the change re-points, dangling at the base and resolving at the head, which closes with
  the base's link (`read_link` in the copy) resolved beside the head's path in the working tree and counted as lacking
  only when that target exists there but not in the copy; a tracked link into ignored, built output (`docs/api ->
  ../target/doc`, `compile_commands.json -> build/…`), and an export-ignored file (`/tests export-ignore`), which
  actionlint never follows, and which close with the test held to what a `uses:` can reach: a `.yml`/`.yaml` file, or a
  directory holding `action.yml` or `action.yaml`.
- **The quality file lists a linter finding the base did not have under "Issues on changed lines", though it is on an
  older line.** hold-the-line/01 put the linters' findings that the base run did not have
  (`crates/gate/src/linters_at_base.rs`) among the issues, and `issues_section` (`crates/gate/src/report.rs`) still
  heads them all "Issues on changed lines". Every golden quality file holds that heading, so renaming it was left out of
  that ticket. Closes with a heading true of both, as "Issues", and the golden files regenerated.
- **agent-estate's template, as rendered here at 12fa358 and still at cd8d16f, has these flaws to fix there, not here**
  (`copier update` rewrites these files; cross-review 99). Auto-merge's update-branch can rebuild a pull request that
  keeps falling behind main without end, starving the slowest one, and nothing bounds or says so (R2). Its "updating it
  failed (a conflict waits for a human)" is printed for any failed update, an expired token or a 5xx included (R4).
  `docs/agents/README.md`'s "CI and merging" says a passing pull request is merged, where one behind main is updated and
  checked again instead (R5). `AGENTS.md` points only at `docs/agents/README.md`, so tools that read it never see
  CLAUDE.md's version, `ci/gate.pin` and commit-subject rules (R6). apply.py also adds `test-results*.xml` to
  `.gitignore` under "What scripts/gate writes", which this repo's own gate never writes (R3). Closes with a template
  release that fixes them and a `copier update` here. `automerge.yml`'s header also cites `init/github-rules.py` for the
  ci-cd ruleset's strict checks, a file of agent-estate's, not this repo's (R1).
