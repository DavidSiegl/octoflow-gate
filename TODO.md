# TODO

What is known to be open in the gate (`crates/`), its scripts and its CI, and why. A fixed entry is deleted; git history
keeps what was done. An entry that a fix only narrows is rewritten to say what is left.

Work ready to be picked up is not here but in this repository's GitHub issues, which hold what this file said of it.

## Planned features

None.

## Open issues

- **A shellcheck `disable` that a `${{ }}` expression joins from two lines of a workflow's script is not listed as a
  suppression.** actionlint 1.7.12 writes `_` over an expression, a line end inside it included, before shellcheck reads
  the script, so `# shellcheck source=${{ github.sha` on one line and `}} disable=SC2086` on the next silence the
  finding. `script_suppressions` (`crates/gate/src/suppressions.rs`) reads the script as YAML decodes it, the two lines
  apart (seen in todo/107, 2026-12-23). Closes with each expression of a script overwritten the same way before its
  lines are searched.
- **A workflow actionlint parses and the gate's YAML parser does not is searched for suppressions line by line.** So a
  `disable` that YAML escapes or folds is missed there. `run_scripts` (`crates/gate/src/workflow_scripts.rs`) reads with
  granit-parser 3.1.1, which refuses some YAML that actionlint 1.7.12's go-yaml takes: a comment right after a block's
  `|` (`run: |#c`) or a quoted scalar, and a plain scalar ending in `:` inside `{ }` (`{run: a:}`), among 3,167 written
  and mutated samples compared in todo/107 (2026-12-23). Closes with a parser that takes them, or with a changed
  workflow the gate cannot parse named in the quality file.
- **A `disable=<word>` that is not shellcheck's is shown beside one that is, where YAML joins them on one line.**
  `directive` (`crates/gate/src/suppressions.rs`) keeps every `disable=<word>` of the joined line, so a folded
  `# curl --disable=hunter2 x` above `# shellcheck disable=SC2086` is listed as
  `# shellcheck disable=hunter2 disable=SC2086`, though docs/quality-gate.md says the codes alone are shown, since the
  other lines may hold a secret (review 152, 2026-12-23). Closes with only the `disable=` after the word `shellcheck`
  kept.
- **A shellcheck `disable` that a change brings about while it mends a workflow that did not parse can go unlisted.** Of
  a base that does not parse, `script_suppressions` (`crates/gate/src/suppressions.rs`) takes an older line that shows a
  `disable` as having written every script line it writes now. So a change that mends such a workflow and adds
  `- run: *s`, an alias of a script that holds a `disable`, lists nothing, nor does one that also removes the blank line
  between `# shellcheck disable=SC1090` and `disable=SC2086` in a folded script; with a base that parses, both are
  listed (review 152, 2026-12-23). Closes with each such line of a base that does not parse counted once, or all of the
  mended workflow's listed.
- **`//nomutant:all` keeps a Go function from being mutated, and neither surviving-mutants nor suppressions reports it**
  (`SYNTAXES`, `crates/gate/src/suppressions.rs`). As cross-review 129 put it (R1-3, 2026-12-22): "with `return a * 2
  //nomutant:all` in the added function, 0.9.2 prints its mutant as SKIPPED and exits 0. The gate gives no
  surviving-mutants and no suppressions finding, and quality.json's counts are all 0 with a null score. The Go pattern
  in suppressions.rs matches `nolint` and `lint:ignore` alone". 0.8.0 takes the directive too, 0.6.0 does not. Closes
  with the Go pattern matching gremlins' `//nomutant:` directives, as Rust's matches `#[mutants::skip]`.
- **A Python test that ran is `unreported` when its cases' names open with more than its path in the tree** (issue #276,
  todo/114). As cross-review 127 put it (2026-12-22), "a changed Python test that ran and passed fails the gate as
  `unreported` when pytest's classnames open with more than the tree's path" (F1): under `--junit-prefix=unit`, as
  `unit.tests.test_new`, or a rootdir above the tree, as `r.tests.test_new`. So it does "under a `--junit-prefix` with a
  rootdir below the tree's top" (F8) and "when the prefix is named as the file" (F9), and slow-tests, which finds no
  case of such a test, "skips a slow test that two reports name with different prefixes" (F11). `python_cases`
  (`crates/gate/src/changed_cases.rs`) takes a case for a test only where the test's own path ends with the case's name.
  It holds for a `[[test]]` command marked `pytest = true` and for a `--tests` report whose suite is `pytest`. Closes
  with the gate told the prefix, or with a report none of whose cases leads to a file of the tree left unjudged, with a
  warning; inferring the prefix from the names was tried twice and let tests that never ran pass.
