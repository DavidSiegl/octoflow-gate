//! `gate init`: a starter gate.toml for the git checkout around a directory, guessed from the files at its top level,
//! which this release reads (docs/quality-gate.md, "The gate's settings"), and the nextest profile its Rust command
//! needs.

use std::io::Write;
use std::os::unix::ffi::OsStringExt;
use std::path::{Path, PathBuf};

use crate::process::{exit_interrupted, interrupted};
use crate::settings::SETTINGS_FILE;
use crate::{git, report::GATE_VERSION, text, Unjudged};

/// Where cargo-nextest reads a workspace's own configuration, from the workspace's directory.
const NEXTEST_FILE: &str = ".config/nextest.toml";

/// The nextest profile the starter's Rust command runs, which writes the JUnit report the gate reads.
const NEXTEST_PROFILE: &str = "gate";

/// What `gate init` did with the gate's settings.
#[derive(Debug, PartialEq, Eq)]
pub enum Init {
    /// gate.toml was written, and the other files init writes where nothing was at their paths.
    SettingsWritten,
    /// A gate.toml was there already, and init wrote nothing at all.
    SettingsKept,
}

/// Writes a starter gate.toml at the top level of the git checkout around `cwd`, with a `[[test]]` for each kind of
/// project the files there show, and, when it has a Rust command, `.config/nextest.toml` with the profile that command
/// runs. Each file is created only where nothing, not even a dangling symbolic link, is at its path, and is never
/// replaced, also when another process makes one there meanwhile; a file is written whole or not at all, but on a
/// filesystem without hard links (create_new). With a gate.toml there, nothing is written and nothing else is looked
/// at.
///
/// Prints, on `report`, `written <path>` or `kept <path>` for each file, the path from the top level, as it goes: only
/// `kept gate.toml` when gate.toml was there. Prints on `notes` what a kept `.config/nextest.toml` must hold. Errs,
/// with a message for after "error: ", when `cwd` is not in a git checkout, a file cannot be read or written, or
/// `report` or `notes` cannot be written to; a file written before then stays. Ctrl-C, SIGTERM or SIGHUP, once
/// gate::catch_interrupt notes them, ends the process (gate::exit_interrupted) before it starts writing a file.
pub fn init(cwd: &Path, report: &mut impl Write, notes: &mut impl Write) -> Result<Init, Unjudged> {
    let done = git::run(cwd, &["rev-parse", "--show-toplevel"])?;
    if done.status != 0 {
        return Err(Unjudged(format!("{} is not in a git work tree", text::shown_path(cwd.as_os_str()))));
    }
    let root = PathBuf::from(std::ffi::OsString::from_vec(git::first_line(done.stdout)));
    // Before any other look, which could fail, so that a gate.toml there always exits 1; create_new below still keeps
    // one another process makes from here on.
    if occupied(&root.join(SETTINGS_FILE))? {
        said(false, SETTINGS_FILE, report)?;
        return Ok(Init::SettingsKept);
    }
    let found = Found::at(&root)?;
    // Looked at before gate.toml is written, which must come first so that a gate.toml there leaves every file as
    // it was; one made meanwhile is still kept, only gate.toml's comment over the Rust command then misdescribes it.
    let nextest_there = found.cargo && occupied(&root.join(NEXTEST_FILE))?;
    let written = create_new(&root, SETTINGS_FILE, &starter(&found, nextest_there))?;
    said(written, SETTINGS_FILE, report)?;
    if !written {
        return Ok(Init::SettingsKept);
    }
    if found.cargo {
        let written = create_new(&root, NEXTEST_FILE, &nextest_profile())?;
        said(written, NEXTEST_FILE, report)?;
        if !written {
            writeln!(
                notes,
                "gate: {NEXTEST_FILE} was there, and gate init kept it: the Rust [[test]] of gate.toml needs its \
                 `{NEXTEST_PROFILE}` profile to write the JUnit report, as `[profile.{NEXTEST_PROFILE}.junit]` with \
                 `path = \"junit.xml\"`"
            )
            .and_then(|()| notes.flush())
            .map_err(|e| Unjudged(format!("cannot write to standard error: {e}")))?;
        }
    }
    Ok(Init::SettingsWritten)
}

