#!/bin/sh
# Download the octoflow-gate release that <pin> names from its GitHub release, as the tarball for this machine,
# check it against the pinned sha256, and unpack it into <dir>, made if missing: <dir>/gate and the rest
# docs/usage.md's "Running the gate in a project" lists, and print the release's version. `uname -m` picks the
# tarball: x86_64 gets octoflow-gate-<version>.tar.gz, aarch64 octoflow-gate-<version>-aarch64.tar.gz. Exits 0 when
# <dir> holds the release; exits non-zero, saying why on standard error, when <pin> cannot be read or has no
# `<version> <sha256>` line, the machine is neither, the download fails, or the tarball does not match the sha256 (as
# the other machine's tarball does not), in which case nothing is unpacked. What <dir> held before is overwritten where
# the release has the same file and otherwise left in place.
#
#   ci/fetch-gate.sh <pin> <dir>
#
# <pin> is a file like ci/gate.pin: lines starting with # are comments, and the first other line is the release's
# version and the sha256 of its tarball for the machine. scripts/gate fetches the release that judges this repo's
# changes with it, by the steps README.md's "Running the gate in a project" gives a project. Needs curl, sha256sum, tar
# and uname.
set -eu

[ $# -eq 2 ] || { echo "usage: fetch-gate.sh <pin> <dir>" >&2; exit 2; }
pin=$1
dir=$2

[ -r "$pin" ] || { echo "fetch-gate.sh: cannot read the pin $pin" >&2; exit 1; }
line=$(grep -v '^#' "$pin" | head -n 1)
version=${line%% *}
sha256=${line#* }
# The version goes into the download URL, so it may hold only what a version does.
case $version in '' | *[!0-9A-Za-z.+-]*) version= ;; esac
case $sha256 in *[!0-9a-f]*) sha256= ;; esac
if [ -z "$version" ] || [ ${#sha256} -ne 64 ]; then
    echo "fetch-gate.sh: $pin's first line '$line' is not '<version> <sha256>'" >&2
    exit 1
fi

machine=$(uname -m)
# missing: why a download of the machine's tarball can fail besides the network or a version never released.
missing=
case $machine in
x86_64) asset=octoflow-gate-$version.tar.gz ;;
aarch64)
    asset=octoflow-gate-$version-aarch64.tar.gz
    missing="; releases before 0.30.0 have no aarch64 tarball, and the x86_64 one, for emulation, is fetched by hand"
    missing="$missing (docs/usage.md, \"Running the gate in a project\")"
    ;;
*)
    echo "fetch-gate.sh: octoflow-gate releases no gate for the machine $machine; build it from source" \
        "(README.md, \"Running the gate in a project\")" >&2
    exit 1
    ;;
esac

tarball=$(mktemp)
trap 'rm -f "$tarball"' EXIT
url=https://github.com/DavidSiegl/octoflow-gate/releases/download/v$version/$asset
curl -fsSL -o "$tarball" "$url" || { echo "fetch-gate.sh: cannot download $url$missing" >&2; exit 1; }
echo "$sha256  $tarball" | sha256sum -c --quiet - || {
    echo "fetch-gate.sh: $url does not match the sha256 $pin pins" >&2
    exit 1
}
mkdir -p "$dir"
tar -xzf "$tarball" -C "$dir"
echo "$version"