- **slow-tests can blame an inherited Python test for the time of a test in a submodule that it does not see.** As
  cross-review 158 put it (F8, 2026-12-24), "the submodule listing is `--cached --recurse-submodules -- *.py`. It leaves
  out a symlink to a directory, whose name is not `*.py`, so `collectable` never meets it, and any file the submodule
  does not track". So with a `TestMemory` at the tree's top that only inherits a contract class's test, the case
  `vendor.suite.test_memory.TestMemory.test_get` of a `vendor/suite` that links to `vendor/impl`, or that of an
  untracked `vendor/made/test_memory.py`, is taken for the inherited test's. It is a warning, and docs/quality-gate.md
  ("Slow tests") names it; the user left it open on 2026-12-24. Closes with `unjudged_python_files`
  (`crates/gate/src/git.rs`) listing each submodule as the tree itself is listed, its symlinks and its untracked and
  ignored files included.
- **An unstaged directory in a tracked file's place, below a directory a symlink leads to, keeps inherited Python tests
  from slow-tests.** With `suite` a link to `impl`, and `impl/data`, which git tracks as a file, replaced in the working
  tree by a directory `impl/data/` that holds an `a.py`, git still lists `impl/data`, and `collectable`
  (`crates/gate/src/python_tree.rs`) takes the directory for a repository git does not enter. So no inherited test of
  the tree is judged, and the warning on a slow one is lost (review 158, round 4, 2026-12-24). No checkout of a commit
  is in that state, so a CI does not meet it. Closes with `collectable` asking whether the directory holds a `.git`.
- **golangci-lint findings only in files git ignores fail the gate as output it cannot read.** golangci-lint lints
  every Go file of a module, an ignored one included, and `lint_module` (`crates/gate/src/golangci.rs`) keeps findings
  in judged files alone, so it is left with none and says golangci-lint "reported findings, but none the gate could
  read". It fails closed, on code the change may not have touched. Closes with an issue in a file that is not judged
  told apart (`JudgedFiles::leaves_out`, `crates/gate/src/tool.rs`) from one the gate cannot read.
- **A line of a linter's output the gate cannot read is dropped when another finding was read.** `read_runs`
  (`crates/gate/src/linters.rs`) fails on what it cannot read only where no finding in a judged file accounts for exit
  status 1. So beside one, a finding in a file whose name holds a `:`, or in one mypy names through a link, is listed
  nowhere, and the gate passes when the finding it did read is an older one the base had. Closes with such a finding
  placed on its file, or failing the gate whatever else was read (review 131).
- **An error in an ignored file still fails the gate when mypy's message for it spans lines.** mypy prints the text of a
  `@deprecated` with its line breaks as they are. The first line is read as a finding in a file that is not judged; each
  further line that is not blank matches nothing, so `read_runs` (`crates/gate/src/linters.rs`) says mypy "reported
  findings, but none the gate could read". It fails closed, and such a line cannot be told from output that is no
  finding. Closes with mypy read from its `--output json`, a finding a line whatever its message or file name holds
  (review 131, F3).