/// Prints on `report` that the file at `path` was written, or kept when not `written`.
fn said(written: bool, path: &str, report: &mut impl Write) -> Result<(), Unjudged> {
    writeln!(report, "{} {path}", if written { "written" } else { "kept" })
        .and_then(|()| report.flush())
        .map_err(|e| Unjudged(format!("cannot write to standard output: {e}")))
}

/// The kinds of project the files at a checkout's top level show, each a `[[test]]` of the starter.
#[derive(Clone, Copy, Debug, Default)]
struct Found {
    /// A Cargo.toml.
    cargo: bool,
    /// A Cargo.lock git does not ignore, which the Rust command then keeps as it is (`--locked`). An ignored one, as a
    /// library's often is, is missing where the project is checked out afresh, and `--locked` would then fail.
    cargo_lock: bool,
    /// pytest configured: a pytest.ini, a conftest.py, or a `[tool.pytest…]` table in pyproject.toml. A
    /// pyproject.toml may hold only other tools' settings, and pytest would then collect nothing and fail every run.
    pytest: bool,
    /// A uv.lock: uv's environment holds the project's Python and its pytest.
    uv: bool,
    /// A go.mod.
    go: bool,
    /// A package.json.
    npm: bool,
}

impl Found {
    /// The kinds the files at `root` show, by the same rule as octoflow's starter (octoflow-ai
    /// `engine/src/local_gate.rs`, `KIND_MARKERS`), which a pyproject.toml's text holding `[tool.pytest` counts for
    /// pytest, and which takes no Cargo.lock git ignores. Errs when one of the files is there but cannot be looked at
    /// or, for pyproject.toml, read, or when git cannot say whether it ignores Cargo.lock.
    fn at(root: &Path) -> Result<Found, Unjudged> {
        let there = |name: &str| occupied(&root.join(name));
        let pyproject = root.join(crate::settings::RULES_FILE);
        let pytest_table = match std::fs::read(&pyproject) {
            Ok(bytes) => bytes.windows(b"[tool.pytest".len()).any(|w| w == b"[tool.pytest"),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
            Err(e) => return Err(Unjudged(format!("cannot read {}: {e}", pyproject.display()))),
        };
        Ok(Found {
            cargo: there("Cargo.toml")?,
            cargo_lock: there("Cargo.lock")? && !ignored(root, "Cargo.lock")?,
            pytest: pytest_table || there("pytest.ini")? || there("conftest.py")?,
            uv: there("uv.lock")?,
            go: there("go.mod")?,
            npm: there("package.json")?,
        })
    }
}

/// Whether git ignores `name`, a path from the top level `root` of its checkout; a tracked file is never ignored. Errs
/// when git cannot tell.
fn ignored(root: &Path, name: &str) -> Result<bool, Unjudged> {
    let done = git::run(root, &["check-ignore", "--quiet", "--", name])?;
    match done.status {
        0 => Ok(true),
        1 => Ok(false),
        _ => Err(Unjudged(format!("cannot tell whether git ignores {name}: git said {}", done.said()))),
    }
}

/// Whether anything, a dangling symbolic link included, is at `path`; errs when that cannot be told.
fn occupied(path: &Path) -> Result<bool, Unjudged> {
    match std::fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(Unjudged(format!("cannot look at {}: {e}", path.display()))),
    }
}

