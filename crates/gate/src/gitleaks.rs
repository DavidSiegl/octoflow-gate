//! gitleaks as one of the gate's linters (linters::LINTERS): the secrets, such as an API key or a private key, written
//! in the files it is given, as the working tree holds them, without git's history.
//!
//! Which secrets it looks for is the project's own choice, as clippy's lints are a workspace's: the `.gitleaks.toml` at
//! the tree's top, else gitleaks' default rules. The fingerprints a `.gitleaksignore` at the top lists are left out,
//! and so is a line that holds `gitleaks:allow`, which suppressions::added_suppressions lists. No configuration from
//! outside the tree, which no change shows, such as gitleaks' GITLEAKS_CONFIG variable, changes the findings. A
//! finding never quotes the secret: gitleaks redacts it, and the gate keeps only the rule's description and the
//! finding's fingerprint, the `path:rule:line` a `.gitleaksignore` lists to leave it out. A suppression of another
//! linter's on the same line is quoted as any is (suppressions::added_suppressions).
//!
//! gitleaks scans a directory, not a list of files, so the gate scans a copy of the files it is given, in a directory
//! of its own under the system's temporary directory, at their paths from the tree's top: the tree's other files, such
//! as a build's output, are left out. The copy is hard links where the temporary directory shares the tree's
//! filesystem, and otherwise a full copy, as the copies of other checks are (copies.rs).

use std::ffi::OsString;
use std::path::Path;

use serde::Deserialize;

use crate::config_edits::GITLEAKS_CONFIG_NAMES;
use crate::paths::file_at;
use crate::report::Finding;
use crate::scratch_directory::ScratchDirectory;
use crate::tool::{tool_process, JudgedFiles};

/// The configuration that gives gitleaks its default rules, for a tree without a `.gitleaks.toml` of its own.
const DEFAULT_RULES: &str = "[extend]\nuseDefault = true\n";

/// One finding of gitleaks' JSON report, the fields the gate reads.
#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Leak {
    #[serde(rename = "RuleID")]
    rule_id: String,
    description: String,
    /// From 1: the line the secret starts on.
    start_line: u32,
    /// From the top of the directory it scanned.
    file: String,
    /// What a `.gitleaksignore` lists to leave the finding out, `path:rule:line`.
    fingerprint: String,
}

/// gitleaks' findings over `files`, the judged files it reads, in the tree whose top level is `root`, and the failed
/// conditions it caused, as linters::Linter::run says, `name` being the linter's. Each finding is an `error` named
/// `gitleaks <rule>`, whose message is the rule's description and the finding's fingerprint. The judged
/// [`GITLEAKS_CONFIG_NAMES`] apply whether or not they are among `files`. A file that is not a regular file, such as a
/// symbolic link, is not scanned, as gitleaks does not follow one; the file it names is scanned when it is among
/// `files`; nor is one the working tree no longer holds. A judged configuration that cannot be stat'ed, a file that
/// cannot be copied to be scanned, or a directory to copy them into that cannot be made or removed, is a failed
/// condition.
pub fn run(name: &str, root: &Path, files: &[OsString], judged: &JudgedFiles) -> (Vec<Finding>, Vec<String>) {
    let dir = match ScratchDirectory::new(&std::env::temp_dir()) {
        Ok(dir) => dir,
        Err(e) => {
            return (vec![], vec![format!("`{name}` did not run: could not make a directory to run it in: {e}.")])
        }
    };
    let (found, mut conditions) = match scan(name, root, files, judged, dir.path()) {
        Ok(found) => (found, vec![]),
        Err(problem) => (vec![], vec![problem]),
    };
    let path = dir.path().to_path_buf();
    if let Err(e) = dir.remove() {
        conditions.push(format!("Could not remove the directory `{name}` ran in, `{}`: {e}.", path.display()));
    }
    (found, conditions)
}

