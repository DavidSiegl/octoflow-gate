//! scripts/gate-stop-hook.sh, the Stop hook a release ships for coding agents (docs/agent-loop.md), run on a fixture
//! project with this build's gate and the input Claude Code gives it.

use std::io::Write;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use common::{hold_under_load, Repo, NO_PYTHON_LINTERS};
use serde_json::{json, Value};

mod common;

/// A Python function of cognitive complexity 21 (1 + 2 + ... + 6), over the limit of 15, which fails the gate.
const TANGLED: &[u8] = b"def tangled(a):
    if a > 0:
        if a > 1:
            if a > 2:
                if a > 3:
                    if a > 4:
                        if a > 5:
                            return 1
    return 0
";

/// A Python project whose base the gate passes.
fn project() -> Repo {
    Repo::with(&[NO_PYTHON_LINTERS, ("f.py", b"x = 1\n")])
}

/// A Stop hook's input from Claude Code, in the session `session`; `continued` when the agent stops again after a
/// block, false at its first stop since the user's prompt.
fn stop(session: &str, continued: bool) -> String {
    json!({
        "session_id": session,
        "transcript_path": "/tmp/transcript.jsonl",
        "cwd": "/tmp",
        "permission_mode": "default",
        "hook_event_name": "Stop",
        "stop_hook_active": continued,
        "last_assistant_message": "Done.",
    })
    .to_string()
}

/// [`stop`] in the session `s` after a block, with a background task of the type `kind` still running.
fn waiting_for(kind: &str) -> String {
    let mut input: Value = serde_json::from_str(&stop("s", true)).unwrap();
    input["background_tasks"] = json!([{"id": "1", "type": kind, "status": "running", "description": "d"}]);
    input.to_string()
}

/// What the hook, run in `repo` as `gate-stop-hook.sh base` with `input` and the environment's PATH `path`,
/// answers: the JSON it prints, null when it prints nothing. Panics when it exits other than 0, whose output Claude
/// Code would not read as an answer.
fn answer_on(path: &str, repo: &Repo, base: &str, input: &str) -> Value {
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/gate-stop-hook.sh");
    let mut hook = Command::new("/bin/sh");
    hook.arg(script).arg(base).current_dir(&repo.repo).env("PATH", path).env_remove("NEXTEST_PROFILE");
    hold_under_load(&mut hook);
    let mut hook = hook.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    hook.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
    let done = hook.wait_with_output().unwrap();
    assert_eq!(done.status.code(), Some(0), "{}", String::from_utf8_lossy(&done.stderr));
    match done.stdout.as_slice() {
        [] => Value::Null,
        printed => serde_json::from_slice(printed).unwrap(),
    }
}

/// [`answer_on`] the host's PATH behind `bin`, the directory that holds the gate to run.
fn answer(bin: &Path, repo: &Repo, base: &str, input: &str) -> Value {
    answer_on(&format!("{}:{}", bin.display(), std::env::var("PATH").unwrap()), repo, base, input)
}

/// A directory outside `repo` that holds this build's gate as `gate`.
fn this_gate(repo: &Repo) -> PathBuf {
    let bin = repo.outside.join("this-gate");
    std::fs::create_dir_all(&bin).unwrap();
    symlink(env!("CARGO_BIN_EXE_gate"), bin.join("gate")).unwrap();
    bin
}

/// A directory outside `repo` that holds a stub `gate` that fails every change, for [`assert_blocks`] to find its
/// report's finding: a test of many stops would take over a minute with the real one.
fn failing_gate(repo: &Repo) -> PathBuf {
    let write_report =
        "while [ \"$1\" != --out ]; do shift; done\nprintf 'GATE: ERROR\\n\\n`tangled`\\n' >\"$2\"\nexit 1";
    repo.stub("gate", write_report)
}

/// Passes when `answer` blocks the stop with a failing quality file as the reason.
fn assert_blocks(answer: &Value) {
    assert_eq!(answer["decision"], "block", "{answer}");
    let reason = answer["reason"].as_str().unwrap();
    assert!(reason.starts_with("GATE: ERROR\n") && reason.contains("`tangled`"), "{reason}");
}

