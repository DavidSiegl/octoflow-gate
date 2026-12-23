#!/usr/bin/env bash
# Build the release of HEAD into <dir>, made if missing, and print the tarballs' paths, one per line, x86_64's first:
#
#   <dir>/octoflow-gate-<version>.tar.gz                  the release for Linux x86_64
#   <dir>/octoflow-gate-<version>.tar.gz.sha256           its sha256, as `sha256sum -c` reads it in <dir>
#   <dir>/octoflow-gate-<version>-aarch64.tar.gz          the release for Linux aarch64
#   <dir>/octoflow-gate-<version>-aarch64.tar.gz.sha256   its sha256
#
# as docs/usage.md's "Running the gate in a project" lists them. The two hold the same members, alike but for `gate`.
#
# Each tarball holds, at its top: `gate`; `golden/`, which is tests/golden; and, where they lie in the repository,
# README.md, the licenses, `schema/`, and every file README.md and the shipped docs link to (`shipped` below), so that
# the unpacked README shows its logo and its links lead to the docs of the version shipped. docs/ goes only in part:
# its agents/, adr/ and releases/ are this repository's, and no shipped file links to them.
#
# <version> is that of HEAD's crates/gate/Cargo.toml, the gate's own. Every file, and the source the gate is built
# from, comes from HEAD's commit, never the working tree, so the tarballs are the commit's whatever the checkout holds
# besides. Members are sorted, owned by root, dated with HEAD's commit time, and readable by all, writable by the owner
# alone. Exits non-zero, the failing tool saying why, when the gate does not build, HEAD lacks a file or its version
# cannot be read.
#
# The gate is built for x86_64-unknown-linux-musl and aarch64-unknown-linux-musl, statically linked (a static-pie and
# a static ELF), so that it runs on any Linux of that machine whatever its libc. The build needs those rustup targets,
# a C compiler for the tree-sitter grammars that compiles against musl's headers, and a linker for aarch64, as the
# Jenkins agent's environment gives them (Homelab jenkins/Dockerfile.agent):
#
#   CC_x86_64_unknown_linux_musl=clang
#   CFLAGS_x86_64_unknown_linux_musl="--target=x86_64-linux-musl -nostdlibinc -isystem /usr/include/x86_64-linux-musl"
#   CC_aarch64_unknown_linux_musl=clang
#   CFLAGS_aarch64_unknown_linux_musl="--target=aarch64-linux-musl -nostdlibinc -isystem /usr/include/aarch64-linux-musl"
#   CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_LINKER=rust-lld
#
# with Debian's clang, musl-dev and musl-dev:arm64. Without them the build fails or, worse, compiles the C against
# glibc's headers.
#
# Jenkins's Package stage runs it on every build, and `cargo xtask smoke-release` then checks each tarball before the
# Release stage publishes them.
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
shipped=(README.md LICENSE-APACHE LICENSE-MIT schema docs/logo.svg docs/usage.md docs/quality-gate.md
    docs/agent-loop.md docs/port-differences.md scripts/gate-stop-hook.sh ci/fetch-gate.sh ci/image/Containerfile)
git archive HEAD "${shipped[@]}" | tar -x -C "$stage"
git archive HEAD tests/golden Cargo.toml Cargo.lock crates xtask | tar -x -C "$src"
# cargo names the package as <source>#gate@<version>, or <source>#<version> where the source's last part is its name.
id=$(cargo pkgid --locked --manifest-path "$src/Cargo.toml" --package gate)
version=${id##*[#@]}

# Each target with the suffix its tarball's name takes after the version.
targets=(x86_64-unknown-linux-musl aarch64-unknown-linux-musl)
suffixes=("" -aarch64)
# crates/gate of the workspace, which holds xtask as a member and so needs its manifest. One build for both targets,
# so that they share what is built for the host, the build scripts and proc macros.
cargo build --release --locked --manifest-path "$src/Cargo.toml" --package gate "${targets[@]/#/--target=}" \
    --target-dir "$src/target"
mv "$src/tests/golden" "$stage/golden"

mtime=$(git log -1 --format=%ct)
for i in "${!targets[@]}"; do
    name=octoflow-gate-$version${suffixes[i]}.tar.gz
    cp "$src/target/${targets[i]}/release/gate" "$stage/gate"
    # The top's members in byte order, as --sort=name orders those below them, whatever the locale.
    (export LC_ALL=C && cd "$stage" &&
        tar --sort=name --owner=0 --group=0 --numeric-owner --mode=u+rw,go-w,a+rX --mtime="@$mtime" -cf - -- *) |
        gzip -n >"$dir/$name"
    (cd "$dir" && sha256sum "$name" >"$name.sha256")
    echo "$dir/$name"
done
