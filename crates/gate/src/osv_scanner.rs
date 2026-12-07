//! Running osv-scanner over lock files, as the advisories and licenses checks do, and reading the JSON report it prints
//! (<https://google.github.io/osv-scanner/output/>).

use std::ffi::{OsStr, OsString};
use std::path::Path;

use serde::de::DeserializeOwned;

use crate::tool::tool_process;

/// The program the checks run, which they find on PATH.
pub const OSV_SCANNER: &str = "osv-scanner";

/// osv-scanner's argv to scan `lockfiles`, paths below the directory it runs in, with `options` besides
/// `scan source --format json`.
pub fn osv_scanner_argv<'a>(
    options: &[impl AsRef<OsStr>],
    lockfiles: impl IntoIterator<Item = &'a Path>,
) -> Vec<OsString> {
    let mut argv: Vec<OsString> = [OSV_SCANNER, "scan", "source", "--format", "json"].map(OsString::from).into();
    argv.extend(options.iter().map(|option| option.as_ref().to_os_string()));
    for path in lockfiles {
        // `<parser>:<path>`, the parser named as the file is, so that a colon in the path is not read as one's end.
        let mut lockfile = path.file_name().unwrap_or_default().to_os_string();
        lockfile.push(":");
        lockfile.push(path.as_os_str());
        argv.extend([OsString::from("--lockfile"), lockfile]);
    }
    argv
}

/// The report osv-scanner prints when `argv` ([`osv_scanner_argv`]) runs in `cwd`, read as `T`; None when the files
/// lock no package between them. Err with the failed condition, a sentence, when osv-scanner is missing, fails, does
/// not finish within process::TOOL_TIMEOUT seconds or prints no report `T` reads.
pub fn osv_scanner_report<T: DeserializeOwned>(argv: &[OsString], cwd: &Path) -> Result<Option<T>, String> {
    let argv: Vec<&OsStr> = argv.iter().map(OsString::as_os_str).collect();
    let done = tool_process(OSV_SCANNER, &argv, cwd)?;
    // 1 means it found what it reports, an advisory or a license off the list, 0 nothing, and 128 that the files lock
    // no package between them (<https://google.github.io/osv-scanner/output/#return-codes>).
    if done.status == 128 {
        return Ok(None);
    }
    if !matches!(done.status, 0 | 1) {
        return Err(format!("`{OSV_SCANNER}` failed with exit status {}: {}", done.status, done.said()));
    }
    serde_json::from_slice(&done.stdout)
        .map(Some)
        .map_err(|e| format!("`{OSV_SCANNER}` printed no report the gate could read: {e}."))
}

/// The failed condition that osv-scanner did not run, `why` saying what stopped it.
pub fn not_run(why: &str) -> String {
    format!("`{OSV_SCANNER}` did not run: {why}.")
}
