#!/usr/bin/env bash
# Build the release of HEAD into <dir>, made if missing, and print the tarball's path:
#
#   <dir>/octoflow-gate-<version>.tar.gz          the release, as README.md's "Running the gate in a project" lists it
#   <dir>/octoflow-gate-<version>.tar.gz.sha256   its sha256, as `sha256sum -c` reads it in <dir>
#
# The tarball holds, at its top: `gate`; `golden/`, which is tests/golden; and, where they lie in the repository,
# README.md, the licenses, `schema/`, and every file README.md and the shipped docs link to (`shipped` below), so that
# the unpacked README shows its logo and its links lead to the docs of the version shipped. docs/ goes only in part:
# its agents/, adr/ and releases/ are this repository's, and no shipped file links to them.
#
# <version> is that of HEAD's crates/gate/Cargo.toml, the gate's own. Every file, and the source the gate is built
# from, comes from HEAD's commit, never the working tree, so a tarball is the commit's whatever the checkout holds
# besides. Members are sorted, owned by root, dated with HEAD's commit time, and readable by all, writable by the owner
# alone. Exits non-zero, the failing tool saying why, when the gate does not build, HEAD lacks a file or its version
# cannot be read.
#
# The gate is built for x86_64-unknown-linux-musl, statically linked (a static-pie ELF), so that it runs on any x86_64
# Linux whatever its libc. The build needs that rustup target, and a C compiler for the tree-sitter grammars that
# compiles against musl's headers, as the Jenkins agent's environment gives it (Homelab jenkins/Dockerfile.agent):
#
#   CC_x86_64_unknown_linux_musl=clang
#   CFLAGS_x86_64_unknown_linux_musl="--target=x86_64-linux-musl -nostdlibinc -isystem /usr/include/x86_64-linux-musl"
#
# with Debian's clang and musl-dev. Without them the build fails or, worse, compiles the C against glibc's headers.
# Jenkins's Package stage runs it on every build, and `cargo xtask smoke-release` then checks the tarball before the
# Release stage publishes it.
set -euo pipefail

[ $# -eq 1 ] || { echo "usage: package.sh <dir>" >&2; exit 2; }
mkdir -p "$1"
dir=$(cd "$1" && pwd)

cd "$(git rev-parse --show-toplevel)"
src=$(mktemp -d)
stage=$(mktemp -d)
trap 'rm -rf "$src" "$stage"' EXIT
# Every relative link and image of these must name a file of the tarball, or `cargo xtask smoke-release` fails the
# build.
shipped=(README.md LICENSE-APACHE LICENSE-MIT schema docs/logo.svg docs/quality-gate.md docs/port-differences.md
    ci/fetch-gate.sh ci/image/Containerfile)
git archive HEAD "${shipped[@]}" | tar -x -C "$stage"
git archive HEAD tests/golden Cargo.toml Cargo.lock crates xtask | tar -x -C "$src"
# cargo names the package as <source>#gate@<version>, or <source>#<version> where the source's last part is its name.
id=$(cargo pkgid --locked --manifest-path "$src/Cargo.toml" --package gate)
version=${id##*[#@]}
name=octoflow-gate-$version.tar.gz

target=x86_64-unknown-linux-musl
# crates/gate of the workspace, which holds xtask as a member and so needs its manifest.
cargo build --release --locked --manifest-path "$src/Cargo.toml" --package gate --target "$target" \
    --target-dir "$src/target"
mv "$src/target/$target/release/gate" "$stage/"
mv "$src/tests/golden" "$stage/golden"

mtime=$(git log -1 --format=%ct)
# The top's members in byte order, as --sort=name orders those below them, whatever the locale.
(export LC_ALL=C && cd "$stage" &&
    tar --sort=name --owner=0 --group=0 --numeric-owner --mode=u+rw,go-w,a+rX --mtime="@$mtime" -cf - -- *) |
    gzip -n >"$dir/$name"
(cd "$dir" && sha256sum "$name" >"$name.sha256")
echo "$dir/$name"
