// Builds main and every pull request in a Multibranch Pipeline job and runs the quality
// gate (scripts/gate) on each, failing the build on GATE: ERROR or when the gate could
// not judge; then builds and checks the release tarball, has octoflow's main drive it (octoflow), and a build of
// main releases it when its version is new (Package, Release). A build of main whose tree a pull request build already
// judged skips the gate (Judged at PR). For a pull request, Jenkins's GitHub App reports the result as the commit
// status continuous-integration/jenkins/pr-head, which auto-merge trusts only from that
// App, as does the ci-cd ruleset on main once agent-estate's init/github-rules.py has set
// it.
// docs/agents/README.md says how a pull request then merges; the agent-estate README,
// "Jenkins", says what the job and the agent need.

// Each stage's timeout in minutes, by stage name, and why it is that size. Every stage has one of its own (Judged at
// PR's on its script: see the stage), so that what one spends waiting on the node does not run out another's: one
// timeout of 120 minutes for the whole build cut off PR-172's first build in the octoflow stage, after its gate had
// passed in 74 minutes beside other builds and the stage had waited 18 for octoflow's lock. buildMinutes() is the
// whole build's.
Map stageMinutes() {
    return [
        // A sweep of the workspace (sweepKeptCargoState), which takes seconds; the bound catches a hung file system.
        'Kept state': 10,
        // GitHub API calls (Judged at PR) and a git fetch (Change), which take seconds; the bound catches a hung
        // connection.
        'Judged at PR': 10,
        'Change': 10,
        // The gate has taken 35 to 50 minutes on the node to itself (main's #63) and up to 190 beside other builds
        // and agent sessions' own test runs (PR-171's third build, 2026-12-07, which ran all 1046 tests after its
        // second was cut off at 120 with 560 run). PR-142's fourth build, cut off at 89 with half its tests run, ran at
        // cpus 2, before jenkins/agentbox0.yaml's 4 (Homelab).
        'Gate': 260,
        // Has taken 1 to 19 minutes (PR-171's third build) when it built for x86_64 alone; the aarch64 build beside it
        // (static-binaries/03) nearly doubled packaging on a dev machine, so up to about 36.
        'Package': 45,
        // Has taken 2 to 41 minutes. Its bound covers the wait for octoflow's lock as well (the stage's comment): two
        // runs that each wait behind one of octoflow's cargo steps, which have held the lock for up to 78 minutes (the
        // desktop build of octoflow's PR-855, fourth build), and then run for up to 20 minutes and 30
        // seconds (ci/octoflow-check.sh), with 40 minutes left for the clone, octoflow's tool install and a margin. A run
        // queued behind more than one holder can outlast it, and then the stage's timeout aborts the build.
        'octoflow': 240,
        // Has taken up to 18 minutes.
        'Release': 45,
    ]
}

// The timeout in minutes that stageMinutes() gives the stage called name; every stage's is read here. Fails the
// build with an error naming name when stageMinutes() has none for it, as after a renamed stage or a mistyped name,
// where a bare lookup would hand timeout a null. Call it only from a stage's options or the pipeline's environment:
// Jenkins evaluates both when a build starts, before any stage runs and whatever a stage's when says, so a lookup there
// fails every build, a pull request's included (main #74, a replay with 'Kept state' left out of stageMinutes()). One
// in the steps of a stage that only main runs would first fail after the merge.
int minutesOf(String name) {
    Map bounds = stageMinutes()
    if (!bounds.containsKey(name)) {
        error("stageMinutes() has no timeout for the stage '${name}'")
    }
    return bounds[name]
}

// The whole build's timeout in minutes: every stage's (stageMinutes()) and 15 more, so that it never ends a stage
// within its own bound. It is the only bound on the checkout and the post steps, which get whatever the stages leave of
// it: nearly all of it when they end fast.
int buildMinutes() {
    int minutes = 15
    for (int bound in stageMinutes().values()) {
        minutes += bound
    }
    return minutes
}