/// Passes when `answer` lets the agent stop and tells the user something that holds `told`.
fn assert_lets_stop(answer: &Value, told: &str) {
    assert_eq!(answer.get("decision"), None, "{answer}");
    let message = answer["systemMessage"].as_str().unwrap_or_else(|| panic!("no message: {answer}"));
    assert!(message.contains(told), "{message}");
}

#[test]
fn a_failing_change_blocks_the_stop_and_a_mended_one_does_not() {
    let repo = project();
    let bin = this_gate(&repo);
    repo.put("f.py", TANGLED);
    assert_blocks(&answer(&bin, &repo, "HEAD", &stop("s", false)));
    // The hook's own files must not become part of the change.
    assert_eq!(repo.git(&["status", "--porcelain"]), " M f.py\n");
    repo.put("f.py", b"x = 2\n");
    assert_eq!(answer(&bin, &repo, "HEAD", &stop("s", true)), Value::Null);
    assert!(!repo.repo.join(".git/gate-stop-hook/s").exists());
}

#[test]
fn a_finding_that_stays_blocks_three_times_until_a_run_passes() {
    let repo = project();
    let bin = failing_gate(&repo);
    // Another session's blocks are its own.
    assert_blocks(&answer(&bin, &repo, "HEAD", &stop("other", false)));
    // Claude Code gives false at the first stop after a prompt, but also at that of a turn a finished background task
    // starts, so neither may start the count anew.
    for continued in [false, true, false] {
        assert_blocks(&answer(&bin, &repo, "HEAD", &stop("s", continued)));
    }
    let report = repo.repo.join(".git/gate-stop-hook/s/quality.md");
    for continued in [true, false] {
        let let_go = answer(&bin, &repo, "HEAD", &stop("s", continued));
        assert_lets_stop(&let_go, "still GATE: ERROR after the agent was sent back 3 times");
        assert_lets_stop(&let_go, report.canonicalize().unwrap().to_str().unwrap());
    }
    let passing = repo.stub("gate", "exit 0");
    assert_eq!(answer(&passing, &repo, "HEAD", &stop("s", false)), Value::Null);
    let failing = failing_gate(&repo);
    assert_blocks(&answer(&failing, &repo, "HEAD", &stop("s", false)));
}

#[test]
fn an_agent_that_a_subagent_wakes_after_each_block_is_not_blocked_without_end() {
    let repo = project();
    let bin = failing_gate(&repo);
    for _ in 0..3 {
        assert_blocks(&answer(&bin, &repo, "HEAD", &stop("s", false)));
        assert_lets_stop(&answer(&bin, &repo, "HEAD", &waiting_for("subagent")), "still at work");
    }
    assert_lets_stop(&answer(&bin, &repo, "HEAD", &stop("s", false)), "still GATE: ERROR");
}

#[test]
fn a_caller_that_gives_no_fields_is_not_blocked_without_end() {
    let repo = project();
    let bin = failing_gate(&repo);
    for _ in 0..3 {
        assert_blocks(&answer(&bin, &repo, "HEAD", "{}"));
    }
    assert_lets_stop(&answer(&bin, &repo, "HEAD", "{}"), "still GATE: ERROR");
}

#[test]
fn a_change_the_gate_cannot_judge_lets_the_agent_stop_and_says_why() {
    let repo = project();
    let bin = this_gate(&repo);
    repo.put("f.py", TANGLED);
    // Leaves a failing report behind, which must not pass for the next run's.
    assert_blocks(&answer(&bin, &repo, "HEAD", &stop("s", false)));
    assert_lets_stop(&answer(&bin, &repo, "no-such-base", &stop("s", true)), "no-such-base");
    repo.put("gate.toml", b"no-such-key = 1\n");
    let unjudged = answer(&bin, &repo, "HEAD", &stop("s", true));
    assert_lets_stop(&unjudged, "could not judge the change (exit status 2)");
    assert_lets_stop(&unjudged, "no-such-key");
}

