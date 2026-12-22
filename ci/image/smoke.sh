#!/usr/bin/env bash
# The release image's smoke check, run inside it as stage smoke of the Containerfile:
#
#   smoke.sh VERSION PASSED
#
# Passes when `gate --version` names VERSION, the test and mutation tools the gate runs, cargo-machete and osv-scanner
# are on PATH, and the gate judges a fixture project as a project runs it in the image, under `uv run`, which puts the
# project's mypy on PATH: a change of Python, a shell script, Markdown, a GitHub workflow, a Rust crate and a Go module,
# each clean, must come out GATE: OK. A linter the image lacks is a failed condition naming it, and so fails the check;
# a missing test or mutation tool would only be a warning, and the fixture's one test command runs none of them, nor
# does the fixture turn on the advisories or licenses check, which run osv-scanner, hence the PATH check. The crate
# depends on a path crate of the fixture that its code uses, which cargo-machete judges offline, and quality.json must
# hold no declared-dependencies finding but the `not-run` on pyproject.toml: a cargo-machete that fails, or whose
# report the gate cannot read, is only a `not-run` warning, which GATE: OK does not catch. The one on pyproject.toml
# is deptry's, which the fixture's Python lacks, so smoke never runs the image's deptry (issue #265). Then it
# writes PASSED, an empty file; otherwise it exits non-zero, saying what does not hold on standard error, with the
# quality file when the gate wrote one.
set -euo pipefail

[ $# -eq 2 ] || { echo "usage: smoke.sh VERSION PASSED" >&2; exit 2; }
version=$1 passed=$2

said=$(gate --version)
[ "$said" = "gate $version" ] || { echo "smoke.sh: gate --version said '$said', not 'gate $version'" >&2; exit 1; }
for tool in cargo-nextest cargo-llvm-cov cargo-mutants cargo-machete gotestsum gremlins osv-scanner; do
    command -v "$tool" >/dev/null || { echo "smoke.sh: $tool is not on PATH" >&2; exit 1; }
done
rustup component list --installed | grep -q '^llvm-tools' || { echo "smoke.sh: rustup has no llvm-tools" >&2; exit 1; }

project=$(mktemp -d)
cd "$project"
git init --quiet --initial-branch=main
git config user.name smoke
git config user.email smoke@localhost

# The base: the gate's settings, with one test command, which writes a JUnit report of one passing test, and the
# project's Python environment, with the mypy the gate runs and the files it checks: with a pyproject.toml, mypy takes
# them from its [tool.mypy] files alone.
cat >gate.toml <<'EOF'
[[test]]
name = "smoke"
command = ["sh", "-c", """
echo '<testsuites><testsuite><testcase classname="smoke" name="test_ok"/></testsuite></testsuites>' > junit.xml"""]
junit = ["junit.xml"]
EOF
cat >pyproject.toml <<'EOF'
[project]
name = "smoke"
version = "0"
requires-python = ">=3.14"

[dependency-groups]
dev = ["mypy==2.4.0"]

[tool.uv]
package = false
# mypy and its dependencies as PyPI had them then, whose files it never changes: the fixture keeps no uv.lock.
exclude-newer = "2026-12-01T00:00:00Z"

[tool.mypy]
files = ["app.py"]
EOF
printf '%s\n' junit.xml 'quality*' .venv target uv.lock >.gitignore
git add .
git commit --quiet -m base
base=$(git rev-parse HEAD)

# The change: one clean file or project in each language the gate lints.
cat >app.py <<'EOF'
"""Adds."""


def add(a: int, b: int) -> int:
    """Return the sum of a and b."""
    return a + b
EOF
cat >run.sh <<'EOF'
#!/bin/sh
echo "run"
EOF
chmod +x run.sh
cat >NOTES.md <<'EOF'
# Notes

The fixture project of the release image's smoke check.
EOF
mkdir -p .github/workflows
cat >.github/workflows/ci.yml <<'EOF'
name: ci
on: push
jobs:
  build:
    runs-on: ubuntu-latest
    steps:
      - run: echo build
EOF
cat >Cargo.toml <<'EOF'
[package]
name = "smoke"
version = "0.1.0"
edition = "2021"

[dependencies]
sum = { path = "sum" }
EOF
mkdir -p src sum/src
cat >src/lib.rs <<'EOF'
//! Adds.

/// The sum of `a` and `b`.
pub fn add(a: u32, b: u32) -> u32 {
    sum::of(a, b)
}
EOF
cat >sum/Cargo.toml <<'EOF'
[package]
name = "sum"
version = "0.1.0"
edition = "2021"
EOF
cat >sum/src/lib.rs <<'EOF'
//! Sums.

/// The sum of `a` and `b`.
pub fn of(a: u32, b: u32) -> u32 {
    a + b
}
EOF
cat >go.mod <<'EOF'
module example.com/smoke

go 1.27
EOF
cat >add.go <<'EOF'
// Package smoke adds.
package smoke

// Add returns the sum of a and b.
func Add(a, b int) int {
	return a + b
}
EOF
git add .

status=0
uv run --quiet gate --base "$base" --out quality.md || status=$?
if [ "$status" -ne 0 ]; then
    echo "smoke.sh: the fixture project was judged with exit status $status, not 0 for GATE: OK" >&2
    [ ! -f quality.md ] || cat quality.md >&2
    exit 1
fi
# Each declared-dependencies finding of quality.json, a line of its own, but the `not-run` on pyproject.toml, which
# the fixture's Python, lacking deptry, always draws; an `unused` or `undeclared` there is printed too.
found=$(python3 -I -c '
import json, sys
with open(sys.argv[1], encoding="utf-8") as f:
    report = json.load(f)
for finding in report["findings"]:
    if finding["check"] != "declared-dependencies":
        continue
    if finding["path"] == "pyproject.toml" and finding["rule"] == "declared-dependencies not-run":
        continue
    place = finding["path"] or "the change as a whole"
    print(f"{place}: {finding["rule"]}: {finding["message"]}")
' quality.json) || { echo "smoke.sh: quality.json could not be read" >&2; exit 1; }
if [ -n "$found" ]; then
    echo "smoke.sh: the fixture project came out GATE: OK, but quality.json holds a declared-dependencies finding:" >&2
    echo "$found" >&2
    cat quality.md >&2
    exit 1
fi
: >"$passed"
