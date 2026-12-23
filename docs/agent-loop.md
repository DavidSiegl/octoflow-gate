# Running the gate in a coding agent's loop

[scripts/gate-stop-hook.sh](../scripts/gate-stop-hook.sh) runs the gate each time a coding agent wants to stop. While
the change fails, it sends the agent back to work with the quality file as the reason. It is written as a
[Claude Code Stop hook](https://code.claude.com/docs/en/hooks), and [another agent's hook](#from-another-agents-hook)
can call it too.

## Installing it in Claude Code

Each release's tarball holds the script beside `gate`. Unpack it as [Using
octoflow-gate](usage.md#running-the-gate-in-a-project) says, then put both on `PATH`:

```bash
install -m 755 "$gate/gate" "$gate/scripts/gate-stop-hook.sh" ~/.local/bin/
```

The machine also needs [the tools the gate runs](usage.md#what-it-needs-on-the-machine). Then add the hook to the
project's `.claude/settings.json`:

```json
{
  "hooks": {
    "Stop": [
      {
        "hooks": [
          {
            "type": "command",
            "command": "gate-stop-hook.sh origin/main --mutation-budget 120",
            "timeout": 1200
          }
        ]
      }
    ]
  }
}
```

The first argument is the branch the work is to be merged into. The hook judges what the working tree changed since it
left that branch, so commits the branch got since are not taken for the agent's work. Any of the gate's options but
`--base`, `--out` and `--json` may follow.

In a uv project, use this command, so that the gate finds the project's Python tools:

```text
uv run gate-stop-hook.sh origin/main --mutation-budget 120 || exit 1
```

Keep the `|| exit 1`. When uv cannot start the script, as with a `pyproject.toml` it cannot read, it exits 2, which
Claude Code takes for a block, and the script's limit on blocks would not apply. Exit status 1 lets the agent stop.

### Which repository it judges

Claude Code runs the hook in the agent's current directory, and the hook judges the repository around it. An agent that
changed into a submodule, or into another repository inside the project, is judged there: the hook does not see the
project's own change, and says nothing of it. Where a project holds such repositories, put `cd "$CLAUDE_PROJECT_DIR" &&`
before the command and `|| exit 1` after it, with the quotes escaped in the JSON: some shells exit 2 when `cd` fails.
That variable names the directory the session started in, so with it the hook does not follow an agent that enters a
worktree during the session.

## What the agent and you see

| The gate | The hook |
|---|---|
| `GATE: OK` | lets the agent stop and prints nothing |
| `GATE: ERROR` | blocks the stop, with the quality file as the reason |
| `GATE: ERROR` again after 3 blocks | lets the agent stop, and tells you that the change still fails and where the report is |
| could not judge the change, or `gate` is not on `PATH` | lets the agent stop, and tells you why |
| not run, since a subagent or workflow still works in the background | lets the agent wait, tells you so, and counts no block |

The agent's background work may be midway through an edit, so the hook leaves the judgement to the stop after it ends.
Other background tasks, such as a development server, do not put it off.

The hook blocks a session at most 3 times until a run passes, so an agent that cannot fix a finding still stops. Only a
run that passes starts the count anew. Your next prompt does not, since the hook cannot tell it from the end of a
background task, which also sets the agent to work again. Until then, the hook still runs the gate at each stop and tells
you that the change fails. To have it block again before that, delete the session's directory named below.

Claude Code's own cap, 8 continued stops in a row, does not bound this, since its count starts anew at each tool call. To
allow another number of blocks, edit `max_blocks` in your copy of the script.

The last run that did not pass leaves `quality.md`, `quality.json` and `gate.log`, which holds what the gate and the
tests printed, in `gate-stop-hook/<session id>/` of the repository's git directory. The gate does not judge files there,
and a run that passes deletes them.

## How long a run takes, and bounding it

The hook runs the gate at every stop, also after a turn that only answered a question. A run takes as long as the
project's tests, then the linters, then the checks that run tests again. Three budgets bound the slowest of those
checks:

| Option | `gate.toml`, under `[budgets]` | Default, in seconds | Bounds |
|---|---|---|---|
| `--mutation-budget` | `mutation` | 600 | trying mutants of the functions the change edits |
| `--base-run-budget` | `base-run` | 120 | running the changed tests without the change |
| `--test-reach-budget` | `test-reach` | 120 | finding which code the changed tests run |

With the defaults, those checks alone can take 14 minutes. A check that reaches its budget lists what it left undone as a
finding to weigh, which does not fail the gate, so lower budgets in the loop cost only findings that a CI run with the
full budgets still gives. Pass them as options in the hook's command, as above, and leave `gate.toml` to CI.

The budgets do not bound the tests, the linters or the flaky-tests check. To see where a run's time went, run
`gate --base $(git merge-base HEAD origin/main) --out /tmp/quality.md` once and read `timings` in `/tmp/quality.json`.

Set the hook's `timeout`, in seconds, above the tests' time, the linters' time and the budgets together. Claude Code
cancels a hook that outlasts its timeout, 600 seconds by default, and the agent then stops without a verdict.

## From another agent's hook

The script reads a JSON object on standard input and answers with one on standard output. From the input it reads two
fields, both optional:

- `session_id` says whose blocks are counted. Callers that give none share one count.
- `background_tasks` lists what still runs for the agent. The hook does not judge while an entry's `type` is `subagent`
  or `workflow`.

It exits 0 whatever the verdict. The answer is empty when the change passes. It is `{"decision": "block", "reason": …}`
when the agent must go on, and `{"systemMessage": …}` when the agent may stop without a passing verdict. An agent whose
hooks answer in another form needs a wrapper that translates, such as this one for an agent that reads exit status 2 as
a block and standard error as the reason. The wrapper needs `jq`; the script does not.

```bash
#!/bin/sh
# Run in the repository to judge; $AGENT_SESSION stands for the session id the agent gives a hook.
answer=$(printf '{"session_id": "%s"}' "$AGENT_SESSION" | gate-stop-hook.sh origin/main)
printf '%s' "$answer" | jq -r '.reason // .systemMessage // empty' >&2
[ "$(printf '%s' "$answer" | jq -r '.decision // empty')" != block ] || exit 2
```
