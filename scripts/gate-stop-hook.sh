#!/bin/sh
# A Stop hook for a coding agent: judge the working tree with `gate` when the agent wants to stop, and send it back to
# work, with the quality file as the reason, while the change fails. docs/agent-loop.md says how to install it in Claude
# Code, how another agent's hook uses it, and how long a run takes.
#
#   gate-stop-hook.sh BRANCH [gate's options]
#
# BRANCH is the branch, or any revision, that the work is to be merged into, such as origin/main. The change is what the
# working tree holds since it left BRANCH, their merge base, so what BRANCH got since is not taken for the agent's work.
# The options are the gate's, but for --base, --out and --json, which the script gives it.
#
# Run it in the repository to judge, with `gate` and what the gate needs on PATH. Standard input is a JSON object,
# as Claude Code gives a Stop hook, of which it reads three fields, all optional:
#
#   session_id         whose blocks are counted; every caller without one shares a count
#   stop_hook_active   false: the agent stops for the first time since its user's last prompt, so the count starts anew
#   background_tasks   what still runs for the agent; with a subagent or workflow among it, which may be midway through
#                      an edit and whose end wakes the agent, the stop is neither judged nor counted
#
# Its answer is on standard output, with exit status 0 whatever the verdict:
#
#   nothing                                  the change passes (GATE: OK): the agent may stop
#   {"decision": "block", "reason": TEXT}    it fails (GATE: ERROR): the agent must go on; TEXT is the quality file
#   {"systemMessage": TEXT}                  the agent may stop, but no verdict passed the change; TEXT tells the user
#                                            why: the change still fails after max_blocks blocks, could not be judged,
#                                            or waits for background work
#
# It never blocks for a change it could not judge, since the agent may be unable to mend why. The last run's quality.md,
# quality.json and gate.log (what the gate and the tests printed) are in gate-stop-hook/<session_id>/ of the
# repository's git directory, where the gate does not judge them, until a run passes.
set -u

# How often one count may block. An agent that cannot fix a finding would otherwise never stop: Claude Code's own cap on
# continued stops starts anew at each tool call.
max_blocks=3

# Prints standard input as a JSON string, in quotes. A control character that is no line break becomes a space, since
# JSON takes none unescaped. In the C locale, so that no tool rejects bytes that are not UTF-8.
json_string() {
    printf '"'
    LC_ALL=C tr '\000-\011\013-\037' '[ *]' | LC_ALL=C sed 's/[\\"]/\\&/g' | LC_ALL=C awk '{ printf "%s\\n", $0 }'
    printf '"'
}

# Lets the agent stop, telling the user $1.
let_stop() {
    printf '{"systemMessage": %s}\n' "$(printf 'gate-stop-hook.sh: %s\n' "$1" | json_string)"
    exit 0
}

# Read without a JSON parser, which not every machine has. A field's name inside a string, as an agent's last message
# may hold it, does not match: JSON escapes the quotes around it.
input=$(cat)
session=$(printf '%s' "$input" | grep -o '"session_id"[[:space:]]*:[[:space:]]*"[^"]*"' | head -n 1 | cut -d '"' -f 4)
# The id names a directory, so it keeps only what cannot lead out of its parent.
session=$(printf '%s' "${session:-none}" | LC_ALL=C tr -c 'A-Za-z0-9-' '_')

command -v gate >/dev/null || let_stop "gate is not on PATH, so the change was not judged"
git_dir=$(git rev-parse --absolute-git-dir) ||
    let_stop "$PWD is not in a git repository, so there is no change to judge"
base=$(git merge-base HEAD "${1-}") ||
    let_stop "HEAD and '${1-}', the branch given, have no merge base, so the change was not judged"
shift

state=$git_dir/gate-stop-hook/$session
blocks_file=$state/blocks
mkdir -p "$state" || let_stop "cannot make $state, so the change was not judged"
if printf '%s' "$input" | grep -q '"stop_hook_active"[[:space:]]*:[[:space:]]*false'; then
    rm -f "$blocks_file" || let_stop "cannot remove $blocks_file, so the change was not judged"
fi

# Not every task: a shell, such as a development server, may run as long as the session, which would then never be
# judged.
if printf '%s' "$input" | grep -Eq '"type"[[:space:]]*:[[:space:]]*"(subagent|workflow)"'; then
    let_stop "a subagent or workflow is still at work, so the change is judged when the agent next stops"
fi

# A report an earlier run left must not pass for this one's.
report=$state/quality.md
rm -f "$report" "$state/quality.json" || let_stop "cannot remove $report, so the change was not judged"
gate --base "$base" "$@" --out "$report" </dev/null >"$state/gate.log" 2>&1
status=$?
if [ "$status" -eq 0 ]; then
    rm -rf "$state" || let_stop "GATE: OK, but $state cannot be removed"
    exit 0
fi
# Status 1 without a report is not the gate's verdict.
if [ "$status" -ne 1 ] || [ ! -s "$report" ]; then
    let_stop "gate could not judge the change (exit status $status): $(tail -n 5 "$state/gate.log")"
fi

blocks=0
if [ -e "$blocks_file" ]; then
    blocks=$(cat "$blocks_file") || let_stop "GATE: ERROR, but $blocks_file cannot be read; see $report"
fi
[ "$blocks" -lt "$max_blocks" ] ||
    let_stop "still GATE: ERROR after the agent was sent back $max_blocks times; see $report"
# Counted before the block, since a block that is not counted could be given without end.
echo $((blocks + 1)) >"$blocks_file" || let_stop "GATE: ERROR, but $blocks_file cannot be written; see $report"
printf '{"decision": "block", "reason": %s}\n' "$(json_string <"$report")"