/// Makes `text` the whole of a new file at `name`, a path from `root`, making its directory; true when it did, false
/// when something was at the path already, which is left as it was and nothing written. The text is written aside and
/// hard-linked into place, which fails rather than replace what is there, also what another process made since. On a
/// filesystem that refuses hard links, as vfat and some network and FUSE mounts do, the file is created in place
/// instead, still never replacing one, though a reader may meet it half written. Errs naming `name` when it can
/// neither write the file nor find one there. Ctrl-C, SIGTERM or SIGHUP noted before it starts ends the process
/// (gate::exit_interrupted).
fn create_new(root: &Path, name: &str, text: &str) -> Result<bool, Unjudged> {
    let path = root.join(name);
    if occupied(&path)? {
        return Ok(false);
    }
    if interrupted() {
        exit_interrupted();
    }
    let failed = |e: std::io::Error| Unjudged(format!("cannot write {name}: {e}"));
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(failed)?;
    }
    let aside = root.join(format!("{name}.tmp.{}", std::process::id()));
    let mut file = std::fs::OpenOptions::new().write(true).create_new(true).open(&aside).map_err(failed)?;
    // From here the file aside is this process's own, to remove whatever happens.
    let linked = file.write_all(text.as_bytes()).map(|()| std::fs::hard_link(&aside, &path));
    let removed = std::fs::remove_file(&aside);
    let created = match linked {
        Err(e) => Err(e),
        Ok(Ok(())) => Ok(true),
        Ok(Err(e)) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(false),
        // link(2) gives EPERM or ENOTSUP where the filesystem has no hard links; the directory is writable, as the
        // file aside was made in it.
        Ok(Err(e)) if matches!(e.kind(), std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::Unsupported) => {
            create_in_place(&path, text)
        }
        Ok(Err(e)) => Err(e),
    };
    created.and_then(|created| removed.map(|()| created)).map_err(failed)
}

/// Makes `text` the whole of a new file at `path`, written in place: true when it did, false when something was there
/// already, which is left as it was. A file it made and could not finish writing is removed. Errs when it can neither
/// write the file nor find one there.
fn create_in_place(path: &Path, text: &str) -> std::io::Result<bool> {
    let mut file = match std::fs::OpenOptions::new().write(true).create_new(true).open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => return Ok(false),
        Err(e) => return Err(e),
    };
    match file.write_all(text.as_bytes()) {
        Ok(()) => Ok(true),
        Err(e) => std::fs::remove_file(path).and(Err(e)),
    }
}

/// The `.config/nextest.toml` init writes for a Rust project: the profile the starter's Rust command runs.
fn nextest_profile() -> String {
    format!(
        "# Written by `gate init`, octoflow-gate {GATE_VERSION}: the profile of the [[test]] command in gate.toml that \
         runs the\n# Rust tests, whose JUnit report the gate reads from target/nextest/{NEXTEST_PROFILE}/junit.xml.\n\
         [profile.{NEXTEST_PROFILE}.junit]\npath = \"junit.xml\"\n"
    )
}

