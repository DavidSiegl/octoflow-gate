#!/bin/sh
# Put the pinned releases below into <dir> and exit 0; exit non-zero, saying why on standard error, when one cannot be
# downloaded or its archive does not match its pinned sha256. A tool <dir> already holds from the same pinned archive
# is kept, not downloaded again; one from another pin is replaced. scripts/gate runs it, with .tools/bin, which it then
# puts first on PATH, when one of them is not on PATH, as on the Jenkins agent, whose image does not provide them; the
# Jenkinsfile's Package stage runs it with the same directory, for the gitleaks its smoke check's gate runs:
#
# - cargo-llvm-cov and cargo-nextest, with which the gate's cargo-nextest command (gate.toml) runs the workspace's
#   tests and measures their coverage, and which the gate's passes-at-base check runs a change's Rust tests with.
#   cargo-llvm-cov also needs rustup's llvm-tools component, which the agent image provides.
# - cargo-mutants, with which the gate's surviving-mutants check mutation-tests the Rust a change edits. The tests of
#   those two checks fail, rather than skip, without them.
# - osv-scanner, with which the gate's advisories check matches a change's packages against OSV's database, and its
#   licenses check looks their licenses up at deps.dev. This repository's gate.toml leaves both off, but the advisories
#   check's tests fail, rather than skip, without it.
# - cargo-machete, with which the gate's declared-dependencies check finds the dependencies a change adds to a crate
#   that its code never uses. Its tests fail, rather than skip, without it.
# - gitleaks, a linter the gate runs over every file, which it fails without, as do its tests.
#
# Go's tools are not among them: the agent image provides go, gotestsum, golangci-lint and gremlins on PATH, as it
# provides rustup's components, and the tests of the gate's Go linter, Go coverage and Go mutants fail, rather than
# skip, without them.
#
# Each is pinned to the sha256 of its linux x86_64 archive as its release publishes it: gitleaks's in
# gitleaks_<version>_checksums.txt, cargo-nextest's and cargo-machete's in the .sha256 file beside the archive,
# osv-scanner's, a bare executable rather than an archive, in osv-scanner_SHA256SUMS, and cargo-llvm-cov's and
# cargo-mutants' as the asset's digest on its GitHub release page, as neither publishes a checksums file. The musl
# builds of cargo-llvm-cov, cargo-nextest and cargo-machete are static, as gitleaks's and osv-scanner's, built by Go,
# are, so they run whatever C library the agent image has; cargo-mutants releases only a glibc build for linux x86_64.
set -eu

[ $# -eq 1 ] || { echo "usage: install-tools.sh <dir>" >&2; exit 2; }
dir=$1

archive=$(mktemp)
trap 'rm -f "$archive"' EXIT

# fetch_tool NAME VERSION URL SHA256 [MEMBER]: download the .tar.gz at URL, check it against SHA256, and extract the
# executable NAME into $dir, unless $dir/NAME.sha256 says it came from that archive already. MEMBER is its path in the
# archive, NAME at the archive's top level when not given. A URL that does not end in .tar.gz is the executable itself,
# which goes into $dir as NAME.
fetch_tool() {
    if [ -x "$dir/$1" ] && [ "$(cat "$dir/$1.sha256" 2>/dev/null)" = "$4" ]; then
        return 0
    fi
    curl -fsSL -o "$archive" "$3"
    echo "$4  $archive" | sha256sum -c --quiet - || {
        echo "install-tools.sh: the $1 $2 archive does not match its pinned sha256" >&2
        exit 1
    }
    case $3 in
        *.tar.gz)
            member=${5:-$1}
            tar -xzf "$archive" -C "$dir" --strip-components="$(printf %s "$member" | tr -cd / | wc -c)" "$member"
            ;;
        *) install -m 755 "$archive" "$dir/$1" ;;
    esac
    echo "$4" > "$dir/$1.sha256"
}

mkdir -p "$dir"

version=0.9.1
release=https://github.com/taiki-e/cargo-llvm-cov/releases/download/v$version
fetch_tool cargo-llvm-cov "$version" "$release/cargo-llvm-cov-x86_64-unknown-linux-musl.tar.gz" \
    3fca950394a3c49457657c158b1619cec8dfd2647ae5b48746734c0ab969a522
"$dir/cargo-llvm-cov" llvm-cov --version

version=0.9.148
release=https://github.com/nextest-rs/nextest/releases/download/cargo-nextest-$version
fetch_tool cargo-nextest "$version" "$release/cargo-nextest-$version-x86_64-unknown-linux-musl.tar.gz" \
    bf92cb81450872d960ffa13857a83084d557ec0cdc141663d263bb23ef756f97
"$dir/cargo-nextest" nextest --version

version=27.1.0
fetch_tool cargo-mutants "$version" \
    "https://github.com/sourcefrog/cargo-mutants/releases/download/v$version/cargo-mutants-x86_64-unknown-linux-gnu.tar.gz" \
    dfe6dc37d0342c891d2829b5a695aa57c2d0edecef7e7d0399a30cc6e206411e
"$dir/cargo-mutants" mutants --version

version=2.7.1
fetch_tool osv-scanner "$version" \
    "https://github.com/google/osv-scanner/releases/download/v$version/osv-scanner_linux_amd64" \
    fb7dab19a8bd9bbe5c3189f09d4b7ee1820c9553a23bac202648a56efd2f6ee8
"$dir/osv-scanner" --version

version=0.10.1
fetch_tool cargo-machete "$version" \
    "https://github.com/bnjbvr/cargo-machete/releases/download/v$version/cargo-machete-v$version-x86_64-unknown-linux-musl.tar.gz" \
    785d381985140ffa172246d82089adeb7f2eb9c774d961c48f77a4494023afb5 \
    "cargo-machete-v$version-x86_64-unknown-linux-musl/cargo-machete"
"$dir/cargo-machete" --version

version=8.30.1
fetch_tool gitleaks "$version" \
    "https://github.com/gitleaks/gitleaks/releases/download/v$version/gitleaks_${version}_linux_x64.tar.gz" \
    551f6fc83ea457d62a0d98237cbad105af8d557003051f41f3e7ca7b3f2470eb
"$dir/gitleaks" version