pipeline {
    // Builds run code agents wrote: only on agents that hold nothing an agent should not
    // have. Jenkins enforces that per node (Job Restrictions plugin), not this label.
    agent { label 'untrusted' }

    options {
        buildDiscarder(logRotator(numToKeepStr: '30'))
        timeout(time: buildMinutes(), unit: 'MINUTES')
        // One build per branch at a time, so a build's previous one has always finished.
        // The mail on a pass after a failure then compares each build with the one before
        // it (post).
        disableConcurrentBuilds()
    }

    environment {
        // The GitHub login Jenkins posts pull request statuses as, its GitHub App's "<slug>[bot]", which the agents
        // cannot post as. Empty: no build of main trusts a pull request build, and each judges itself.
        PR_STATUS_CREATOR = 'davidsiegl-jenkins[bot]'
        // The bound in minutes on Judged at PR's script, which has no stage timeout to read it in (the stage says why).
        // Read here rather than in the stage's steps so that a pull request's build evaluates it too (minutesOf).
        JUDGED_AT_PR_MINUTES = "${minutesOf('Judged at PR')}"
    }

    stages {
        // A pull request's build sweeps what its previous build kept (sweepKeptCargoState) once more before anything
        // runs cargo, since that build's cleanup can have failed partway and left the rest (review 04, S4).
        stage('Kept state') {
            when { changeRequest() }
            options { timeout(time: minutesOf('Kept state'), unit: 'MINUTES') }
            steps {
                script {
                    sweepKeptCargoState()
                }
            }
        }

        // A build of main skips Change and Gate when a pull request build already judged its tree
        // (ci/judged-at-pr.sh). Whatever stops the script from saying so, the build judges the tree itself. Package
        // still runs: Release publishes its tarball. Its bound, JUDGED_AT_PR_MINUTES, is a timeout on the script, not
        // the stage's option: a stage timeout would abort the build where a hung script must leave it to judge itself.
        stage('Judged at PR') {
            when { branch 'main' }
            steps {
                withCredentials([string(credentialsId: 'GitHub-Agents', variable: 'GH_TOKEN')]) {
                    script {
                        if (sh(returnStatus: true,
                               script: 'timeout --kill-after=30s "${JUDGED_AT_PR_MINUTES}m" ci/judged-at-pr.sh') == 0) {
                            env.JUDGED_AT_PR = 'true'
                        }
                    }
                }
            }
        }

        // The change this build judges, from GATE_BASE to HEAD; scripts/gate decides how much
        // of it to run.
        stage('Change') {
            when { expression { return env.JUDGED_AT_PR != 'true' } }
            options { timeout(time: minutesOf('Change'), unit: 'MINUTES') }
            steps {
                script {
                    def base
                    if (env.CHANGE_TARGET) {
                        // A pull request: everything since it left its target branch, read
                        // by its full ref, since a tag or branch named origin/<target> would
                        // win over the short name (gitrevisions(7)).
                        base = sh(returnStdout: true, script: '''
                            git fetch --quiet origin "+refs/heads/$CHANGE_TARGET:refs/remotes/origin/$CHANGE_TARGET"
                            git merge-base HEAD "refs/remotes/origin/$CHANGE_TARGET"
                        ''').trim()
                    } else {
                        // A branch build: since the last successful build, or the last commit when
                        // there is none or a force-push removed it, or (a root commit) since a
                        // commit of the empty tree, made here and never pushed.
                        def previous = env.GIT_PREVIOUS_SUCCESSFUL_COMMIT
                        def kept = previous && sh(returnStatus: true,
                                                  script: 'git cat-file -e "$GIT_PREVIOUS_SUCCESSFUL_COMMIT^{commit}"') == 0
                        def parent = sh(returnStatus: true, script: 'git cat-file -e "HEAD^1^{commit}"') == 0
                        base = kept ? previous : parent ? 'HEAD^1' : sh(returnStdout: true, script: '''
                            empty=$(git hash-object -w -t tree /dev/null)
                            git -c user.name=gate -c user.email=gate@localhost -c commit.gpgSign=false \\
                                commit-tree "$empty" -m empty </dev/null
                        ''').trim()
                    }
                    // The base reaches the shell as an environment variable, never as Groovy-built
                    // shell code.
                    env.GATE_BASE = base
                }
            }
        }

        stage('Gate') {
            when { expression { return env.JUDGED_AT_PR != 'true' } }
            options { timeout(time: minutesOf('Gate'), unit: 'MINUTES') }
            steps {
                script {
                    def status = sh(returnStatus: true, script: 'scripts/gate "$GATE_BASE"')
                    if (status == 1) {
                        error('GATE: ERROR - see quality.md')
                    } else if (status != 0) {
                        error("the gate could not judge the change (exit status ${status})")
                    }
                }
            }
        }

        // The release tarballs, built and checked on every build, so a pull request shows that its merge would
        // release; RELEASE_TARBALL is the x86_64 one's path and RELEASE_TARBALL_AARCH64 the aarch64 one's, in the
        // order ci/package.sh prints them, which the Release stage publishes. smoke-release runs the aarch64 gate
        // through qemu-aarch64-static, which the agent has (Homelab jenkins/Dockerfile.agent). CARGO_HOME and TMPDIR
        // as scripts/gate sets them, for the reasons its header gives: package.sh builds Rust in TMPDIR, and the
        // smoke check runs the gate and clippy there. The smoke check's gate also runs gitleaks, which the agent image
        // does not provide: install-tools.sh puts it in .tools/bin, where scripts/gate puts it too. Then the release
        // image of the x86_64 tarball, built and smoke-checked inside itself by the BuildKit daemon beside the agent
        // (ci/image.sh build), and pushed by no build but Release's.
        stage('Package') {
            options { timeout(time: minutesOf('Package'), unit: 'MINUTES') }
            environment {
                CARGO_HOME = "${env.WORKSPACE}/.cargo-home"
                TMPDIR = "${env.WORKSPACE_TMP}/tmp"
            }
            steps {
                script {
                    def tarballs = sh(returnStdout: true,
                                      script: 'mkdir -p "$TMPDIR" && ci/package.sh dist').trim().split('\n')
                    env.RELEASE_TARBALL = tarballs[0]
                    env.RELEASE_TARBALL_AARCH64 = tarballs[1]
                }
                sh '''
                    ci/install-tools.sh "$WORKSPACE/.tools/bin"
                    PATH="$WORKSPACE/.tools/bin:$PATH" cargo xtask smoke-release "$RELEASE_TARBALL"
                    PATH="$WORKSPACE/.tools/bin:$PATH" cargo xtask smoke-release "$RELEASE_TARBALL_AARCH64"
                    ci/image.sh build "$RELEASE_TARBALL"
                '''
            }
        }

        // Whether octoflow can drive the tarball Package built: octoflow's main runs its e2e scenario real_gate on it
        // (ci/octoflow-check.sh, which says what it needs; CLAUDE.md, "Releases", how a change octoflow must follow
        // first gets through). On every build, before Release, so a release octoflow cannot drive is never published.
        // CARGO_HOME and TMPDIR as Package's; the check's clone and build go under TMPDIR, which cleanup empties. The
        // check times each run itself, from when it holds octoflow's lock on the node (ci/cargo-lock.sh), so that a
        // slow check fails naming itself while a wait for another build's cargo steps fails nothing: a stage timeout
        // counted that wait, and cut off PR-146's second build after 23 minutes of it. This stage's timeout bounds
        // the wait too, so it allows for it (stageMinutes()).
        stage('octoflow') {
            options { timeout(time: minutesOf('octoflow'), unit: 'MINUTES') }
            environment {
                CARGO_HOME = "${env.WORKSPACE}/.cargo-home"
                TMPDIR = "${env.WORKSPACE_TMP}/tmp"
            }
            steps {
                sh 'ci/octoflow-check.sh "$RELEASE_TARBALL" "$TMPDIR/octoflow-check"'
            }
        }

        // A merge into main that raises the version in crates/gate/Cargo.toml releases it; any other build of main finds
        // that release already there. gh creates the tag v<version> on GitHub at the commit built, so Jenkins needs
        // no git push credentials. The release image goes first, to ghcr.io with GitHub-CR, a classic token, which
        // ghcr.io needs and GitHub-Agents is not (ci/image.sh publish), so that the release notes can name its
        // digest. GitHub-CR reaches every package of the account and sits in Jenkins' global store, so every build can
        // bind it, an exposure the owner accepted (Homelab's README, "The image builder"). The first push makes the
        // package, private: a person makes it public once, in its settings, and links it to this repository. Modelled
        // on octoflow-ai's Release stage.
        stage('Release') {
            when { branch 'main' }
            options { timeout(time: minutesOf('Release'), unit: 'MINUTES') }
            steps {
                withCredentials([string(credentialsId: 'GitHub-Agents', variable: 'GH_TOKEN'),
                                 usernamePassword(credentialsId: 'GitHub-CR', usernameVariable: 'REGISTRY_USER',
                                                  passwordVariable: 'REGISTRY_TOKEN')]) {
                    sh '''
                        # Package built and checked them in this build; a restart from this stage has none.
                        [ -f "${RELEASE_TARBALL:-}" ] && [ -f "${RELEASE_TARBALL_AARCH64:-}" ] ||
                            { echo "no release tarballs; run the whole build" >&2; exit 1; }
                        version=${RELEASE_TARBALL##*/octoflow-gate-}
                        tag="v${version%.tar.gz}"
                        if draft=$(gh release view "$tag" --json isDraft --jq .isDraft 2>&1); then
                            if [ "$draft" = false ]; then
                                echo "$tag is already released"
                                exit 0
                            fi
                            # gh release create makes a draft, uploads the assets, then publishes it; a build stopped
                            # in between leaves the draft, which only a person should publish or delete.
                            echo "$tag is a draft release, as an interrupted Release stage leaves one: publish or" \\
                                 "delete it on GitHub, then rebuild" >&2
                            exit 1
                        fi
                        # Anything but a missing release, e.g. a bad token, must fail rather than release twice.
                        case $draft in
                        *'release not found'*) ;;
                        *) echo "$draft" >&2; exit 1 ;;
                        esac
                        # gh attaches the assets to a tag that already exists, ignoring --target: such a tag must not
                        # take HEAD's tarball.
                        if tagged=$(gh api "repos/{owner}/{repo}/git/ref/tags/$tag" 2>&1); then
                            echo "the tag $tag exists without a release; it is not this build's to release" >&2
                            exit 1
                        fi
                        case $tagged in
                        *'(HTTP 404)'*) ;;
                        *) echo "$tagged" >&2; exit 1 ;;
                        esac
                        image=$(ci/image.sh publish "$RELEASE_TARBALL")
                        # A release's own words, docs/releases/v<version>.md, when there is such a file, then the
                        # image by digest, for a pin: GitHub puts them before the notes it generates from the pull
                        # requests.
                        notes=$(mktemp)
                        trap 'rm -f "$notes"' EXIT
                        [ ! -f "docs/releases/$tag.md" ] || { cat "docs/releases/$tag.md"; echo; } >"$notes"
                        printf 'The release image (README.md, "The release image"): `%s`\\n' "$image" >>"$notes"
                        gh release create "$tag" --notes-file "$notes" "$RELEASE_TARBALL" "$RELEASE_TARBALL.sha256" \\
                            "$RELEASE_TARBALL_AARCH64" "$RELEASE_TARBALL_AARCH64.sha256" \\
                            --target "$(git rev-parse HEAD)" --title "$tag" --generate-notes
                    '''
                }
            }
        }
    }

    post {
        always {
            // The release candidates too, both tarballs and their sha256s, on every build, so that octoflow's change
            // for a gate change it must follow first can be made against the x86_64 one (ci/octoflow-check.sh).
            archiveArtifacts allowEmptyArchive: true,
                             artifacts: 'quality.md, quality.json, dist/octoflow-gate-*.tar.gz*'
            // The JUnit report the gate's test command wrote (gate.toml's [[test]]), shown as the
            // build's test results and never judged: neither the build's result nor a GitHub check
            // (skipPublishingChecks) comes from it, so a failing test leaves the result to the
            // gate. None is no error.
            junit allowEmptyResults: true, skipMarkingBuildUnstable: true, skipPublishingChecks: true,
                  testResults: 'target/nextest/ci/junit.xml'
        }
        // Mail on every build that did not pass (failed, unstable or aborted), and on the first
        // passing build after one, never on a build that merely passed again.
        unsuccessful {
            emailext(
                to: 'david.siegl95@gmail.com',
                subject: "${currentBuild.currentResult}  ${env.JOB_NAME} #${env.BUILD_NUMBER}",
                body: """Did not pass - see the attached log.

Gate report, if the build reached the Gate stage: ${env.BUILD_URL}artifact/quality.md
${env.BUILD_URL}console""",
                attachLog: true,
                compressLog: true
            )
        }
        success {
            script {
                def previous = currentBuild.previousCompletedBuild
                if (previous && previous.result != 'SUCCESS') {
                    emailext(
                        to: 'david.siegl95@gmail.com',
                        subject: "RECOVERED  ${env.JOB_NAME} #${env.BUILD_NUMBER}",
                        body: "${env.BUILD_URL}"
                    )
                }
            }
        }
        // Last, whatever the steps above did, so no build leaves the workspace to the next but what a pull request
        // keeps for its own (below).
        cleanup {
            // The TMPDIR scripts/gate, Package and the octoflow stage use, which cleanWs leaves: scripts/gate empties
            // it before it runs, but a build of main judged at PR skips the gate, and the octoflow stage leaves a whole
            // octoflow clone and build there. A clear-out that fails only warns, as in scripts/gate.
            sh '''
                # Unset, the path would be /tmp itself, the agent's.
                [ -n "${WORKSPACE_TMP:-}" ] || exit 0
                tmp="$WORKSPACE_TMP/tmp"
                [ ! -e "$tmp" ] || { chmod -R u+rwX "$tmp" && rm -rf "$tmp"; } ||
                    echo "could not empty $tmp; what this build left there stays" >&2
            '''
            // A pull request's next build reuses target/ and the downloaded crates (.cargo-home/registry/cache), so the
            // Gate stage's test run compiles its dependencies only when they change; the workspace's own crates, and
            // Package's and the octoflow stage's builds (in TMPDIR, emptied above), still compile in full every time.
            // Everything else goes (sweepKeptCargoState says what of target/ and .cargo-home). What stays is the pull
            // request's alone - in its job's workspace, which Jenkins removes with the job - but it is trusted as it
            // is: a pull request's pass can rest on artifacts or crates an earlier commit of it left there, which the
            // head's tree does not show (octoflow-gate review 04, S1). Accepted by the owner on 2026-12-07, with pull
            // request and main builds sharing the agent and what they leave on it (Homelab's TODO.md, "A pull request
            // build on agentbox0 can plant what main's next build runs"). Builds of main keep nothing.
            script {
                if (env.CHANGE_ID) {
                    sh '''
                        cd "$WORKSPACE"
                        find . -mindepth 1 -maxdepth 1 -type l -exec rm -f {} +
                        find . -mindepth 1 -maxdepth 1 ! -name target ! -name .cargo-home -exec chmod -R u+rwX {} + \\
                            -exec rm -rf {} +
                    '''
                    sweepKeptCargoState()
                } else {
                    cleanWs()
                }
            }
        }
    }
}