- **doc-names reports a name by the full path of the type or module holding it, re-exported by its own name.** `pub use
  ops::Calc;` or `from .ops import Calc` binds `calc::Calc` alone (`re_exports`, `crates/lang-rust/src/docs.rs` and
  `crates/lang-python/src/docs.rs`), so after `Calc` moves to ops.rs a doc's `calc::Calc::add` is reported, though
  `Calc::add` is not and a glob of ops would keep both; so is one of a module, as `pub use ops::deeper;` or `from .
  import render`. Nor is it known whether a Rust `use` binds a type or a function, so a private `fn Calc` hides a type
  `Calc` that a glob brings from a module that has it by a `use`, and a private `struct` with braces, `enum`, `trait` or
  `type` alias of its name hides a function that a glob brings through a `use`, which Rust keeps: with ops.rs's `pub use
  super::deep::button;`, a b.rs of `pub use super::ops::*;` and `enum button { A }`, and `pub use b::*;` in lib.rs,
  `calc::button` is reported (review 141). Closes with an import of one name of a tree's module taking what that name
  holds, as a glob and a Python assignment do.
- **doc-names does not find the module some globs and assignments read, and reports the names they keep.** In Rust, a
  `pub use m::*` where only another `use` names `m`, as after `use crate::ops as m;`, or where `m` is a crate whose name
  is not its directory's (`modules_read`, `crates/lang-rust/src/docs.rs`), and the names of a module that a glob brings
  into a module a second glob then brings on, as `calc::deeper::leaf::f` where `deeper` has `leaf` by a glob
  (`TreeNames::bound`); in Python, `markdown = pkg.render.markdown` after `import pkg` alone, or after `from . import
  sub` for `sub.render.markdown` (`Imported`, `crates/lang-python/src/docs.rs`). Closes with a path followed through
  what a `use` binds and the package names of Cargo.toml, and with a package's submodules reached through its name.
- **doc-names leaves a dead name unreported where it cannot tell what a glob brings** (review 135 F2, F7). A glob of
  another Rust crate reads every crate in a directory of that name (`modules_read`, `crates/lang-rust/src/docs.rs`):
  with crates/calc and a fixture tests/fixtures/calc/src/lib.rs that has `pub fn other`, "a dead `api::other`" behind
  `pub use calc::*;` is not reported. And a Python module that imports its `__all__`, or builds it, keeps every name
  (`all_names`, `crates/lang-python/src/docs.rs`): with `from .render import __all__` and `def helper` in
  `pkg/__init__.py`, "`app.helper` is among the re-exports, though Python brings only `html`". Closes, the first, by the
  path or the workspace member Cargo.toml gives the dependency; the second, by reading the `__all__` of the module it is
  imported from.
- **The Stop hook takes upstream's changes for the agent's while a merge is not committed** (the `git merge-base` in
  `scripts/gate-stop-hook.sh`). As cross-review 139 put it (2026-12-23): "with a merge of the base branch not yet
  committed, the merge base is still the old fork point, so upstream's changes are judged as the agent's. Reproduced:
  `git merge --no-commit main` gives a block for `f.py`, which only `main` changed; `gate --base main` passes, and so
  does the hook once the merge is committed". The blocks are bounded. Closes with the base taken from `MERGE_HEAD` too
  while a merge is under way, or with such a stop left unjudged.
- **The Stop hook judges while a teammate may be midway through an edit** (the `background_tasks` check in
  `scripts/gate-stop-hook.sh`). As cross-review 139 put it (2026-12-23): "the hook documentation also lists `teammate`
  as a type of background task; a teammate midway through an edit is judged. Not run; whether an idle teammate stays
  listed is unknown". If one does, waiting for it would leave the session unjudged. Closes with a live session that
  shows what an idle teammate's entry says, and then `teammate` waited for or the limit named in docs/agent-loop.md.
- **doc-names takes an import of a package kept elsewhere than the tree's top or `src` for a library's, and reports the
  name it keeps.** An absolute Python import is looked up from those two directories alone (`ROOTS`,
  `crates/lang-python/src/imports.rs`), so with the package in services/api/pkg, `from pkg.render import markdown` in
  its report.py does not keep `report.markdown` alive, where `from .render import markdown` does; dependency-cycles and
  import-layers miss the same imports. So does it with an absolute import of a module of the tree's own package that has
  no `.py` file, a compiled or generated one, as `from pkg._native import markdown`, though `import pkg._native as
  markdown` counts; and with one of a script's sibling, as `from render import markdown` in tools/report.py beside
  tools/render.py, which works when the script is run (review 141 F4). Closes, the first, with the roots read from the
  project's settings, or taken from the directories that hold a top-level package; the second, with an import whose
  package the tree has counted whatever the module; the third, with a script's own directory among the roots.
- **In doc-names a Rust item that a `cfg` other than `test` may leave out hides what a glob brings by its name**
  (`TreeNames::add_item`, `crates/lang-rust/src/docs.rs`). With `pub use ops::*;` beside `#[cfg(windows)] mod deeper;`,
  a doc's `calc::deeper::far` is reported though ops.rs's `pub mod deeper` has it in every other build. Closes with an
  item under any `cfg` hiding nothing.