/// The starter gate.toml for a project of the kinds `found`, `.config/nextest.toml` having been there already when
/// `nextest_there`: a header comment, `python` for a uv project's pytest, then a `[[test]]` for each kind, Rust,
/// Python, Go and JavaScript in that order, each under a comment naming the tools it needs; with none found, a
/// commented example. It holds only keys this release reads.
fn starter(found: &Found, nextest_there: bool) -> String {
    let mut text = format!(
        "# The gate's settings for this project, written by `gate init`, octoflow-gate {GATE_VERSION}. What each key \
         says is in\n# docs/quality-gate.md, \"The gate's settings\", at https://github.com/DavidSiegl/octoflow-gate.\n\
         #\n# Each [[test]] runs at the top level, as an argv, never through a shell: `name`, `command`, and the \
         reports it\n# writes, `junit` and `coverage`, paths from the top level.\n"
    );
    if !(found.cargo || found.pytest || found.go || found.npm) {
        text.push_str(
            "#\n# No kind of project was recognised at the top level, so no tests run. Add a [[test]] for each \
             command that runs\n# them:\n#\n# [[test]]\n# name = \"tests\"\n# command = [\"make\", \"test\"]\n\
             # junit = [\"junit.xml\"]\n# coverage = [\"coverage.xml\"]\n",
        );
        return text;
    }
    text.push_str(
        "#\n# Guessed from the files at the top level: check that each command runs this project's tests, and that \
         the tools it\n# names are installed where the gate runs.\n",
    );
    if found.pytest && found.uv {
        text.push_str(
            "\n# The project's Python, in uv's environment (`uv sync` makes it): the gate runs its pytest, \
             pytest-randomly and\n# mutmut with it.\npython = \".venv/bin/python\"\n",
        );
    }
    if found.cargo {
        let mut command = vec!["cargo", "llvm-cov", "nextest"];
        command.extend(found.cargo_lock.then_some("--locked"));
        command.extend(["--workspace", "--ignore-run-fail", "--profile", NEXTEST_PROFILE, "--cobertura"]);
        command.extend(["--output-path", "coverage-rust.xml"]);
        let profile = match nextest_there {
            true => format!(
                "which was there and which gate init kept: it must\n# have that profile, as\n#\n\
                 # [profile.{NEXTEST_PROFILE}.junit]\n# path = \"junit.xml\"\n#\n"
            ),
            false => "which gate init wrote.\n".to_string(),
        };
        text.push_str(&format!(
            "\n# Rust: needs cargo-llvm-cov, cargo-nextest and rustup's llvm-tools-preview component. Its JUnit report \
             is written\n# by the `{NEXTEST_PROFILE}` profile of {NEXTEST_FILE}, {profile}\
             # {NEXTEST_FILE} is the workspace's own, so a change can alter how its tests run in the gate; to keep \
             that\n# out of a change's hands, put the profile in a file of its own and add `--config-file <that \
             file>` to the command.\n"
        ));
        text.push_str(&test_entry(
            "cargo-nextest",
            &command,
            &[&format!("target/nextest/{NEXTEST_PROFILE}/junit.xml")],
            &["coverage-rust.xml"],
            false,
        ));
    }
    if found.pytest {
        let mut command = match found.uv {
            true => vec!["uv", "run", "pytest"],
            false => vec!["python3", "-m", "pytest"],
        };
        command.extend(["--junitxml=junit-python.xml", "--cov", "--cov-report=xml:coverage-python.xml"]);
        text.push_str(
            "\n# Python: needs pytest and pytest-cov in the project's Python. `pytest = true` says the reports are \
             pytest's, which\n# the never-ran and slow-tests checks weigh.\n",
        );
        text.push_str(&test_entry("pytest", &command, &["junit-python.xml"], &["coverage-python.xml"], true));
    }
    if found.go {
        text.push_str(
            "\n# Go: needs go and gotestsum. Go is linted with golangci-lint, which must be on PATH where the gate \
             runs; to judge\n# without it:\n#\n# [linters]\n# golangci-lint = []\n#\n# A module below the top level \
             runs its tests from its own directory, as a command of its own:\n# command = [\"sh\", \"-c\", \"cd tools \
             && gotestsum --junitfile ../junit-tools.xml -- ./...\"]\n",
        );
        let command = ["gotestsum", "--junitfile", "junit-go.xml", "--", "-coverprofile=coverage-go.out", "./..."];
        text.push_str(&test_entry("go", &command, &["junit-go.xml"], &["coverage-go.out"], false));
    }
    if found.npm {
        text.push_str(
            "\n# JavaScript: judged by npm test's exit status alone. It names no JUnit report, so a failing test \
             fails the gate as\n# tests that could not be judged, naming no test, and new code has no coverage: \
             have it write a JUnit report\n# and a Cobertura or LCOV report, and name them here.\n",
        );
        text.push_str(&test_entry("npm-test", &["npm", "test"], &[], &[], false));
    }
    text
}