/// [`run`]'s findings, with `scratch`, an empty directory, to copy the files into and keep the default rules in; or
/// the one failed condition, a sentence naming the linter.
fn scan(
    name: &str,
    root: &Path,
    files: &[OsString],
    judged: &JudgedFiles,
    scratch: &Path,
) -> Result<Vec<Finding>, String> {
    let configs: Vec<OsString> =
        GITLEAKS_CONFIG_NAMES.iter().map(OsString::from).filter(|c| judged.listed.contains(c)).collect();
    // Before the copy, which leaves out what is no regular file, a link that cannot be followed too.
    for config in &configs {
        file_at(root, Path::new(config))
            .map_err(|unstatable| format!("`{name}` did not run: could not stat its configuration {unstatable}."))?;
    }
    let copy = scratch.join("tree");
    std::fs::create_dir(&copy)
        .map_err(|e| format!("`{name}` did not run: could not make the directory to scan: {e}."))?;
    // The configuration is the project's whatever files gate.toml narrows gitleaks to, though a file it extends is
    // copied only when among `files`; a finding in it is reported only when gitleaks reads it.
    for f in files.iter().chain(configs.iter().filter(|c| !files.contains(c))) {
        copy_file(&root.join(f), &copy.join(f)).map_err(|e| {
            format!("`{name}` did not run: could not copy `{}` to scan it: {e}.", crate::text::shown_path(f))
        })?;
    }
    let own = copy.join(GITLEAKS_CONFIG_NAMES[0]);
    let config = if own.is_file() {
        own
    } else {
        let default = scratch.join("default.toml");
        std::fs::write(&default, DEFAULT_RULES)
            .map_err(|e| format!("`{name}` did not run: could not write its default configuration: {e}."))?;
        default
    };
    // --exit-code 0: gitleaks exits 1 both on finding a secret and on failing, so only a failure is non-zero. It reads
    // the .gitleaksignore of the directory it runs in, the copy's top.
    let mut argv: Vec<&std::ffi::OsStr> = ["gitleaks", "dir", ".", "--config"].map(std::ffi::OsStr::new).to_vec();
    argv.push(config.as_os_str());
    let flags = ["--no-banner", "--no-color", "--redact", "--report-format", "json", "--report-path", "-"];
    argv.extend(flags.into_iter().chain(["--exit-code", "0", "--log-level", "error"]).map(std::ffi::OsStr::new));
    let done = tool_process(name, &argv, &copy)?;
    if done.status != 0 {
        return Err(format!("`{name}` failed with exit status {}: {}", done.status, done.said()));
    }
    let leaks: Vec<Leak> = serde_json::from_slice(&done.stdout)
        .map_err(|e| format!("`{name}` wrote no report the gate could read ({e}): {}", done.said()))?;
    let found = leaks.into_iter().filter_map(|leak| {
        let path = judged.name_of(leak.file.as_bytes(), &copy).filter(|p| files.contains(p))?;
        Some(Finding {
            path: Some(path),
            line: Some(leak.start_line),
            severity: "error".into(),
            rule: format!("{name} {}", leak.rule_id),
            message: format!("{} (fingerprint `{}`)", leak.description, leak.fingerprint),
        })
    });
    Ok(found.collect())
}

/// Puts a copy of the regular file at `src` at `dst`, making the directories above it: a hard link where one can be
/// made, so that a tree on the same filesystem is not copied byte by byte. Does nothing for anything else at `src`,
/// such as a symbolic link, nor when nothing is there. Errs when `src` cannot be read or `dst` cannot be made.
fn copy_file(src: &Path, dst: &Path) -> std::io::Result<()> {
    match std::fs::symlink_metadata(src) {
        Ok(meta) if meta.is_file() => {}
        Ok(_) => return Ok(()),
        Err(e) if matches!(e.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory) => return Ok(()),
        Err(e) => return Err(e),
    }
    if let Some(parent) = dst.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::hard_link(src, dst).or_else(|_| std::fs::copy(src, dst).map(|_| ()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_leak_is_read_from_gitleaks_json_by_its_pascal_case_fields() {
        let report = br#"[{"RuleID": "aws-access-token", "Description": "AWS key", "StartLine": 3, "EndLine": 3,
            "Match": "REDACTED", "Secret": "REDACTED", "File": "a/b.py", "Fingerprint": "a/b.py:aws-access-token:3"}]"#;
        let leaks: Vec<Leak> = serde_json::from_slice(report).unwrap();
        let leak = &leaks[0];
        assert_eq!((leak.rule_id.as_str(), leak.description.as_str()), ("aws-access-token", "AWS key"));
        assert_eq!((leak.start_line, leak.file.as_str()), (3, "a/b.py"));
        assert_eq!(leak.fingerprint, "a/b.py:aws-access-token:3");
    }
}
