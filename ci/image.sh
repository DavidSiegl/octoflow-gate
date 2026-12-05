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

# curl_config NAME LINE: write LINE, a line of curl's config format (curl(1), -K) holding a credential, to
# $registry/NAME and print that path, for `curl -K`. A credential on curl's command line would be readable by every
# process on the host in /proc/<pid>/cmdline until curl masks it, and a header never is; $registry is mode 700.
# Written by printf, a builtin, so the credential is in no argv on the way either.
curl_config() {
    printf '%s\n' "$2" >"$registry/$1"
    echo "$registry/$1"
}

# The revision label of the image the tag names, or nothing when the tag does not exist; fails on any other answer
# from the registry. The digest it names goes to $registry/digest.
pushed_revision() {
    local token
    token=$(curl -fsS -K "$(curl_config login.curl "user = \"$REGISTRY_USER:$REGISTRY_TOKEN\"")" \
            "https://ghcr.io/token?scope=repository:$repository:pull" |
        python3 -c 'import json, sys; print(json.load(sys.stdin)["token"])')
    local bearer
    bearer=$(curl_config bearer.curl "header = \"Authorization: Bearer $token\"")
    local status
    # An index or manifest list among the types asked for, so that a tag naming one is found rather than read as absent.
    status=$(curl -sS -o "$registry/manifest" -w '%{http_code}' -K "$bearer" \
        -H 'Accept: application/vnd.oci.image.manifest.v1+json, application/vnd.docker.distribution.manifest.v2+json' \
        -H 'Accept: application/vnd.oci.image.index.v1+json' \
        -H 'Accept: application/vnd.docker.distribution.manifest.list.v2+json' \
        "https://ghcr.io/v2/$repository/manifests/v$version")
    case $status in
    404) return 0 ;;
    200) ;;
    *) echo "image.sh: ghcr.io answered $status for $tag: $(cat "$registry/manifest")" >&2; return 1 ;;
    esac
    # The digest of the manifest is that of its bytes as served, which a pin names.
    echo "sha256:$(sha256sum <"$registry/manifest" | cut -d' ' -f1)" >"$registry/digest"
    local config
    config=$(python3 -c 'import json, sys
manifest = json.load(open(sys.argv[1]))
if "config" not in manifest:
    sys.exit(f"image.sh: {sys.argv[2]} names an index, which no build here pushes: delete that package version on "
             "GitHub, or raise the version")
print(manifest["config"]["digest"])' "$registry/manifest" "$tag")
    curl -fsSL -K "$bearer" "https://ghcr.io/v2/$repository/blobs/$config" |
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