- **A Rust fn that calls what a `use` in its body names as the fn counts as recursive, and so does one that holds an
  `impl` whose method of its name calls itself.** `fn used(n: u8) { use std::convert::identity as used; used(n) }`
  scores a recursion point: `FlowWalk` (`crates/lang-rust/src/syntax.rs`) reads no `use`, so the call goes to the file's
  fn of the name. In `impl S { fn run(&self) { struct L; impl L { fn run(&self) { self.run() } } } }` the inner call
  scores its own point and one for `S::run`, since `calls` (`crates/lang-rust/src/lib.rs`) reads the `self` and `Self` of the held `impl` as the outer fn's (both seen with the
  gate on 2026-12-23, todo/106). Closes with the `use`'s path followed to the file's fn or left out, and with the
  `self` and `Self` calls of a held `impl` or `trait` left out of the outer fn's.
- **A `use` in an inner block that brings the file's fn back over a local loses the recursion point** (review 151 F3,
  todo/106). As the reviewer put it (2026-12-23), "`fn step(n: u8) { let step = n - 1; { use self::step; step(n - 1) }
  }` scores 0 at the head, 1 at the base: the block's `use` hides the outer `let`, but the walk finds the `let` and
  leaves the call out". So does a glob, `use self::*`. `FlowWalk` (`crates/lang-rust/src/syntax.rs`) reads no `use`:
  hiding a local by every name one brings was tried and dropped, since `use std::mem;` hides no parameter `mem`, a
  module being no value (review 151 F5). Closes with a `use`'s path followed to the file's fn, and only then hiding the
  local.
- **The quality file's count of the other open issues gives a reason that is no longer the whole one**
  (`issues_section`, `crates/gate/src/report.rs`). It says they "are not on lines this change added, so they are not
  listed", but a finding on an older line is listed when the base did not have it, so one report can list such a finding
  and say this of the rest (todo/112). Closes with the sentence saying that the base had them too, or could not be
  compared, and the golden files regenerated.
- **expected-value-changed reports a value that did not change where several assertions of a test move at once.**
  `changed_literals` (`crates/checks/src/integrity.rs`) first pairs the assertions in order, and `changed_out_of_order`
  then pairs those left over whatever their order. With `g() == 1`, `f() == 1`, `h() == 1`, `f() == 2` reordered to
  `f() == 1`, `g() == 1`, `f() == 2`, `h() == 1`, no value edited, it reports `f() == 1` as become `f() == 2` and the
  reverse; before todo/101 it reported the first alone. One assertion moved past one of another shape is no finding, as
  docs/quality-gate.md says. By the same pairing, a sequence both raised and moved is reported in part: `f() == 1`,
  `f() == 2` made `f() == 2`, `f() == 3` and moved to the front is one finding, 1 to 3 (review 150, round 2,
  2026-12-23). Closes with each assertion that is the same on both sides paired first, where that costs no edited
  sequence its findings.
- **A file that is not Python, Rust or Go and that git diffs as binary has no added lines, so a suppression added to it
  or an edit to a golden file is not listed.** The gate diffs source files as text whatever `.gitattributes` says
  (`change_diff`, `crates/gate/src/diff.rs`), but not a Markdown, shell, workflow or golden file marked `-diff` or
  `binary`. So `added_suppressions` (`crates/gate/src/suppressions.rs`) misses a `gitleaks:allow` added there and a
  `# shellcheck disable` added to a shell script or to a workflow that does not parse as YAML; one in a `run:` of a
  workflow that parses is listed, as those are compared with the base's. A linter's finding on such a line counts as one
  off the added lines, and a golden file edited with the code gives no `expected-value-changed` (`changed_golden_files`,
  `crates/gate/src/parser_checks.rs`; review 145, S3). Closes with the files the linters and suppressions read by line,
  and golden files, diffed with `--text` too (`names_source`, `crates/gate/src/languages.rs`).
