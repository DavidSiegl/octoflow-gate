//! What a linter that runs a tool of its own needs (linters::LINTERS): running the tool, and reading a path it printed
//! as one of the files the gate judges. A module apart from linters.rs, so that clippy.rs, golangci.rs, gitleaks.rs and
//! formatters.rs, which linters.rs calls, do not depend on it in turn.

use std::collections::{HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::time::Duration;

use crate::paths::{normpath, rel_path};
use crate::process;

/// The files of a tree the gate judges (Change::judged), which the linters read and a path a linter printed is
/// read against.
pub struct JudgedFiles {
    /// By path, in byte order.
    pub listed: Vec<OsString>,
    names: HashSet<OsString>,
    /// Each name that is not UTF-8 by how a tool that prints U+FFFD for what is not shows it; None for a showing two
    /// names share, which then stands for neither.
    lossy: HashMap<String, Option<OsString>>,
}

impl JudgedFiles {
    /// The files `listed`, by path from the tree's top level, in byte order.
    pub fn new(listed: Vec<OsString>) -> JudgedFiles {
        let mut lossy: HashMap<String, Option<OsString>> = HashMap::new();
        for name in &listed {
            if let std::borrow::Cow::Owned(shown) = String::from_utf8_lossy(name.as_bytes()) {
                lossy.entry(shown).and_modify(|was| *was = None).or_insert_with(|| Some(name.clone()));
            }
        }
        JudgedFiles { names: listed.iter().cloned().collect(), listed, lossy }
    }

    /// The judged file that `shown`, a path a linter printed, absolute or relative to `root`, names; None when it
    /// names none.
    pub fn name_of(&self, shown: &[u8], root: &Path) -> Option<OsString> {
        let relative = rel_path(&normpath(&root.join(OsStr::from_bytes(shown))), &normpath(root)).into_os_string();
        if self.names.contains(&relative) {
            return Some(relative);
        }
        let relative = std::str::from_utf8(relative.as_bytes()).ok()?;
        self.lossy.get(relative).cloned().flatten()
    }
}

/// `argv` run in `cwd` for the linter `name`, as [`process::run`] runs it, within [`process::TOOL_TIMEOUT`] seconds:
/// the finished process, whatever its exit status; or, when it could not be started or did not finish, the failed
/// condition, a sentence naming the linter.
pub fn tool_process(name: &str, argv: &[&OsStr], cwd: &Path) -> Result<process::Finished, String> {
    match process::run(argv, cwd, Duration::from_secs(process::TOOL_TIMEOUT)) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let program = argv.first().map(|p| p.to_string_lossy()).unwrap_or_default();
            let program = if program == name { "it".to_string() } else { format!("`{program}`") };
            Err(format!("`{name}` is not installed: {program} is not on PATH."))
        }
        Err(e) => Err(format!("`{name}` could not be started: {e}.")),
        Ok(done) if done.stopped => Err(format!("`{name}` did not finish within {} seconds.", process::TOOL_TIMEOUT)),
        Ok(done) => Ok(done),
    }
}
