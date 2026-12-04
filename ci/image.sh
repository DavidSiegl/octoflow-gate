#!/usr/bin/env bash
# Build the release image of a tarball ci/package.sh built (ci/image/Containerfile says what it holds), with BuildKit:
#
#   ci/image.sh build TARBALL     build the image, which runs its smoke check (ci/image/smoke.sh) on the way, and
#                                 push nothing; exit 0 when both pass
#   ci/image.sh publish TARBALL   see that ghcr.io/davidsiegl/octoflow-gate:v<version> holds HEAD's image, pushing it,
#                                 built afresh with its smoke check, when the tag does not exist yet, and print
#                                 that image's reference by digest,
#                                 ghcr.io/davidsiegl/octoflow-gate:v<version>@sha256:<digest>
#
# <version> is the tarball's, from its name, octoflow-gate-<version>.tar.gz. The image is HEAD's: built from HEAD's
# ci/image and ci/install-tools.sh, never the working tree's, and labelled with HEAD's commit, whose time it is dated
# with. A tag that exists is never pushed again: publish prints its digest when its image's revision label names
# HEAD, as on a rebuild of a commit whose Release stage pushed it but did not finish, and fails otherwise, for a
# person to delete that image or raise the version.
#
# Needs buildctl, git, curl and python3 on PATH, and BUILDKIT_HOST naming the BuildKit daemon, as buildctl reads it
# (on the Jenkins agent, Homelab's jenkins/agentbox0.yaml sets it). publish also needs REGISTRY_USER and
# REGISTRY_TOKEN, a GitHub login and a classic token with write:packages: ghcr.io takes no fine-grained token.
# Exits 2 on bad arguments, otherwise non-zero with the failing tool's message when the image does not build, its
# smoke check fails, or the registry cannot be asked or refuses the push. The Jenkinsfile's Package stage runs build
# on every build, its Release stage publish.
set -euo pipefail
# A failure inside $(...) fails the script too.
shopt -s inherit_errexit

usage() { echo "usage: image.sh build|publish TARBALL" >&2; exit 2; }
[ $# -eq 2 ] || usage
command=$1 tarball=$2
case $command in build | publish) ;; *) usage ;; esac
[ -f "$tarball" ] || { echo "image.sh: no tarball $tarball" >&2; exit 1; }
tarball=$(realpath "$tarball")

repository=davidsiegl/octoflow-gate
version=${tarball##*/}
version=${version#octoflow-gate-}
version=${version%.tar.gz}
tag=ghcr.io/$repository:v$version

cd "$(git rev-parse --show-toplevel)"
revision=$(git rev-parse HEAD)
# The build context, which BuildKit receives whole, and publish's registry files, the login among them, apart from it.
context=$(mktemp -d)
registry=$(mktemp -d)
trap 'rm -rf "$context" "$registry"' EXIT
git archive HEAD ci/image ci/install-tools.sh | tar -x -C "$context"
mv "$context/ci/image/"* "$context/ci/install-tools.sh" "$context/"
rm -r "$context/ci"
cp "$tarball" "$context/octoflow-gate.tar.gz"

# buildctl_build ARG...: build stage image of the context, with ARGs added to buildctl's command line.
buildctl_build() {
    buildctl build --progress=plain --frontend dockerfile.v0 \
        --local context="$context" --local dockerfile="$context" --opt filename=Containerfile --opt target=image \
        --opt build-arg:GATE_VERSION="$version" --opt build-arg:REVISION="$revision" \
        --opt build-arg:SOURCE_DATE_EPOCH="$(git log -1 --format=%ct)" "$@"
}

if [ "$command" = build ]; then
    buildctl_build
    exit 0
fi

: "${REGISTRY_USER:?publish needs REGISTRY_USER}" "${REGISTRY_TOKEN:?publish needs REGISTRY_TOKEN}"

# The revision label of the image the tag names, or nothing when the tag does not exist; fails on any other answer
# from the registry. The digest it names goes to $registry/digest.
pushed_revision() {
    local token
    token=$(curl -fsS -u "$REGISTRY_USER:$REGISTRY_TOKEN" \
            "https://ghcr.io/token?scope=repository:$repository:pull" |
        python3 -c 'import json, sys; print(json.load(sys.stdin)["token"])')
    local status
    status=$(curl -sS -o "$registry/manifest" -D "$registry/headers" -w '%{http_code}' \
        -H "Authorization: Bearer $token" -H 'Accept: application/vnd.oci.image.manifest.v1+json, application/vnd.docker.distribution.manifest.v2+json' \
        "https://ghcr.io/v2/$repository/manifests/v$version")
    case $status in
    404) return 0 ;;
    200) ;;
    *) echo "image.sh: ghcr.io answered $status for $tag: $(cat "$registry/manifest")" >&2; return 1 ;;
    esac
    tr -d '\r' <"$registry/headers" | awk 'tolower($1) == "docker-content-digest:" { print $2 }' >"$registry/digest"
    local config
    config=$(python3 -c 'import json, sys; print(json.load(open(sys.argv[1]))["config"]["digest"])' \
        "$registry/manifest")
    curl -fsSL -H "Authorization: Bearer $token" "https://ghcr.io/v2/$repository/blobs/$config" |
        python3 -c 'import json, sys
print(json.load(sys.stdin)["config"].get("Labels", {}).get("org.opencontainers.image.revision", "(none)"))'
}

pushed=$(pushed_revision)
if [ -z "$pushed" ]; then
    # The login goes to a configuration of this run's own, which buildctl reads the way docker does.
    export DOCKER_CONFIG=$registry/docker
    mkdir -m 700 "$DOCKER_CONFIG"
    printf '{"auths": {"ghcr.io": {"auth": "%s"}}}\n' \
        "$(printf '%s:%s' "$REGISTRY_USER" "$REGISTRY_TOKEN" | base64 -w0)" >"$DOCKER_CONFIG/config.json"
    # From nothing the daemon has cached: every build on the agent can write that cache, and what it holds would
    # otherwise go out as the release's image (Homelab's README, "The image builder").
    buildctl_build --no-cache --output "type=image,name=$tag,push=true,oci-mediatypes=true" \
        --metadata-file "$registry/metadata.json" >&2
    python3 -c 'import json, sys; print(json.load(open(sys.argv[1]))["containerimage.digest"])' \
        "$registry/metadata.json" >"$registry/digest"
elif [ "$pushed" != "$revision" ]; then
    echo "image.sh: $tag already holds the image of $pushed, not of HEAD ($revision): delete that package version" \
         "on GitHub, or raise the version" >&2
    exit 1
fi
echo "$tag@$(cat "$registry/digest")"