/// A `[[test]]` table with these keys; a list left empty and `pytest` false are left out, as their defaults.
fn test_entry(name: &str, command: &[&str], junit: &[&str], coverage: &[&str], pytest: bool) -> String {
    // On one line, or one item to a line when that would run past 120 columns.
    let list = |items: &[&str]| {
        let quoted: Vec<String> = items.iter().map(|item| format!("\"{item}\"")).collect();
        let line = format!("[{}]", quoted.join(", "));
        match line.len() + "command = ".len() > 120 {
            true => format!("[\n{}]", quoted.iter().map(|item| format!("    {item},\n")).collect::<String>()),
            false => line,
        }
    };
    let mut entry = format!("[[test]]\nname = \"{name}\"\ncommand = {}\n", list(command));
    if !junit.is_empty() {
        entry.push_str(&format!("junit = {}\n", list(junit)));
    }
    if !coverage.is_empty() {
        entry.push_str(&format!("coverage = {}\n", list(coverage)));
    }
    if pytest {
        entry.push_str("pytest = true\n");
    }
    entry
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scratch::ScratchDir;
    use crate::settings::Settings;

    /// The settings the starter for `found` reads back as, through the file this release reads.
    fn read_back(found: &Found, nextest_there: bool) -> Settings {
        let dir = ScratchDir::new();
        let path = dir.join(SETTINGS_FILE);
        std::fs::write(&path, starter(found, nextest_there)).unwrap();
        Settings::read(&path).unwrap_or_else(|Unjudged(e)| panic!("{found:?}: {e}"))
    }

    /// A git checkout in a fresh directory holding `files`, (path, contents).
    fn checkout(files: &[(&str, &str)]) -> ScratchDir {
        let dir = ScratchDir::new();
        let done = std::process::Command::new("git").args(["init", "--quiet"]).current_dir(&dir).status().unwrap();
        assert!(done.success());
        for (path, contents) in files {
            std::fs::create_dir_all(dir.join(path).parent().unwrap()).unwrap();
            std::fs::write(dir.join(path), contents).unwrap();
        }
        dir
    }

    /// What init does in `cwd`: its outcome, or why it failed, and what it printed on standard output and error.
    fn run_init(cwd: &Path) -> (Result<Init, String>, String, String) {
        let (mut out, mut err) = (vec![], vec![]);
        let done = init(cwd, &mut out, &mut err).map_err(|Unjudged(e)| e);
        (done, String::from_utf8(out).unwrap(), String::from_utf8(err).unwrap())
    }

    #[test]
    fn every_combination_of_kinds_reads_back_as_the_release_s_settings() {
        for bits in 0..64u32 {
            let bit = |k: u32| bits & (1 << k) != 0;
            let found =
                Found { cargo: bit(0), cargo_lock: bit(1), pytest: bit(2), uv: bit(3), go: bit(4), npm: bit(5) };
            for nextest_there in [false, true] {
                let text = starter(&found, nextest_there);
                assert!(text.lines().all(|line| line.len() <= 120), "{text}");
                let settings = read_back(&found, nextest_there);
                let names: Vec<&str> = settings.test_commands.iter().map(|c| c.name.as_str()).collect();
                let wanted: Vec<&str> = [
                    (found.cargo, "cargo-nextest"),
                    (found.pytest, "pytest"),
                    (found.go, "go"),
                    (found.npm, "npm-test"),
                ]
                .into_iter()
                .filter_map(|(there, name)| there.then_some(name))
                .collect();
                assert_eq!(names, wanted, "{found:?}");
                let python = (found.pytest && found.uv).then_some(".venv/bin/python");
                assert_eq!(settings.python.as_deref(), python, "{found:?}");
            }
        }
    }

    #[test]
    fn each_command_writes_the_reports_the_gate_judges() {
        let all = Found { cargo: true, cargo_lock: true, pytest: true, uv: true, go: true, npm: true };
        let settings = read_back(&all, false);
        let [rust, pytest, go, npm] = &settings.test_commands[..] else { panic!("{:?}", settings.test_commands) };
        assert_eq!(
            rust.command.join(" "),
            "cargo llvm-cov nextest --locked --workspace --ignore-run-fail --profile gate --cobertura \
             --output-path coverage-rust.xml"
        );
        assert_eq!(
            (rust.junit.clone(), rust.coverage.clone()),
            (vec!["target/nextest/gate/junit.xml".into()], vec!["coverage-rust.xml".into()])
        );
        assert!(!rust.runs_pytest);
        assert_eq!(
            pytest.command.join(" "),
            "uv run pytest --junitxml=junit-python.xml --cov --cov-report=xml:coverage-python.xml"
        );
        assert_eq!(
            (pytest.junit.clone(), pytest.coverage.clone()),
            (vec!["junit-python.xml".into()], vec!["coverage-python.xml".into()])
        );
        assert!(pytest.runs_pytest);
        assert_eq!(go.command.join(" "), "gotestsum --junitfile junit-go.xml -- -coverprofile=coverage-go.out ./...");
        assert_eq!(
            (go.junit.clone(), go.coverage.clone()),
            (vec!["junit-go.xml".into()], vec!["coverage-go.out".into()])
        );
        assert_eq!(npm.command, ["npm", "test"]);
        assert!(npm.junit.is_empty() && npm.coverage.is_empty());
        let text = starter(&all, false);
        for named in [
            format!("octoflow-gate {GATE_VERSION}"),
            "\"The gate's settings\"".into(),
            "check that each command runs".into(),
            "cargo-llvm-cov, cargo-nextest".into(),
            "pytest-cov".into(),
            "gotestsum".into(),
            "golangci-lint = []".into(),
            "cd tools && gotestsum".into(),
            "--config-file".into(),
        ] {
            assert!(text.contains(&named), "{named}: {text}");
        }
    }

    #[test]
    fn without_uv_or_cargo_lock_the_commands_take_python3_and_no_lock() {
        let found = Found { cargo: true, pytest: true, ..Found::default() };
        let settings = read_back(&found, false);
        assert!(!settings.test_commands[0].command.iter().any(|a| a == "--locked"));
        assert_eq!(settings.test_commands[1].command[..3], ["python3", "-m", "pytest"]);
        assert!(settings.test_commands[1].runs_pytest);
        assert_eq!(settings.python, None);
    }

    #[test]
    fn with_no_kind_found_the_starter_holds_a_commented_example() {
        let text = starter(&Found::default(), false);
        assert!(text.contains("# [[test]]\n# name = \"tests\"\n"), "{text}");
        assert!(read_back(&Found::default(), false).test_commands.is_empty());
        assert!(!text.contains("Guessed"), "{text}");
    }

    #[test]
    fn kinds_are_found_by_the_files_at_the_top_level() {
        let dir = checkout(&[("pyproject.toml", "[tool.pytest.ini_options]\n"), ("sub/Cargo.toml", "")]);
        let found = Found::at(&dir).unwrap();
        assert!(found.pytest && !found.cargo && !found.uv && !found.go && !found.npm);
        let dir =
            checkout(&[("pyproject.toml", "[tool.ruff]\n"), ("uv.lock", ""), ("go.mod", ""), ("package.json", "")]);
        let found = Found::at(&dir).unwrap();
        assert!(!found.pytest && found.uv && found.go && found.npm);
        for marker in ["pytest.ini", "conftest.py"] {
            assert!(Found::at(&checkout(&[(marker, "")])).unwrap().pytest, "{marker}");
        }
        std::os::unix::fs::symlink("nowhere", dir.join("Cargo.toml")).unwrap();
        assert!(Found::at(&dir).unwrap().cargo);
    }

    #[test]
    fn init_writes_the_starter_and_the_nextest_profile_from_a_subdirectory() {
        let dir = checkout(&[("Cargo.toml", ""), ("Cargo.lock", ""), ("src/lib.rs", "")]);
        let (done, out, err) = run_init(&dir.join("src"));
        assert_eq!(done, Ok(Init::SettingsWritten));
        assert_eq!(out, "written gate.toml\nwritten .config/nextest.toml\n");
        assert_eq!(err, "");
        assert_eq!(
            std::fs::read_to_string(dir.join(SETTINGS_FILE)).unwrap(),
            starter(&Found::at(&dir).unwrap(), false)
        );
        let profile = std::fs::read_to_string(dir.join(NEXTEST_FILE)).unwrap();
        assert!(profile.contains("[profile.gate.junit]\npath = \"junit.xml\"\n"), "{profile}");
        let left: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert!(!left.iter().any(|name| name.to_string_lossy().contains(".tmp.")), "{left:?}");
    }

    #[test]
    fn a_gate_toml_there_keeps_every_file_as_it_was() {
        let dir = checkout(&[("Cargo.toml", ""), ("gate.toml", "# mine\n")]);
        let (done, out, err) = run_init(&dir);
        assert_eq!((done, out.as_str(), err.as_str()), (Ok(Init::SettingsKept), "kept gate.toml\n", ""));
        assert_eq!(std::fs::read_to_string(dir.join(SETTINGS_FILE)).unwrap(), "# mine\n");
        assert!(!dir.join(".config").exists());
        let dangling = checkout(&[]);
        std::os::unix::fs::symlink("elsewhere.toml", dangling.join(SETTINGS_FILE)).unwrap();
        assert_eq!(run_init(&dangling).0, Ok(Init::SettingsKept));
        assert!(!dangling.join("elsewhere.toml").exists());
    }

    #[test]
    fn a_gate_toml_there_is_kept_before_anything_else_is_looked_at_or_written() {
        // The look at .config/nextest.toml, which fails through a file named .config, is never taken.
        let dir = checkout(&[("Cargo.toml", ""), ("gate.toml", ""), (".config", "")]);
        assert_eq!(run_init(&dir), (Ok(Init::SettingsKept), "kept gate.toml\n".into(), String::new()));
        let mut left: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name()).collect();
        left.sort();
        assert_eq!(left, [".config", ".git", "Cargo.toml", "gate.toml"]);
        // Nor is a file written aside of one that is there.
        assert_eq!(create_new(&dir, "Cargo.toml", "x"), Ok(false));
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 4);
    }

    #[test]
    fn a_cargo_lock_git_ignores_takes_no_locked() {
        let dir = checkout(&[("Cargo.toml", ""), ("Cargo.lock", ""), (".gitignore", "/Cargo.lock\n")]);
        let found = Found::at(&dir).unwrap();
        assert!(found.cargo && !found.cargo_lock);
        let dir = checkout(&[("Cargo.toml", ""), ("Cargo.lock", "")]);
        assert!(Found::at(&dir).unwrap().cargo_lock);
    }

    #[test]
    fn a_file_created_in_place_is_whole_and_never_replaces_one() {
        let dir = ScratchDir::new();
        assert!(create_in_place(&dir.join("a.toml"), "new\n").unwrap());
        assert_eq!(std::fs::read_to_string(dir.join("a.toml")).unwrap(), "new\n");
        assert!(!create_in_place(&dir.join("a.toml"), "other\n").unwrap());
        assert_eq!(std::fs::read_to_string(dir.join("a.toml")).unwrap(), "new\n");
        std::os::unix::fs::symlink("nowhere", dir.join("b.toml")).unwrap();
        assert!(!create_in_place(&dir.join("b.toml"), "x").unwrap());
        assert!(!dir.join("nowhere").exists());
    }

    #[test]
    fn a_nextest_toml_there_is_kept_and_the_profile_it_needs_is_named() {
        let dir = checkout(&[("Cargo.toml", ""), (NEXTEST_FILE, "# mine\n")]);
        let (done, out, err) = run_init(&dir);
        assert_eq!(done, Ok(Init::SettingsWritten));
        assert_eq!(out, "written gate.toml\nkept .config/nextest.toml\n");
        assert!(err.contains("`gate` profile") && err.contains("[profile.gate.junit]"), "{err}");
        assert_eq!(std::fs::read_to_string(dir.join(NEXTEST_FILE)).unwrap(), "# mine\n");
        let text = std::fs::read_to_string(dir.join(SETTINGS_FILE)).unwrap();
        assert!(text.contains("was there and which gate init kept"), "{text}");
    }

    #[test]
    fn outside_a_checkout_or_unable_to_write_init_errs() {
        let dir = ScratchDir::new();
        let (done, out, _) = run_init(&dir);
        assert!(done.unwrap_err().ends_with("is not in a git work tree"));
        assert_eq!(out, "");
        // Nothing is written when what is at .config/nextest.toml cannot be told.
        let dir = checkout(&[("Cargo.toml", ""), (".config", "a file, not a directory")]);
        let (done, out, _) = run_init(&dir);
        assert!(done.unwrap_err().starts_with("cannot look at "));
        assert_eq!(out, "");
        assert!(!dir.join(SETTINGS_FILE).exists());
        // A dangling link is no directory to write nextest.toml in, though nothing is at its path.
        let dir = checkout(&[("Cargo.toml", "")]);
        std::os::unix::fs::symlink("nowhere", dir.join(".config")).unwrap();
        let (done, out, _) = run_init(&dir);
        assert!(done.unwrap_err().starts_with("cannot write .config/nextest.toml: "));
        assert_eq!(out, "written gate.toml\n");
    }
}