// Leaves of target/ and .cargo-home/ in the workspace only what a pull request's next build reuses: target/ without
// the JUnit report (target/nextest), so a build that stops before its tests publishes none rather than the previous
// build's, and .cargo-home/registry/cache, the downloaded crates. Everything else under them goes, cargo's
// configuration included. A kept name stays only as a real directory: one a build swapped for a symlink would carry
// what it points to past the sweep (review 04, S2), so the symlink goes and its name with it. Write permission a build
// took away is given back before anything is removed, so a directory made read-only cannot hold its contents
// (review 04, S4). Fails the build when anything it should remove stays.
void sweepKeptCargoState() {
    sh '''
        cd "$WORKSPACE"
        for d in target .cargo-home .cargo-home/registry .cargo-home/registry/cache target/nextest; do
            if [ -L "$d" ]; then
                rm -f "$d"
            elif [ -d "$d" ]; then
                chmod u+rwx "$d"
            fi
        done
        for d in .cargo-home:registry .cargo-home/registry:cache; do
            dir=${d%:*} keep=${d#*:}
            [ ! -d "$dir" ] || {
                find "$dir" -mindepth 1 -maxdepth 1 -type l -exec rm -f {} +
                find "$dir" -mindepth 1 -maxdepth 1 ! -name "$keep" -exec chmod -R u+rwX {} + -exec rm -rf {} +
            }
        done
        [ ! -d target/nextest ] || { chmod -R u+rwX target/nextest && rm -rf target/nextest; }
    '''
}