#[test]
fn what_the_base_branch_changed_since_the_work_left_it_is_not_the_agent_s() {
    let repo = Repo::with(&[NO_PYTHON_LINTERS, ("f.py", TANGLED), ("g.py", b"x = 1\n")]);
    repo.git(&["switch", "--quiet", "-c", "work"]);
    repo.commit(&[("g.py", b"x = 2\n")], "the agent's");
    repo.git(&["switch", "--quiet", "main"]);
    repo.commit(&[("f.py", b"y = 1\n")], "main simplifies f.py");
    repo.git(&["switch", "--quiet", "work"]);
    assert_eq!(answer(&this_gate(&repo), &repo, "main", &stop("s", false)), Value::Null);
}

#[test]
fn a_stop_that_waits_for_a_subagent_is_neither_judged_nor_counted() {
    let repo = project();
    let bin = failing_gate(&repo);
    for kind in ["subagent", "workflow", "subagent"] {
        assert_lets_stop(&answer(&bin, &repo, "HEAD", &waiting_for(kind)), "still at work");
    }
    // A shell, such as a development server, may run as long as the session, and must not turn the hook off.
    for _ in 0..3 {
        assert_blocks(&answer(&bin, &repo, "HEAD", &waiting_for("shell")));
    }
}

#[test]
fn a_session_id_cannot_lead_out_of_the_hook_s_directory() {
    let repo = project();
    let bin = failing_gate(&repo);
    assert_blocks(&answer(&bin, &repo, "HEAD", &stop("../../escaped", false)));
    assert!(!repo.repo.join("escaped").exists());
    assert!(repo.repo.join(".git/gate-stop-hook/______escaped/quality.md").exists());
}

#[test]
fn the_reason_is_the_quality_file_whatever_characters_it_holds() {
    let repo = project();
    let bin = repo.stub(
        "gate",
        r#"while [ "$1" != --out ]; do shift; done
printf 'GATE: ERROR\n\n"q" \\n \\ %%s é\ta\033b\n' >"$2"
exit 1"#,
    );
    let blocked = answer(&bin, &repo, "HEAD", &stop("s", false));
    assert_eq!(blocked["reason"], "GATE: ERROR\n\n\"q\" \\n \\ %s é a b\n");
}

#[test]
fn a_message_that_quotes_the_input_s_fields_does_not_pass_for_them() {
    let repo = project();
    let bin = failing_gate(&repo);
    let mut input: Value = serde_json::from_str(&stop("s", true)).unwrap();
    input["last_assistant_message"] = r#"{"session_id": "other", "type": "subagent"}"#.into();
    for _ in 0..3 {
        assert_blocks(&answer(&bin, &repo, "HEAD", &input.to_string()));
    }
    assert_lets_stop(&answer(&bin, &repo, "HEAD", &input.to_string()), "still GATE: ERROR");
    assert!(repo.repo.join(".git/gate-stop-hook/s").exists());
}

#[test]
fn a_missing_gate_lets_the_agent_stop_and_says_so() {
    let repo = project();
    repo.put("f.py", TANGLED);
    // The host's own copies of what the hook runs before it looks for the gate, so that a gate the host has is not
    // found.
    let bin = repo.outside.join("system");
    std::fs::create_dir_all(&bin).unwrap();
    let host = std::env::var_os("PATH").unwrap();
    for tool in ["cat", "grep", "head", "cut", "tr", "sed", "awk"] {
        let found = std::env::split_paths(&host).map(|dir| dir.join(tool)).find(|path| path.is_file());
        symlink(found.unwrap_or_else(|| panic!("{tool} is not on PATH")), bin.join(tool)).unwrap();
    }
    let missing = answer_on(bin.to_str().unwrap(), &repo, "HEAD", &stop("s", false));
    assert_lets_stop(&missing, "gate is not on PATH");
}
