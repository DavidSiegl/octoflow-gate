# TODO

What is known to be open in the gate (`crates/`), its scripts and its CI, and why. A fixed entry is deleted; git history
keeps what was done. An entry that a fix only narrows is rewritten to say what is left.

The entries that say "moved from octoflow-ai" were written while the gate lived there; the octoflow paths they cite
(`engine/`, `ui/`, `.scratch/`) are octoflow-ai's.

## Open issues

- **A test file git diffs as binary is judged as if the change added and removed none of its lines.** As
  cross-review 107 put it (R1-1, 2026-12-12): `change_diff` (`crates/gate/src/diff.rs`) runs `git diff -U0` without
  `--text`, so a file marked `-diff` or `binary` in `.gitattributes` comes out as "Binary files … differ", with no
  `@@` hunk, and its `ChangedFile` has empty `added` and `removed`. test-integrity's weakenings, test-sleeps and every
  other check that reads added lines then see nothing added in it, so a `t.Skip()` added to such a test file is no
  finding; todo/76's weakenings made of kept lines skip such a file rather than guess its kept lines. Closes with the
  diff read with `--text` for the files the gate parses, or such a file reported as unjudged.
- **declared-dependencies does not judge a crate's `[target.*.dependencies]`.** A dependency a change adds under
  `[target.'cfg(...)'.dependencies]` that no code uses draws no `unused` finding: cargo-machete 0.10.1, the check's
  source for Rust (gate-additions/25, Decisions, Source), does not report target-table dependencies, so
  `cargo_dependencies` (`crates/gate/src/declared_dependencies.rs`) reads `[dependencies]` alone (cross-review 74, F3,
  ruled not required). Closes with a source other than cargo-machete for them, or a cargo-machete release that judges
  them.
- **The release image's smoke check never runs deptry.** `ci/image/smoke.sh`'s fixture Python has no deptry, so the
  declared-dependencies check's Python side is a `not-run` warning on its `pyproject.toml`, which smoke lets pass; only
  the Rust side, cargo-machete, must come out with no finding (todo/46, Ruling (L) on C1). A deptry the image's projects
  install but whose report the gate cannot read reaches a release. Closes with the fixture adding deptry to its `dev`
  group, pinned as mypy is, and smoke failing on any `declared-dependencies` finding.
- **A Python change whose `--test-contexts` reach none of its functions has no `metrics.mutation.python` entry.**
  Cross-review 76 R1-6: "a Python change whose recorded contexts reach none of its functions gives no `python` entry
  although every function is untested — the case Q2's ruling meant `untested` to show." mutmut is not started then
  (`surviving_mutants/python.rs`, `Narrowed::ToNothing` and `untested_by_contexts`), so no mutant is made and none can
  be counted; the functions are reported `untested` as findings. Closes by having mutmut make the mutants without
  running them, as it does before its first test run, and counting them `untested`.
- **A string or docstring line that reads like the `@generated` marker marks a hand-written file.**
  `marks_generated` (`crates/gate/src/sources.rs`) reads a line without telling a string from a comment, so a Python
  docstring line `# @generated` or a Rust string `"// @generated"` among a file's first 5 lines takes the file out of
  the linters, parser checks and coverage. The marker is listed among the suppressions only where the change adds it,
  so one already at the base stays unseen (cross-review 82, F2). The other way round, a `#` or `//` in a string before
  a real trailing comment hides that comment's marker, so the generated file is judged as hand-written. Kept by ticket
  todo/48, which narrowed the marker to a comment's start but left strings alone. Closes with the marker read from the
  comment tokens of each language's parser.
- **With `[layers]` set, every run reads and parses every `.py` and `.rs` file of the tree again.** `import_layers`
  (`crates/gate/src/parser_checks.rs`) reads both trees through `Sources::trees`, `lang_rust::could_import` and
  `import_graphs` right after dependency-cycles did the same and kept nothing (`Sources::trees` has no cache), and even
  a docs-only change pays the whole-tree parse for the rules' conditions (cross-review 71, R4). It costs only time, and
  only for a repo that opts in. Closes with the trees and import graphs read once per run and shared by both checks,
  as a lazily filled cache on `Sources`.
