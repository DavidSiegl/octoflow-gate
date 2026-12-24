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

    /// Whether `shown`, a path a linter printed at the start of a line and before a `:`, absolute or relative to
    /// `root`, certainly names a file that is there and is not judged. False whenever it may stand for a judged one: a
    /// path through a link to one, a path that is not UTF-8 or holds U+FFFD, which a tool may have put for bytes that
    /// are not, and any path while a judged file's name holds a `:` or a newline, since `shown` may then be only a part
    /// of that name (review 131, F1, S1 and S2).
    pub fn leaves_out(&self, shown: &[u8], root: &Path) -> bool {
        let splits_name = |f: &OsString| f.as_bytes().iter().any(|b| b":\n".contains(b));
        if String::from_utf8_lossy(shown).contains('\u{fffd}') || self.listed.iter().any(splits_name) {
            return false;
        }
        let (Ok(top), Ok(file)) = (root.canonicalize(), root.join(OsStr::from_bytes(shown)).canonicalize()) else {
            return false;
        };
        file.is_file() && !file.strip_prefix(&top).is_ok_and(|f| self.names.contains(f.as_os_str()))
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scratch::ScratchDir;
    use std::os::unix::ffi::OsStringExt;

    #[test]
    fn a_path_leaves_out_only_a_file_that_cannot_be_a_judged_one() {
        let dir = ScratchDir::new();
        for name in ["judged.py", "ignored.py", "a\u{fffd}.py"] {
            std::fs::write(dir.join(name), "").unwrap();
        }
        std::os::unix::fs::symlink("judged.py", dir.join("link.py")).unwrap();
        // Two names a tool may both print as a\u{fffd}.py, which then names neither.
        let unclear = [&b"a\xe8.py"[..], b"a\xe9.py"].map(|n| OsString::from_vec(n.to_vec()));
        let judged = JudgedFiles::new([&["judged.py".into()], &unclear[..]].concat());
        let absolute = dir.join("ignored.py");
        assert!(judged.leaves_out(b"ignored.py", &dir));
        assert!(judged.leaves_out(absolute.as_os_str().as_bytes(), &dir));
        for shown in ["judged.py", "link.py", "missing.py", ".", "a\u{fffd}.py"] {
            assert!(!judged.leaves_out(shown.as_bytes(), &dir), "{shown}");
        }
        for name in ["ignored.py: b.py", "\nignored.py"] {
            assert!(!JudgedFiles::new(vec![name.into()]).leaves_out(b"ignored.py", &dir), "{name:?}");
        }
    }
}