- **A rename to `.go` that brings a line only staticcheck reads into effect is listed nowhere.** As cross-review 149 put
  it (F4, 2026-12-23), `Sources::added_or_brought_into_effect` (`crates/gate/src/sources.rs`) "offers an unadded line
  only where the gate itself takes the file for generated, so a line that only staticcheck reads is not offered": with
  `// Created by cgo - DO NOT EDIT`, or a `// Code generated by x. DO NOT EDIT.` below the `package` clause, in a
  `h.go.txt` the change renames to `h/h.go`, staticcheck reports nothing on the file and the suppressions do not say so.
  The gate's own checks still judge it. Closes with those lines of a file that was no Go source at the base offered too.
- **A Go package named exactly `pytest` whose every test was skipped is taken for pytest's in go-junit-report's
  report.** `is_a_package_s` (`crates/gate/src/junit.rs`) tells such a package's suite from pytest's, both of which name
  their host, by a case that has the suite's name as its classname and was neither skipped nor an error, and this one
  has none. So where a `--tests` report also holds other packages of the module, a changed test of it that a helper
  skipped, by a `t.Skip` of its own, fails the gate as `unreported`; one whose own body calls `t.Skip` is given the
  warning `skipped`, as it should be. Where the report holds no other package, the module goes unjudged, with nothing
  said. A `[[test]]` command is not affected. Judging by the case, one of the classname `pytest` alone being of an
  unknown writer, would close it, but was decided against: a pytest report under `--junit-prefix=pytest` that holds only
  modules skipped whole would then judge no Python test, without a word. Closes with a mark that tells go-junit-report's
  suites from pytest's (review 136, F4).
- **On a host whose architecture Go has no name for, a Rust test that never ran is only a warning.** As cross-review 153
  put it (R1-2, 2026-12-23), `Platform::here` (`crates/model/src/platform.rs`) "is None when the architecture is
  unmapped, even where the operating system is known, and then every Rust platform `cfg` turns its test off", so a
  `#[cfg(target_os = "linux")]` test in a target that is never built is `skipped` where it should be `unreported`. Left
  are m68k, csky, hexagon, loongarch32 and the MIPS r6 ones, for none of which the gate is released; a command's
  `platform` key gets past it. Closes with a platform that can hold an operating system alone.
- **A crate whose only reported cases are root functions named as Go tests is not judged when a `[[test]]` command wrote
  the report, though nextest's suites name their runner.** As cross-review 153 put it (R3-1, 2026-12-23),
  `run_test_command` (`crates/gate/src/test_commands.rs`) "gives every case `Writer::Command`, over the
  `Writer::Nextest` that `junit_outcomes` read from the suites", so the writer checks in `changed_cases` and
  `rust_cases` (`crates/gate/src/changed_cases.rs`) help `--tests` reports alone. A crate `calc` whose command's one
  case is `calc.BenchmarkAdd` or `calc.TestAdd` gets no never-ran finding for a new test no report lists; and a Go
  module `calc` is judged by that report, its new `TestNew` `unreported` though no command ran a Go test. Rust warns
  about such names, and one ordinary case has the crate judged. Closes with the runner the suites name kept beside the
  command's platform.
- **A failing Go benchmark's second case still lends its platform to a crate of the module's name.** As cross-review 153
  put it (R3-2, 2026-12-23), "Go names a benchmark with `-<GOMAXPROCS>` on its `--- FAIL` line once it fails after its
  first run", so gotestsum reports `calc.BenchmarkBad-10` beside `calc.BenchmarkBad`, and `go_test_case_package`
  (`crates/gate/src/changed_cases.rs`), which takes letters, digits and `_` only, takes it for no Go case. A Rust test
  under a `#[cfg]` of that command's platform is then `unreported` where it should be `skipped`: one more error in a run
  the failing benchmark fails anyway. Closes with `-` and digits allowed at the end of a `Benchmark` name.
- **No test shows the gate comparing with the base beside a link into the Nix store that holds Python.** As cross-review
  154 put it (F3, 2026-12-23): "A1's Nix case is covered only by a unit test of `installed` on links that dangle on a
  host without Nix, and a dangling link was no doubt before the change either"
  (`a_link_into_the_nix_store_is_installed_and_one_elsewhere_is_not`, `crates/gate/src/linters_at_base.rs`). The
  reviewer saw the comparison made in a run with a directory bound at `/nix/store` by `bwrap`. Closes with a test in
  `crates/gate/tests/linters_at_base.rs` that does the same, once the builds have bubblewrap or a store.