- **doc-names takes a name only a generated file still defines for removed.** `tree_names_and_docs`
  (`crates/gate/src/doc_names.rs`) reads the tree through `Sources::tree_sources`, which leaves out generated files,
  for the docs it weighs and also for the names the tree still defines, so a change that moves a definition into
  generated code, or removes one a generated file also has, gets a finding on every doc naming it. Since 0.24.0 that
  covers `@generated` Python and Rust, not only Go (gate-findings-1's merge of gate-additions/22 with 27). Documented
  (docs/quality-gate.md, "What doc-names reads of each file"); only weighed. Closes with the definitions read from
  generated files too, their docs still left out.
- **gremlins' version is not pinned for a local run.** `ci/install-tools.sh` leaves Go's tools to the agent image
  (its header), and `ci/image/Containerfile` pins gremlins at v0.6.0, but a host that runs the tests or `scripts/gate`
  takes whatever gremlins is on `PATH`, so the Go mutants tests can judge differently there than in CI. Closes with
  gremlins pinned in `ci/install-tools.sh` beside cargo-mutants, or `scripts/gate` checking its version.
- **A pull request's pass can rest on build state an earlier commit of it left, which the head's tree does not
  show.** The Jenkinsfile's cleanup keeps `target/` and `.cargo-home/registry/cache` between a pull request's builds
  (cross-review 04, S1): "a commit A of the pull request can, in a build.rs or a test, ... forge fingerprints and
  artifacts under `target/`. A later push replaces A, by force-push or a revert, with a head H whose tree is clean",
  and H's build is judged on that state; auto-merge and `ci/judged-at-pr.sh` then trust H's status. Accepted by
  the owner on 2026-12-07, with pull request and main builds sharing the agent and what they leave on it (Homelab's
  TODO.md, "A pull request build on agentbox0 can plant what main's next build runs"). Closes, should that change,
  with that fixed and either no reuse of
  `target/` or `registry/cache` (cargo extracts a cached .crate without checking it against Cargo.lock, review 04
  S3), or a main build that judges a tree itself unless its pull request's pass came from a cold build. A pull request
  whose own Jenkinsfile Jenkins builds can also drop the cleanup and leave anything (review 04, round 2).
- **The Jenkinsfile names each stage twice: in its `stage` and as the key of its bound in `stageMinutes()`.** As
  cross-review 77 put it (R1-2, 2026-12-09): "Nothing ties the two: a renamed stage or a mistyped key passes `time:
  null` to `timeout`, and only a build that reaches that stage shows it, for Release (main only) the first main build
  after the merge." Closes with a lookup that fails naming the missing key, or one home for the name, checked by a
  build that reaches every stage.
- **The release image's tool versions and the Jenkins agent's are kept in step by hand.** `ci/image/Containerfile`
  pins Rust, Go, shellcheck, actionlint, golangci-lint, gotestsum, gremlins and uv at the versions Homelab's
  `jenkins/Dockerfile.agent` has, so that the gate judges alike in both, and Renovate bumps only the agent's. A bump
  to one without the other makes the image's verdict differ from CI's without anything failing. Closes with the agent
  image built `FROM` the release image (issue #96's "a base for the Jenkins agent's image"), or a check that compares
  the two.
- **This repository's own Rust is not as rustfmt writes it, so a release with the formatters fails nearly every Rust
  change here.** It has no `rustfmt.toml`, and its lines are wrapped by hand at 120 columns; on 2026-12-02 `rustfmt
  --check` over its tracked `.rs` files printed 3690 hunks, and `ruff format --check` would reformat 2 Python files.
  Decided by the user (2026-12-03, cross-review 54 R1-9): before `ci/gate.pin` is raised to a release with `rustfmt`
  (gate-additions/05), one commit adds a `rustfmt.toml` (`max_width = 120`, `use_small_heuristics = "Max"`) and
  reformats `crates/` and `xtask/`, and `ruff format` the 2 Python files.
- **rustfmt is given every `.rs` file itself, so a `#[rustfmt::skip] mod gen;` does not reach gen.rs.** An added
  line there that rustfmt would rewrite fails the gate, where `cargo fmt` would leave the file alone (cross-review 54,
  round 3). A project can leave such a file out with `[linters] rustfmt` globs. Closes with rustfmt run from each crate
  root, as `cargo fmt` runs it, or the gate reading the `#[rustfmt::skip]` on a `mod` and leaving its files out.
- **mypy given the judged files stops on two same-named modules outside a package.** Without rules, or with rules
  that name no `[tool.mypy]` target, mypy's entry in `LINTERS` (`crates/gate/src/linters.rs`) passes it every judged
  `.py` file; on a tree that tracks `a/conftest.py` and `b/conftest.py` with no `__init__.py`, a common test layout,
  mypy stops with `b/conftest.py: error: Duplicate module named "conftest" (also at "a/conftest.py")` and exits 2, so
  the gate reports "`mypy` failed with exit status 2" on every Python change (cross-review 84, R1-3). A project with
  rules can set `explicit_package_bases = true` in `[tool.mypy]` (docs/quality-gate.md, "Whose rules judge a change");
  one without has only `[linters] mypy`. Closes with `--explicit-package-bases` passed where the gate gives mypy the
  files, once checked against a src layout, whose imports it changes, or with the failure kept and named as such.
- **The linters other than the formatters can put a finding in a file whose name is not UTF-8 on another file.**
  `JudgedFiles::name_of` (`crates/gate/src/tool.rs`) reads a printed name as a judged file's own before it reads it as
  the U+FFFD showing of one that is not UTF-8, so where a tree holds both `a\xff.py` and `a\uFFFD.py`, what ruff's
  linter says of the first is the second's, at an older line, and only counted. The formatters refuse such a file
  (`Formatter::refusal`, cross-review 64 S4, round 8); the fix for the others is the same check before each run, or a
  `name_of` that knows whether its tool prints U+FFFD.
- **Budget tests fail on a loaded host; each passes alone.**
  - At a load average of 25 to 28 (2026-12-04, the gate-additions batch's full run),
    `a_go_test_run_the_budget_stops_is_a_finding_and_judges_nothing` (`crates/gate/tests/go_passes_at_base.rs`) saw
    Go's run timed at 0.55 s of a 2 s budget against its bound of 1 s.
  - At a load average of about 41 (2026-12-06, python_mutants run beside `scripts/gate` on budget-turns),
    `a_save_the_stop_cut_off_loses_that_module_s_results_alone` (`crates/gate/tests/python_mutants.rs`, a 40 s budget)
    failed after 95 s; its output was not kept. It passed alone in 42 s.
  - At a load average of about 36 (2026-12-07, `scripts/gate` on gate-additions-27), that test,
    `a_run_whose_output_outlives_it_ends_within_the_stated_bound` beside it and passes_at_base's
    `a_run_stopped_by_the_budget_is_a_finding` failed the gate; the first two passed alone, the last, its budget then
    1 s, failed alone at that load too.
  - At a load average of 45 to 77 (2026-12-07, several gates at once over the gate-findings-1 batch's tickets),
    gate_cli's `the_file_of_a_failing_change_is_golden` (`crates/gate/tests/gate_cli.rs`) and python_mutants'
    `a_linked_pyproject_configures_the_tests_the_test_contexts_narrow_to` and
    `a_save_the_stop_cut_off_loses_that_module_s_results_alone` failed; each passed alone. At about 45 (the same day,
    `scripts/gate main` on the batch's merge), python_mutants'
    `a_copy_that_cannot_be_removed_is_a_finding_beside_the_others` failed with the last of those and passes_at_base's
    budget test; all three passed alone at about 35.
  - In PR-171's build 1 (2026-12-07, agentbox0), flaky_tests' `the_project_s_verbosity_does_not_hide_the_tests` and
    `the_reruns_leave_the_build_s_reports_alone`, and in main's build 65 (2026-12-08, 782da46)
    `a_test_that_needs_git_s_metadata_fails_every_run_in_the_copy`, met the check's own 30 s per run (`RUN_TIMEOUT`,
    `crates/gate/src/flaky_tests/mod.rs`), which no test can raise, and found `not-rerun`.
  - At a load average of about 45 (2026-12-08, the workspace's tests on the gate-findings-1 batch's merge of main),
    python_at_base's `a_run_past_the_budget_says_how_many_test_cases_ran` (`crates/gate/tests/python_at_base.rs`)
    spent its 1 s budget while pytest collected, so the finding said so instead of "after 1 of the 2 test cases". It
    passed alone in 10 s at about 38.

  Closes with a bound, or a budget, that holds under load, as 0f8291f, python_mutants'
  `a_run_stopped_by_the_budget_says_so_with_what_it_found`, passes_at_base's `a_run_stopped_by_the_budget_is_a_finding`
  and python_mutants' default budget of 600 s got; or with less load, as ci/nextest.toml's `threads-required` for the
  binaries that run tools gives CI, once builds show these no longer fail there.
- **Under `cargo test`, a unit test removes the scratch directories of the tests beside it.**
  `a_scratch_directory_is_removed_when_the_gate_stops` (`crates/gate/src/scratch_directory.rs`) calls
  `remove_scratch_directories`, which removes every `ScratchDirectory` the process holds, the `git::tests` ones in the
  system's temporary directory among them: `cargo test -p gate --lib` failed `untracked_files_are_judged_…` and
  `an_untracked_file_outside_a_sparse_checkout_…` with git's "could not read commit message" (2026-12-04, at the
  gate-additions batch's head; main's code alike). nextest, which CI and `scripts/gate` run, gives each test a
  process, so they do not meet there. Closes with that test run in a process of its own, or removing only the
  directories under the parent it was given.
- **doc-references sees only Markdown links and code spans that hold one path.** Left out by gate-additions/09
  as noisier (`crates/gate/src/doc_references.rs`): `path:line` references, whose line can move without the file going;
  paths cited in code comments, as `crates/gate/src/foo.rs` in a Rust comment; `#anchors`
  to headings the change renamed. Closes, each, by a rule that tells a reference from a word without flooding a tree
  like this one's, where TODO.md alone cites hundreds of `path:line`s.
- **doc-names reads some files as defining nothing.** A generated Go file (`Sources::tree_sources` leaves those out),
  a Python file that does not parse and one whose encoding the gate cannot decode hold definitions all the same, so a
  name only such a file still defines is weighed as removed (`crates/gate/src/doc_names.rs`). And a name is resolved
  only by the module path the front ends derive from a file's path or package clause, so a doc that names code by a
  path the gate does not derive, as another crate's `other::Type`, is never weighed. Closes, the first, by reading
  definitions from every file that holds a language's source; the second, by a module resolver per language, as
  lang_rust::imports has for Rust. A name a file binds other than by a definition, as a re-export (`pub use`, `from
  .render import markdown`), is not taken to keep a name alive either; it closes with the front ends listing those.
- **doc-names tells a rename apart less well in Go than in Rust** (cross-review 72 F8). A Go method's digest includes
  its receiver (`crates/lang-go/src/docs.rs`), so renaming a type reports its methods as removed, where Rust names
  their new names. Closes by leaving the receiver out of the digest.
- **doc-names reads more than it needs whenever a change removes a definition** (cross-review 72 F10). Every
  definition of the whole tree is digested though only its name is used there, and the change's Python and Go files
  are read from disk again though `Sources` holds their bytes (`crates/gate/src/doc_names.rs`). Cost only. Closes by
  a front-end call that lists names without digests, and the language changes giving their working-tree bytes.
- **This repo's release notes are judged by doc-references and doc-names.** `docs/releases/*.md` name the files and the
  code of their release, so the first change that renames a file one names fails on a note it should leave alone, and
  one that renames code a note names (v0.24.0.md names `Calc::add`) is weighed on it. gate.toml cannot exempt them while
  `ci/gate.pin` names a release before 0.21.0, which would refuse the `doc-references` key. Closes by adding
  `[doc-references] exempt = ["docs/releases/**"]` to gate.toml with or after the pin's raise to 0.21.0.
- **This repo's own tests would be weighed as slow once `ci/gate.pin` names 0.21.0.** Its integration tests often run
  10 to 40 seconds each (`crates/gate/tests/`), over slow-tests' default limit of 5, so a change that adds or edits one
  gets a finding to weigh for each. Its `gate.toml` cannot raise `[budgets] changed-test` before the pin does, as the
  pinned release refuses the key. Closes with the pin raised to 0.21.0 or later and the key set in `gate.toml` in one
  change.
- **A changed Rust test can take a namesake's time in slow-tests, and its run in never-ran.** A Rust case is matched
  to a changed test by its package's name and the end of its path, never by its Cargo project or its target
  (`rust_cases` in `crates/gate/src/changed_cases.rs`). `TestCases::shared` catches a namesake only when the test's
  own cases are there too and name another target or path. As cross-review 55 put it (R2-2, 2026-12-03):
  "`tests/a.rs` and `tests/b.rs` both define `adds`; the change edits a.rs's; the command runs
  `cargo nextest run --test b` (or a.rs is under `autotests = false` with no `[[test]]`); the only case is
  `calc::b.adds`, 30 s; slow-tests reports '`adds` ran for 30 seconds' at tests/a.rs." never-ran likewise takes the
  a.rs test for run. And (R3-1): "two Cargo projects of one tree that are not one workspace may share a
  `[package] name`. Concrete: `a/Cargo.toml` and `b/Cargo.toml` both `name = \"calc\"`, each with `tests/t.rs`
  `fn adds`; two `[[test]]` commands each write a report; a's case `calc::t.adds` 0.1 s, b's `calc::t.adds` 30 s; the
  change edits a's `adds`. Both cases match, `names_two` is false (one name), and slow-tests reports '`adds` ran for
  30 seconds' at a/tests/t.rs." Closes by matching a case to the test's own project (by the report of the `[[test]]`
  command run in its directory, or by refusing a package name two projects share), to its target by the binary id
  (`tests/<stem>.rs` is `<pkg>::<stem>`, a `src/` file the library or its bin target, a `[[test]]` `path` its
  `name`), and by the test's whole module path in that target equal to the case's path, not ending it: `src/lib.rs`'s
  `tests::adds` and `src/calc.rs`'s `calc::tests::adds` are of one binary id (R3-3).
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
  slow-tests say nothing of them, no finding and no not-run. As cross-review 95 put it (R1-1, 2026-12-11):
  "octoflow-ai's `starter_settings` (octoflow-ai `engine/src/local_gate.rs:563-567`) writes `[[test]] name =
  "pytest"`, `command = ["uv", "run", "pytest", "--junitxml=junit.xml"]` (or `python3 -m pytest …`) with no `pytest`
  key, and cannot add one until it pins a gate release that reads it". A tree `octoflow doctor --setup-gate` set up that
  adds a test pytest never collects passed `unreported` before and passes with nothing said now. Closes with
  octoflow-ai's starter writing `pytest = true` once its pin reads it, and with the gate saying so itself, e.g. a
  not-run note when Python tests changed and no `[[test]]` is marked pytest's.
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
- **The lock-file check leaves out every Go module of a `go.work` workspace.** `go mod tidy -diff` ignores go.work, so
  in a workspace where one module requires an unpublished sibling, resolved only through go.work, it fails though the
  tree builds; as cross-review 58 put it (R1-2, 2026-12-03): "every `.go` edit in that module yields '`b/go.mod` could
  not be checked', failing the gate though the tree builds". `go_condition` in
  `crates/gate/src/lock_files.rs` now skips such modules (those a `go.work` uses), so a stale go.mod
  or go.sum in a workspace passes. Closes by checking a workspace module some other way, as `GOFLAGS=-mod=mod go list
  -m all` diffed against go.mod, or `go work sync` in a copy.
- **The advisories check does not read a project's `osv-scanner.toml`.** An advisory the project has weighed and
  ignored there comes back as a finding on every change to that lock file, since the check passes `--config /dev/null`
  (`crates/gate/src/advisories.rs`), so that a change cannot ignore its own advisories unseen. Closes by reading the
  base's file beside each lock file, or by a gate.toml key of ignored ids.
- **The advisories check never weighs a module only a go.sum names.** For a go.mod whose `go` directive is below 1.17,
  osv-scanner also reads the go.sum beside it and reports those modules under go.sum's path, which `scan`
  (`crates/gate/src/advisories.rs`) matches against no side of the lock files, so an advisory on an indirect
  dependency such a go.mod does not list is never a finding, on either side (cross-review 63 round 6, R6-1). Closes
  by keeping go.sum's results with its go.mod's side, at the base from its bytes too, so that both sides read it.
- **Under `cargo test`, a scratch_directory test deletes the git tests' directories.**
  `a_scratch_directory_is_removed_when_the_gate_stops` in `crates/gate/src/scratch_directory.rs` calls
  `remove_scratch_directories()`, which removes every ScratchDirectory the process holds. `cargo test` runs a crate's
  unit tests on threads of one process, so two git.rs tests sometimes fail with "cannot change to '/tmp/gate-<pid>-<n>':
  No such file or directory" (seen 2026-12-03). nextest, which the gate and CI run, gives each test a process of its
  own and never shows it. Closes by having the test remove only its own directory, or by running the unit tests under
  nextest alone, as CLAUDE.md would then say.
- **Two git tests fail under `cargo test`, which runs a binary's tests as threads of one process.**
  `scratch_directory::tests::a_scratch_directory_is_removed_when_the_gate_stops` calls `remove_scratch_directories`,
  which removes every `ScratchDirectory` the process holds, so the directories of
  `git::tests::untracked_files_are_judged_and_diffed_as_added_but_for_ignored_ones_and_a_repository_of_their_own` and
  `git::tests::an_untracked_file_outside_a_sparse_checkout_s_cone_is_diffed_as_added`, running beside it, vanish
  (seen 2026-12-02). cargo-nextest, which `gate.toml` and Jenkins run, gives each test a process of its own, so neither
  sees it. Closes with the git tests taking the tests' `scratch::ScratchDir`, which the sweep leaves alone, or the
  sweep's test running in a child process.
- **The copies the gate's checks run in are full copies when the temporary directory is on another filesystem.** As
  cross-review 53 put it (R1-7, 2026-12-02): "`hard_link` fails across filesystems (EXDEV), and the fallback `fs::copy`
  then duplicates the whole judged tree … A repo with large tracked assets can fill it, and the ENOSPC becomes 'could
  not copy … to scan it'". gitleaks' copy (`crates/gate/src/gitleaks.rs`) falls back to a copy there; the copies of
  the working tree and the base (`crates/gate/src/copies.rs`) always copy byte by byte, wherever they are. Both make
  them under `std::env::temp_dir()`, and `scripts/gate` and Jenkins put TMPDIR in the workspace. Closes with one place
  for them on the tree's filesystem, as under the git directory, taken by all of them together.
- **never-ran weighs a test that a platform suffix, cfg or build constraint turns off, even for the platform the
  gate runs on.** As cross-review 50 put it (R1-6, 2026-12-02): "`narrowing_platform_suffix(None, path)` returns
  `_linux` for `sub/calc_linux_test.go` whatever the host is. A `//go:build linux` or `#[cfg(unix)]` PlatformOnly
  weakening is treated the same way. On a Linux agent where no `[[test]]` command runs `sub/`, a new `TestX` in
  `calc_linux_test.go` should have run there, yet it gets a `skipped` warning" (`never_ran` and `turned_off` in
  `crates/gate/src/never_ran.rs`). Kept for now because reports `--tests` names can come from another platform, where
  an `unreported` error would fail a test that was never meant to run. Closes by judging the constraint against the
  platform of the gate's own `[[test]]` commands, and keeping the warning for `--tests`.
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
- **never-ran takes an `xfail`, and a mark bound to a module-level name, for skips.** As cross-review 50 put it
  (round 4, raised and not recorded, 2026-12-02): "lang-python gives `xfail` and `expectedFailure`
  WeakeningKind::Skip, so an `@pytest.mark.xfail` test in a file pytest does not collect gets a `skipped` warning
  instead of the gate-failing `unreported` error, although an xfail test runs", and "a module-level
  `requires_db = pytest.mark.skipif(...)` assignment, held by no group, counts as the whole file's skip until a test
  uses it. Same cause as the above: weakenings do not say what they apply to." Closes with weakenings saying what
  they apply to, and lang-python telling an `xfail` from a skip.
- **A `tautology` finding says an identity check of two fresh objects always holds, though it never does.** As
  cross-review 52 put it (F9, 2026-12-02): "`assert [] is []` or `assert.Same(t, &T{}, &T{})` gets a `tautology`
  saying it 'holds whatever the code under test does'; it builds two objects and always fails. The gate fails such a
  test anyway, so only the message is wrong." Closes with `is`, `assertIs` and `Same` leaving out operands that build
  an object (a list, dict or set display, a comprehension, a composite literal, `&`).
- **Some tests that check nothing pass the test-integrity check unseen, and some that check are taken for none.**
  Found while writing `no-assertions` and `tautology` (gate-additions/03, 2026-12-02). A Rust test that checks by
  `#[should_panic]` or by returning `Err` through `?` holds no assertion macro, so it is a `no-assertions` finding,
  one to weigh; Go's `if x != x { t.Error(...) }` and a Python `assert` of a name bound to `True` cannot fail and are
  no `tautology`, which only reads literals and testify's or unittest's calls. Closes with the front ends counting a
  `#[should_panic]` with `expected` and a `?` in a test as assertions, and with `tautology` reading an `if`'s
  condition as Go's assertions already do.
- **The octoflow stage downloads all of octoflow's CI tools where its scenario needs only gitleaks.** As
  cross-review 43 put it (F6, 2026-11-18): "octoflow-ai's `ci/install-tools.sh` also downloads cargo-llvm-cov,
  cargo-nextest, cargo-mutants and cargo-about. That is four more GitHub downloads per build, any of which can fail
  the gate's build although real_gate does not use it." `ci/octoflow-check.sh` runs it; octoflow's script takes only
  a directory. Closes with an option there to install named tools only (an octoflow-ai change), which the check then
  passes `gitleaks`.
- **The gate reads an XML report only in UTF-8, or in UTF-16 that opens with a byte-order mark.** As cross-review 09 put
  it (F21, 2026-11-07): "Without a UTF-16 byte-order mark, `report_format` takes every report as UTF-8: one that
  declares another encoding (`<?xml version='1.0' encoding='ISO-8859-1'?>` and a byte such as `E9` in a path) fails
  `String::from_utf8` … UTF-16LE without a mark (`3C 00 3F 00 …`) passes `from_utf8`, since NUL is UTF-8, and then
  fails in `xml::parse`; UTF-16BE without a mark (`00 3C 00 3F …`) does not start with `<` past ASCII whitespace, so
  it goes to `lcov_lines` and fails". gate.py's `ElementTree.parse` read all three. The JUnit reader, `xml::parse_file`
  (`crates/gate/src/xml.rs`), refuses everything that is not UTF-8, so a JUnit report has the same gap; `report_format`
  (`crates/gate/src/coverage.rs`) is the Cobertura one. Deferred by the user (2026-11-07): the tools the gate is meant
  for, coverage.py, cargo-llvm-cov and cargo-nextest, write UTF-8, and the fix adds a dependency outside spec decision
  7's set. Closes by decoding in `xml.rs` for both readers, from the mark and the declaration, as quick-xml's `encoding`
  feature (encoding_rs) does, `report_format` then keeping only the test of XML against LCOV.
- **A branch build from a root commit cannot be judged.** As cross-review 01 put it (F2, 2026-11-06): "The root-commit
  branch of the Change stage sets GATE_BASE to a commit of the empty tree. `scripts/gate` exits 2 for any base without
  gate.py, so a build on that path always fails with 'the gate could not judge the change (exit status 2)'." Now it is
  the judge's `ci/gate.pin`, `ci/fetch-gate.sh`, `pyproject.toml` and `gate.toml` that such a base lacks. Reachable only
  for a branch build whose HEAD is an orphan commit with no earlier successful build. The Jenkinsfile is the
  agent-estate template's, whose root-commit base suits a gate that does not judge with the base's own code. Closes with
  `scripts/gate` deciding what judges a change that has no gate before it.
- **`passes-at-base` builds a Rust package's dependencies anew on every run.** `base_run_findings`
  (`crates/gate/src/passes_at_base/rust.rs`) gives each run a target directory in its scratch directory, outside the
  copy, so every gate run compiles the base's dependencies before it runs a test, within `--base-run-budget`; on a
  package of many crates that may use the whole budget, which is a `budget-reached` finding. Not measured on Jenkins
  yet: quality.json's `timings` (0.21.0) gives the check's seconds and its Rust run's on each build of a Rust change.
  Decided against for now: the working tree's own `target/`, where the base's build would overwrite the binaries Cargo
  copies up to `target/debug`. Closes, if the budget runs out on real changes, with a target directory that lasts
  between gate runs outside every workspace, as the lock file of octoflow-ai's `ci/cargo-lock.sh` does. Moved from
  octoflow-ai on 2026-11-05.
- **`surviving-mutants` splits its budget by language, not by work, and builds Rust anew.** `surviving_mutants`
  (`crates/gate/src/surviving_mutants/mod.rs`) gives mutmut, cargo-mutants and gremlins in turn an equal share of what
  is left of the `--mutation-budget` among the languages still to run, however many functions each language has; and
  cargo-mutants builds into a new target directory outside the check's copy of the working tree on every run, so it
  compiles the workspace and its dependencies before its baseline. Not measured on Jenkins yet: quality.json's
  `timings` (0.21.0) gives each language's seconds and whether the budget was reached, on each build. Found by ticket 06
  (2026-10-30). Closes, if the run metrics show any language starved, with the budget split by each language's changed
  functions, and a target directory that lasts between gate runs (the same as passes-at-base's above). Moved from
  octoflow-ai on 2026-11-05.
- **`vague-names` reports a name an undecorated override cannot change.** A `def handle(self)` in a
  `socketserver.BaseRequestHandler` subclass, or a parameter the overridden signature names, has no fix, nor, since
  Python's names are split at their last CamelCase word too (todo/72), a framework's camelCase method such as Qt's
  `headerData` or `setData` on a `QAbstractItemModel` subclass; only a method marked `@override` is skipped
  (`marked_override` in `crates/lang-python/src/lib.rs`). Raised by the cross-review of `written-rules` (F6,
  2026-10-24): "names fixed by a parent class or framework are reported, though they cannot be renamed". Closes, if the
  run metrics show it is common, with methods whose class has a base from outside the repository left out. Moved from
  octoflow-ai on 2026-11-05.
- **`passes-at-base` lists the whole tree of the base, and of each submodule, to find its submodules.** `unpack_commit`
  (`crates/gate/src/copies.rs`) runs `git ls-tree -r -z` on every run, even in a repository without `.gitmodules`, and
  splits the whole listing, only to find the entries of mode 160000. Raised by cross-review 41 (F9, 2026-10-26): "a full
  recursive `ls-tree` on every run, only to find gitlinks". Checking `<commit>:.gitmodules` first would skip a gitlink
  that has no `.gitmodules` entry, such as a nested repository added by mistake, which is filled today. Closes, if run
  metrics show the listing costs, by listing only the paths `.gitmodules` names, with such gitlinks left out. Moved from
  octoflow-ai on 2026-11-05.
- **The copy's `src/` on `PYTHONPATH` comes before the standard library in `passes-at-base`'s run at the base.** A
  module there named as one of the standard library's, such as `src/token.py`, shadows it, as one at the copy's top
  already did through `python -m`. Raised by cross-review 41 (round 1, not recorded, 2026-10-26). Not seen failing.
  Closes, if it is, by putting the roots on the path after the standard library and before site-packages.
  Moved from octoflow-ai on 2026-11-05.
- **A test file that cannot be imported at the base hides all its changed tests from `passes-at-base`.** A module-level
  import of something the change adds makes pytest's collection of the whole file fail at the base, which `collect`
  (`crates/gate/src/passes_at_base/python.rs`) takes as the expected outcome for every changed test in it, including
  ones that would pass there. Accepted: the check reports only, and splitting the file's tests from its imports would
  mean rewriting them. Closes, if its run metrics show these files are common, by importing such names inside the tests
  that use them, or by running each test with the failing import stubbed. Moved from octoflow-ai on 2026-11-05.
- **A Go test reading a `.py` file under `testdata/` sees the base's when a changed Python test runs at the base too.**
  `passes_at_base` (`crates/gate/src/passes_at_base/mod.rs`) takes from the working tree a file that goes with any
  language's tests but for one that a language with tests to run there counts as code under test, and Python counts
  such a `.py` file as code under test; so that Go test may fail at the base for the old input, a false negative,
  documented there. Raised by cross-review 47 (round 3, not recorded, 2026-11-27). Closes, if run metrics show such
  repositories, with each language's tests run against the files its own reading gives.
- **A test file whose name is not UTF-8 is never rerun by `flaky-tests`.** pytest-randomly 5.0.0 hashes each node id as
  strict UTF-8 (`pytest_randomly._crc32`, called from `pytest_runtest_setup` and its neighbours) and stops with an
  internal error, exit status 3. `run` in `crates/gate/src/pytest.rs` already lets pytest print such an id
  (`PYTHONIOENCODING=utf-8:surrogateescape`), and the collection runs with `-p no:randomly`, so the id is found; each
  rerun then crashes, and flaky-tests reports `not-rerun` quoting the `UnicodeEncodeError`. Raised by the cross-review
  of `flaky-tests` (F10, 2026-10-23). Closes when pytest-randomly hashes the id's bytes, or when the reruns can seed
  such a test without it. Moved from octoflow-ai on 2026-11-05.
- **`--test-contexts` collects mutmut's selection in a fuller copy than mutmut runs it in.** `narrowed_table`
  (`crates/gate/src/surviving_mutants/python.rs`) runs `pytest --collect-only` in the gate's copy of the tree, which
  holds every tracked file; mutmut's own `mutants/` holds only `source_paths`, `also_copy`, `tests/`, `test/` and a few
  top-level files. A selection that reaches outside those, such as none in a project with tests under `other/`, can name
  a recorded test there that mutmut's pytest cannot find, and mutmut's run fails as `not-run`. Closes with the
  collection run in a copy laid out as mutmut lays out `mutants/`, or by mutmut itself. Moved from octoflow-ai on
  2026-11-05.
- **A body moved into a file hides a function with that body moved out of it, which is then judged as new.** The
  cognitive-complexity check takes a base function as gone from its file when the file now holds its body fewer times
  than the base did (`gone` of `BasePool` in `crates/checks/src/complexity.rs`), without asking where the working tree's
  copies came from. So when `calc.py`'s `big` moves unchanged to `lib.py` and `other.py`'s `dup`, with the same body,
  moves unchanged into `calc.py`, `dup` takes `big`'s base in `calc.py` and `big` is "a new function": two unchanged
  moves fail the gate (review 01 round 7, R7-F1, a regression from the round-6 rule; deferred by the user, 2026-10-24,
  as rare: it needs two over-limit functions with one body in two of the change's files). Closes with a count that pairs
  each working copy with the base it came from, so an arrival does not make up for a departure. Moved from octoflow-ai
  on 2026-11-05.
- **A Python expression nested thousands deep can overflow the gate's stack.** `flow::flow`
  (`crates/lang-python/src/flow.rs`) calls itself at each construct that nests flow, so a chain of thousands of nested
  conditional expressions or lambdas, which tree-sitter parses without recursing, ends the gate with a stack overflow
  rather than a finding; plain nesting, runs of boolean operators and `elif` chains are walked with a worklist. Python's
  own parser refuses to parse such a file. Found with gate-standalone/15 (2026-11-10). Closes with the walk on a
  worklist throughout, or a depth past which the file is `not-scored`.
- **The gate's copies still hold other linked configuration as links.** `own_pyproject`
  (`crates/gate/src/surviving_mutants/python.rs`) makes only mutmut's copy's `pyproject.toml` a file. As cross-review 14
  noted (round 4, 2026-11-10, not recorded as a finding): "the other files `pytest::inifile` looks for (pytest.toml,
  pytest.ini, tox.ini, setup.cfg; `pytest.rs:182`) are still copied as the tree's links, so one that is a relative link
  out of the tree is taken for no configuration in mutmut's copy, as F16 was for pyproject.toml; and flaky-tests' and
  passes-at-base's copies still hold a linked pyproject.toml as the link." And `own_pyproject` "reads what the tree's
  link names with `std::fs::read`, whole and whatever it is (a FIFO, a device)". Not seen in a project. Closes with
  every copy the Python checks make holding the configuration files pytest reads as regular files, read as the rules'
  own file is.
- **The release tarball's README points into a `docs/` it does not ship.** As cross-review 78 put it (F1,
  2026-12-09): "ci/package.sh:24 and :36 ship README.md without docs/, so `src="docs/logo.svg"` in the tarball's README
  points at a file that isn't there. The README's existing relative docs/ links (README.md:89, :126, :151) break in the
  tarball the same way, but the logo is the first thing a reader of the unpacked README sees." Closes with the
  tarball shipping what the README links to, or the README linking to it on GitHub; either changes what a release
  ships, so it raises the version.
- **A linter learns where it runs from a flag.** As cross-review 17 put it (R1-6): "Five entries and a test carry
  `apart: false` so that pymarkdown can take a second path in `run`": `Kind::Lines`'s `apart`
  (`crates/gate/src/linters.rs`). Closes with the linter's command saying where it runs, should a second linter need
  to run apart; with one, a flag documented at its field is the smaller design.
- **A Go test's error thrown away as `v, _ := f()` or `_ = f()` is not seen.** `discard` in
  `crates/lang-go/src/testing.rs` reports `_ = err` alone, an identifier named as an error: left out on purpose, since
  a parser knows no types and both forms are common for values that are no error (`v, _ := m[k]`). Found with
  go-support/01 (2026-11-11). Closes only with the types, which the gate does not read.
- **A dot-imported testify package's calls are not assertions.** `Imports::of` in `crates/lang-go/src/testing.rs`
  skips an import named `.` or `_`, so with `import . "github.com/stretchr/testify/assert"` a test's
  `Equal(t, 3, Add(1, 2))` is no assertion, and removing it or changing its 3 beside the code is not seen. Rare, and
  linters warn against dot imports. As cross-review 22 put it (F9), go-support/01 (2026-11-11). Closes with a
  dot-imported testify package's exported functions, called unqualified, read as its assertions, `New` excepted.
- **`NEWEST_RELEASE` is raised by hand with each Go release.** A release tag in a test file's `//go:build` counts as set
  only up to `NEWEST_RELEASE` in `crates/lang-go/src/constraint.rs`, `go1.27`, so a test file naming a later release's
  tag is a failing `skip` rather than a `platform-only` finding to weigh. Go 1.28's release candidates already set
  `go1.28`, so the constant wants raising, in a `patch` release, once the first of them ships, and so on for each
  release. The user's choice in go-support/01 (2026-11-11), over reading the tag set from the go tool on `PATH`, which
  would make the finding depend on the machine. Closes only if that choice is revisited.
- **A Go package that does not compile is listed without the compiler's words.** gotestsum's report holds only
  `FAIL <package> [build failed]` for it, under the test case `TestMain`, which `junit_outcomes`
  (`crates/gate/src/junit.rs`) takes as the detail; the compiler's lines go to the command's standard output, which
  `run_test_command` (`crates/gate/src/test_commands.rs`) passes to stderr unread. Narrowed from failing-test-detail/02
  (2026-11-13), whose Done when asked for the compiler's first lines. Closes with the gate keeping a `[[test]]`
  command's output and giving a build-failed case the lines that name the package's files, or by deciding the
  command's log in the build is enough.
- **A configuration or manifest whose stat fails is passed over as if it were not there, outside the formatters.**
  Cross-review 81 R1-2: "The same `Path::is_file` lookup still passes over a configuration or manifest whose stat
  fails other than for not-found at `crates/gate/src/golangci.rs:138` (nearest golangci config, the same shape as
  `rustfmt_config`), and in the `project_dir` predicates at `surviving_mutants/rust.rs:130`,
  `surviving_mutants/go.rs:143`, `passes_at_base/rust.rs:336`, `changed_cases.rs:233`, `:277`, `coverage.rs:471`,
  `config_edits.rs:56` and `sources.rs:738`. … Failure: a `.golangci.yml` that is a symlink loop is passed over and
  the config one up, or none, decides golangci-lint's rules, with no failed condition." Ticket todo/54 fixed it for
  rustfmt alone (`file_at` in `crates/gate/src/formatters.rs`). Closes with each of those lookups telling a file that
  is not there from one whose stat fails, and the check that uses it making the second a failed condition, as
  `formatters::run` does.