- **Under a relative `TMPDIR` the changed Rust tests are not judged at the base.** With `TMPDIR=tmp`, passes-at-base gives
  a `not-run` finding, cargo-nextest saying "failed to parse nextest config at `tmp/gate-<pid>-2/scratch/nextest.toml`":
  the check hands it paths relative to the gate's own directory, and it runs in the copy (seen in todo/104, 2026-12-23;
  the gate before it did the same). `in_copy` (`crates/gate/src/copies.rs`) makes the copy's directory in
  `std::env::temp_dir()` as it is given. Closes with that directory's path made absolute there, and the calls of
  `std::path::absolute` in `check_out` (`crates/gate/src/git.rs`) dropped where they then change nothing.
- **The base's files are filtered with the change's version of a tracked filter script.** With `filter.f.smudge =
  ./scripts/sm.sh`, `check_out` (`crates/gate/src/git.rs`) starts the script at the repository's top, so a change that
  edits it alters the base's copy too, and passes-at-base and linters-at-base judge contents the base never had. `git
  archive`, used before todo/104, did the same (review 156, round 2, 2026-12-23). Closes with such a filter started
  where the base's own version of its script is already written.
- **A `.gitleaks.toml` that is a link to a file is passed over, and gitleaks' default rules decide without a word.**
  `copy_file` (`crates/gate/src/gitleaks.rs`) copies regular files alone, so `scan` finds no configuration in its copy:
  an allowlist that applies as a regular file does not as a link to the same file (seen in todo/96, 2026-12-24). A
  `.gitleaksignore` that is a link is left out by the same line (by reading). Closes with the bytes such a link leads to
  copied for both, or a failed condition that names the link.
- **clippy and cargo pass over a configuration whose stat fails, and the gate does not say so.** With `clippy.toml`,
  `.cargo/config.toml` or `rust-toolchain.toml` a link to itself, `cargo clippy` (clippy 0.1.99) exits 0 with nothing
  said, on its defaults (seen in todo/96, 2026-12-24); the change that makes such a link is only noted as an edited
  configuration. cargo-mutants passes over such a `.cargo/mutants.toml` the same way (review 160, round 2), which brings
  back mutants it excluded and hides none. The lookup is the tools' own. Closes with a failed condition from
  `crates/gate/src/clippy.rs` for a judged file of `CLIPPY_CONFIG_NAMES` that `paths::file_at` cannot stat, and a
  finding to weigh of surviving-mutants for cargo-mutants' file.
- **A gremlins configuration outside the tree takes the module's place, and the gate does not see it.** gremlins 0.9.2
  reads the first `.gremlins.<ext>` it finds in `/etc/gremlins`, `$XDG_CONFIG_HOME/gremlins/gremlins` (else under
  `~/.config`) and `~/.gremlins`, and only then the module's (`defaultConfigPaths`, its
  `internal/configuration/configuration.go`; by reading, in todo/96, 2026-12-24). An `exclude-files` there hides changed
  functions with no finding, as `configuration` (`crates/gate/src/surviving_mutants/go.rs`) looks in the module alone.
  Closes with gremlins run with a `HOME` and `XDG_CONFIG_HOME` that hold none, which leaves `/etc/gremlins`.
- **actionlint's comparison with the base is still turned off by two links that hide nothing the base had.** A tracked
  link among actionlint's own files (`.github/workflows/r.yml`) that dangles at the base and that the change re-points:
  `InCopy::reading` (`crates/gate/src/linters_at_base.rs`) counts a file the linter takes as lacked whenever the copy
  has none, whatever the working tree has where the base's link leads. And a tracked link that dangles at the base and
  whose target the change itself adds as a tracked file: `InCopy::lacks_target` sees the target in the working tree
  alone. Both give a `linters-at-base not-run` warning, so a finding the change causes in an untouched workflow is
  counted and does not fail (seen in todo/111, 2026-12-23). Closes with the first held to `lacks_target` too, and a
  target git tracks in the working tree taken for the change's own there.
- **A re-pointed link that led through another one the change removes does not turn actionlint's comparison off.** An
  old finding on an untouched workflow then fails a change that did not cause it, here SC2119 on a `ci.yml` that sources
  `scripts/a/lib.inc`, a script git ignores at `built/a/lib.inc`, which stays in the working tree. Two shapes (review
  157, F11, 2026-12-23): the base tracks `scripts/a -> ../current/a` and `current -> built`, and the change deletes
  `current` and re-points `scripts/a` to `../built/a`; or it tracks `scripts/a -> ../shared/cur/a` and `shared/cur ->
  ../built`, and the change replaces the directory `shared` by a file and re-points `scripts/a` the same.
  `InCopy::lacks_target` (`crates/gate/src/linters_at_base.rs`) takes the link in the middle for gone, and looks for the
  old target of `scripts/a` through it. A limit by the user's decision of 2026-12-24, named in docs/quality-gate.md.
  Closes with the base's links followed at every component of the path, not at its last alone.
- **An old actionlint finding that names the tree's path fails a change when the gate is started through a link.**
  actionlint gives the absolute path of a local workflow it cannot read and of an action it cannot parse, and takes its
  directory from `PWD` where that leads there. The tools get the gate's own `PWD` (`tool_env`,
  `crates/gate/src/process.rs`), so for a gate started in a directory that is a link to the tree's top the head's
  finding names the link, and the base's, whose path `InCopy::as_checkout` (`crates/gate/src/linters_at_base.rs`) reads
  as the tree's own, does not match it (seen in todo/116, 2026-12-24). So does one on an action it cannot parse in a
  tree whose path holds an unprintable character, as a no-break space, which actionlint escapes and `go_quoted` there
  does not (review 161, F3). Closes with each tool given the `PWD` of the directory it runs in, and Go's escapes made in
  full.
- **A change that adds a use of an old broken action to a workflow that has one passes or fails by chance.** Where
  several jobs of one workflow use a local action actionlint cannot parse, or a reusable workflow it cannot read,
  actionlint 1.7.12 reports it at one job's use alone, not the same one each time. On the added line the finding fails
  the change, on the old one the base had it: with job `a` using such a `./act` and the change adding job `b` that does,
  4 of 16 runs of the gate exited 1 (review 161, R2-F1, 2026-12-24). A change that leaves the workflow alone is stable.
  Closes with a finding of these two kinds failing the change whenever it adds a use of what the finding names.
- **A change that repairs an actionlint configuration the base has broken fails on old findings of local uses.**
  actionlint exits 3 on a `.github/actionlint.yaml` or `.yml` it cannot parse, so `InCopy::as_checkout`
  (`crates/gate/src/linters_at_base.rs`) takes its run without a `.git`, which finds nothing about a local action's or
  reusable workflow's use, and such an old finding looks new (review 161, S1 and R2-F2, 2026-12-24). The gate before
  the change fails on any workflow there, as the head's actionlint cannot run either. Closes with that file kept from
  actionlint's sight in the copy, but for the run that lints it.
- **Any failure of actionlint's base run beside the `.git`, not only a broken configuration, makes old findings fail an
  unrelated change.** `InCopy::as_checkout` (`crates/gate/src/linters_at_base.rs`) takes the run without the `.git`
  whenever the one beside it fails, after a killed or timed-out actionlint too. If that second run succeeds, it counts
  as a whole comparison, though it cannot see a finding on a local `uses:`, and no `linters-at-base not-run` warning is
  given. Seen with a `ci.yml` that passes `x` to a `./act` defining only `y`, a change that adds only `notes.txt`, and a
  stub that kills actionlint where an empty `.git` stands: exit 1 on the untouched `ci.yml` (review 161, R3-F1,
  2026-12-24). By reading, a run that times out is also given its whole time limit again. No worse than the gate of
  785c284, whose one base run had no `.git`, so that such a finding failed every change. Closes with the second run
  taken only where the configuration is what failed the first, any other failure being the `not-run` warning.
- **With `TMPDIR` inside the checkout, actionlint's base run without the `.git` checks the base's workflows against the
  head's actions, and a break passes.** It happens where the run beside the `.git` fails, as on a malformed
  configuration of the base's: the copy, made in `TMPDIR`, then has no `.git` of its own, and actionlint takes the
  working tree around it for the project. Seen with a base of a malformed `.github/actionlint.yaml`, a `ci.yml` passing
  `x` to a `./act` that defines `x`, and `/tmp/` in `.gitignore`, a change that repairs the file and renames the input
  to `z`, and `TMPDIR` at `<checkout>/tmp`: exit 0 with no warning, the finding only counted, where a `TMPDIR` outside
  the checkout gives exit 1 (review 161, R3-F2, 2026-12-24). No worse than the gate of 785c284, which exits 0 there too.
  Closes with the second run made where no project lies around the copy, or with no run without the `.git` at all.
- **A change can turn actionlint's comparison with the base off by renaming to a workflow a base file that fails the
  base's run.** The base's version of the renamed file is linted with the base's workflows (`InCopy::reading`,
  `crates/gate/src/linters_at_base.rs`). Seen with a tracked link that leads to a directory at the base and to a
  workflow at the head, which actionlint cannot read, and with a `docs/a:b.yml` whose finding is the base's only one and
  cannot be placed. What the change breaks elsewhere, as an input a `./act` no longer defines, is then only counted,
  with exit 0 and the `linters-at-base not-run` warning, where the same change without the rename gives exit 1 (review
  161, audit round 3, 2026-12-24). The gate did the same before todo/116. Closes with a renamed file that fails the run
  left out of it, and its findings alone not compared.
- **shellcheck's comparison with the base does not see that a sourced script is missing from the copy.** shellcheck
  follows a file a script sources when it is given that file too, but `OtherFiles::None` (`crates/gate/src/linters.rs`)
  says it reads no other file. So where `a.sh` sources `scripts/lib.sh`, a tracked link to a script git ignores,
  `BaseRuns::unread` leaves out the findings on the link alone, and one on `a.sh` that rests on the sourced script looks
  new: a change that adds only a text file fails with SC2119 on the untouched `a.sh` (seen in todo/111, 2026-12-23).
  Closes with shellcheck's comparison turned off, as actionlint's is, when the copy lacks a script it is given.
- **Four of the gate's own unit tests fail where `CARGO_TARGET_DIR` is exported.** Three in `cargo_targets::tests`
  (`crates/gate/src/cargo_targets.rs`) and one in `passes_at_base::rust::tests`
  (`crates/gate/src/passes_at_base/rust.rs`) expect a scratch workspace's build directory to be its own `target`, and
  cargo gives them the exported one (seen under `cargo test`, 2026-12-23 and 2026-12-24). CI exports none. Closes with
  cargo's metadata run without the variable in those tests.
- **Two tests can run out of time on a busy machine.** `sigterm_ends_a_gate_whose_json_pipe_has_no_reader`
  (`crates/gate/tests/gate_cli.rs`) gives the gate 30 seconds to write its quality file, and failed at a load of about
  14 to 30 on 10 cores, where alone it took 6 to 14 seconds.
  `a_changed_test_with_a_decorator_too_deep_or_too_long_to_write_is_still_rerun` (`crates/gate/tests/python_files.rs`)
  gives each gate 300 seconds, and was once stopped at that, where alone it took 48 (reviews 129 and 151, 2026-12-22 and
  2026-12-23). Closes with both waits set by what a hung gate needs, not by a quiet machine's time.
- **misses-change credits only the first test of a Rust target with the lines of a procedural macro.** A macro runs
  while the target is compiled, which the first run does alone, and `remove_earlier_reports`
  (`crates/gate/src/misses_change/rust.rs`) deletes the profile it wrote before the next test's run. So a change that
  edits a macro and adds two tests of one target that use it has the second reported as missing the change, if it runs
  no other changed line (review 162, 2026-12-24, read from the code). Closes with the profiles a target's compilation
  wrote kept for each of its tests' runs.
- **A module could commit gremlins verdicts for the gate to reuse.** A `.gremlins.yaml` can set `unleash.cache-dir`, a
  directory of stored verdicts that gremlins takes in place of running a mutant's tests, and the gate does not pin it.
  Verdicts a change makes up there might then count its mutants as caught (review 162's audit, round 5, 2026-12-25; by
  reading, not tried). surviving-mutants never fails the gate, so it would hide a finding to weigh. Closes with a try
  of it and, if it holds, the key among `VARYING_PINS` (`crates/gate/src/surviving_mutants/go.rs`).
