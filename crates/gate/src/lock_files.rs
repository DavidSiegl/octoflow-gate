//! Lock files a change leaves out of step with what they lock: a uv project's `uv.lock` with its `pyproject.toml`, and
//! a Go module's `go.mod` and `go.sum` with its code's imports. Each is a failed condition, as a Rust workspace's stale
//! `Cargo.lock` is through clippy's `--locked` (clippy.rs), since the next build of such a tree resolves other
//! dependencies than the author's did.
//!
//! The gate asks the project's own tool: `uv lock --check` where a uv project's lock file is beside or above an edited
//! manifest, `go mod tidy -diff` in each Go module the change edits. Either may reach the network to resolve what it
//! has not cached. A Python project with no `uv.lock`, as one on Poetry or pip-tools, is not checked.

use std::collections::{BTreeSet, HashSet};
use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::Path;

use crate::change::{still_held, Change};
use crate::glob::Globs;
use crate::golangci::linted_module;
use crate::tool::tool_process;
use crate::text;

/// The failed conditions for the lock files `change` leaves out of step, in path order, uv's first: one for each
/// that is, naming it, and one for each check that could not run, naming the lock file it was for and quoting the
/// tool. A uv project is checked when the change adds, edits, removes or moves a `pyproject.toml` or `uv.lock` at or
/// below the directory of the `uv.lock` nearest above it in the working tree, unless that `uv.lock` is a test's
/// support file (settings' `test_support`), as a fixture project's is. A Go module is checked when the change does so
/// to a `.go` file the go tool builds into its packages, or to the `go.mod` or `go.sum` of a directory the go tool does
/// not leave out of `./...`, the module being that of the nearest `go.mod` above, unless the go tool leaves it out of
/// `./...` (golangci::linted_module) or a `go.work` uses it, committed, ignored or named by `GOWORK` (in_workspace):
/// `go mod tidy` ignores the workspace, so it cannot resolve a sibling module the workspace alone provides. Call it
/// before any command that may rewrite a lock file, as `uv run` does a stale one.
pub fn stale_lock_files(change: &Change) -> Vec<String> {
    // A project or module the change deleted without staging is no longer there to check.
    let judged: HashSet<&[u8]> =
        change.judged.iter().filter(|p| still_held(&change.root, p)).map(|p| p.as_bytes()).collect();
    let touched: Vec<&[u8]> = change
        .files
        .iter()
        .flat_map(|f| [&f.before, &f.after])
        .flatten()
        .map(|p| p.as_bytes())
        .collect();
    let (uv_locks, go_mods) = locks_to_check(&touched, &judged, &change.settings.test_support);
    let uv = uv_locks
        .iter()
        .filter_map(|lock| uv_condition(&change.root, OsStr::from_bytes(lock)));
    let go = go_mods
        .iter()
        .filter_map(|module| go_condition(&change.root, OsStr::from_bytes(module)));
    uv.chain(go).collect()
}

/// The `uv.lock` files and the `go.mod` files, by path from the tree's top, whose projects and modules a change that
/// touches the files `touched` must leave in step, as [`stale_lock_files`] chooses them, `judged` being the working
/// tree's files that it still holds and `test_support` the globs of a test's support files.
fn locks_to_check(
    touched: &[&[u8]],
    judged: &HashSet<&[u8]>,
    test_support: &Globs,
) -> (BTreeSet<Vec<u8>>, BTreeSet<Vec<u8>>) {
    let (mut uv_locks, mut go_mods) = (BTreeSet::new(), BTreeSet::new());
    for path in touched {
        let (dir, name) = match path.iter().rposition(|&b| b == b'/') {
            Some(i) => path.split_at(i + 1),
            None => (&b""[..], *path),
        };
        if name == b"pyproject.toml" || name == b"uv.lock" {
            let lock = nearest(path, b"uv.lock", judged);
            uv_locks.extend(lock.filter(|l| !test_support.matches(OsStr::from_bytes(l))));
        }
        let manifest = name == b"go.mod" || name == b"go.sum";
        if lang_go::is_go(path)
            || (manifest && linted_module(OsStr::from_bytes(&[dir, b"go.mod"].concat())))
        {
            let module = nearest(path, b"go.mod", judged);
            go_mods.extend(module.filter(|m| linted_module(OsStr::from_bytes(m))));
        }
    }
    (uv_locks, go_mods)
}

/// The path of the file called `name` in the directory of `path`, or the nearest directory above it, the tree's top
/// the last, that `judged` holds; None when none does.
fn nearest(path: &[u8], name: &[u8], judged: &HashSet<&[u8]>) -> Option<Vec<u8>> {
    let parent = |p: &[u8]| -> usize { p.iter().rposition(|&b| b == b'/').map_or(0, |i| i + 1) };
    let mut dir = &path[..parent(path)];
    loop {
        let candidate = [dir, name].concat();
        if judged.contains(candidate.as_slice()) {
            return Some(candidate);
        }
        if dir.is_empty() {
            return None;
        }
        let up = &dir[..dir.len() - 1];
        dir = &up[..parent(up)];
    }
}

/// The failed condition for the uv project whose lock file is `lock`, from `root`, the tree's top: None when `uv lock
/// --check` there passes.
fn uv_condition(root: &Path, lock: &OsStr) -> Option<String> {
    let shown = text::shown_path(lock);
    let dir = root.join(Path::new(lock).parent().unwrap_or(Path::new("")));
    let argv = ["uv", "lock", "--check"].map(OsStr::new);
    let done = match tool_process("uv", &argv, &dir) {
        Ok(done) if done.status == 0 => return None,
        Ok(done) => done,
        Err(problem) => return Some(format!("`{shown}` could not be checked: {problem}")),
    };
    // uv 0.12 says "The lockfile at `uv.lock` needs to be updated" for a stale lock file, and exits 1 for any error;
    // another wording of it is still a failed condition, quoting uv.
    let stderr = text::lossless(&done.stderr);
    let error = stderr
        .lines()
        .find_map(|l| l.strip_prefix("error: "))
        .map(text::shortened);
    match error {
        Some(error) if error.contains("needs to be updated") => Some(format!(
            "`{shown}` is out of step with its project's `pyproject.toml`: `uv lock --check` says it needs to be \
             updated. Run `uv lock` beside it and add the lock file to the change."
        )),
        error => Some(format!(
            "`{shown}` could not be checked: `uv lock --check` failed with exit status {}: {}",
            done.status,
            error.unwrap_or_else(|| done.said())
        )),
    }
}

/// The failed condition for the Go module whose `go.mod` is `manifest`, from `root`, the tree's top: None when `go
/// mod tidy -diff` there would change nothing, or when the module is a workspace's, which it does not judge.
fn go_condition(root: &Path, manifest: &OsStr) -> Option<String> {
    let shown = text::shown_path(manifest);
    let module = Path::new(manifest).parent().unwrap_or(Path::new(""));
    match in_workspace(&root.join(module)) {
        Ok(true) => return None,
        Ok(false) => {}
        Err(problem) => return Some(format!("`{shown}` could not be checked: {problem}")),
    }
    let argv = ["go", "mod", "tidy", "-diff"].map(OsStr::new);
    let done = match tool_process("go", &argv, &root.join(module)) {
        Ok(done) if done.status == 0 => return None,
        Ok(done) => done,
        Err(problem) => return Some(format!("`{shown}` could not be checked: {problem}")),
    };
    let rewritten: Vec<String> = tidy_rewrites(&done.stdout)
        .into_iter()
        .map(|name| {
            format!(
                "`{}`",
                text::shown_path(module.join(OsString::from_vec(name)).as_os_str())
            )
        })
        .collect();
    if rewritten.is_empty() {
        // go prints what it looked up as it goes; the error that stopped it is its last line.
        let stderr = text::lossless(&done.stderr);
        let error = stderr
            .lines()
            .map(text::py_strip)
            .rfind(|l| !l.is_empty())
            .map(text::shortened);
        return Some(format!(
            "`{shown}` could not be checked: `go mod tidy -diff` failed with exit status {}: {}",
            done.status,
            error.unwrap_or_else(|| done.said())
        ));
    }
    Some(format!(
        "{} {} out of step with the module's code: `go mod tidy -diff` would change {}. Run `go mod tidy` beside `{}` \
         and add the result to the change.",
        text::series(&rewritten, None),
        if rewritten.len() == 1 { "is" } else { "are" },
        if rewritten.len() == 1 { "it" } else { "them" },
        shown
    ))
}

/// Whether the module in `dir` is a workspace's: the `go.work` the go tool finds from `dir` (`go env GOWORK`, the
/// nearest at or above `dir`, or the one the `GOWORK` variable names) has a `use` directive for `dir`. A go.work that
/// uses other modules alone does not make it one, nor does `GOWORK=off`. Err is a sentence quoting the go tool when it
/// cannot say.
fn in_workspace(dir: &Path) -> Result<bool, String> {
    let printed = go_output(&["env", "GOWORK"].map(OsStr::new), dir)?;
    let gowork = OsStr::from_bytes(printed.trim_ascii());
    if gowork.is_empty() || gowork == "off" {
        return Ok(false);
    }
    let printed = go_output(
        &[
            OsStr::new("work"),
            OsStr::new("edit"),
            OsStr::new("-json"),
            gowork,
        ],
        dir,
    )?;
    let work: serde_json::Value = serde_json::from_slice(&printed)
        .map_err(|e| format!("`go work edit -json` printed what is not JSON: {e}"))?;
    // A use directive's path is relative to the go.work's directory, or absolute; one that does not exist is no module.
    let work_dir = Path::new(gowork).parent().unwrap_or(Path::new("/"));
    let module = std::fs::canonicalize(dir)
        .map_err(|e| format!("its directory could not be resolved: {e}"))?;
    let uses = work["Use"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    Ok(uses
        .iter()
        .filter_map(|u| u["DiskPath"].as_str())
        .filter_map(|path| std::fs::canonicalize(work_dir.join(path)).ok())
        .any(|used| used == module))
}

/// What `go` with `args`, run in `dir`, printed to standard output; Err is a sentence quoting it when it could not
/// run or exited other than 0.
fn go_output(args: &[&OsStr], dir: &Path) -> Result<Vec<u8>, String> {
    let argv: Vec<&OsStr> = std::iter::once(OsStr::new("go"))
        .chain(args.iter().copied())
        .collect();
    let done = tool_process("go", &argv, dir)?;
    if done.status != 0 {
        let shown: Vec<String> = argv
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        return Err(format!(
            "`{}` failed with exit status {}: {}",
            shown.join(" "),
            done.status,
            done.said()
        ));
    }
    Ok(done.stdout)
}

/// The names of the files, in the module's directory, that `go mod tidy -diff` printed as `stdout` would rewrite: one
/// for each `diff current/<name> tidy/<name>` line, the header of the unified diff go prints for each.
fn tidy_rewrites(stdout: &[u8]) -> Vec<Vec<u8>> {
    stdout
        .split(|&b| b == b'\n')
        .filter_map(|line| line.strip_prefix(b"diff current/"))
        .filter_map(|rest| rest.split(|&b| b == b' ').next())
        .map(<[u8]>::to_vec)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn checked(touched: &[&str], judged: &[&str]) -> (Vec<String>, Vec<String>) {
        let touched: Vec<&[u8]> = touched.iter().map(|p| p.as_bytes()).collect();
        let judged: HashSet<&[u8]> = judged.iter().map(|p| p.as_bytes()).collect();
        let support = Globs::new(&["**/tests/**"]);
        let (uv, go) = locks_to_check(&touched, &judged, &support);
        let shown = |paths: BTreeSet<Vec<u8>>| {
            paths
                .into_iter()
                .map(|p| String::from_utf8(p).unwrap())
                .collect()
        };
        (shown(uv), shown(go))
    }

    #[test]
    fn a_manifest_is_checked_against_the_nearest_uv_lock_at_or_above_it() {
        let judged = [
            "uv.lock",
            "pyproject.toml",
            "app/pyproject.toml",
            "lib/uv.lock",
            "lib/pyproject.toml",
        ];
        assert_eq!(checked(&["app/pyproject.toml"], &judged).0, ["uv.lock"]);
        assert_eq!(
            checked(&["lib/pyproject.toml", "lib/uv.lock"], &judged).0,
            ["lib/uv.lock"]
        );
        assert_eq!(
            checked(&["pyproject.toml", "lib/pyproject.toml"], &judged).0,
            ["lib/uv.lock", "uv.lock"]
        );
    }

    #[test]
    fn a_project_with_no_uv_lock_and_other_files_are_not_checked_by_uv() {
        let judged = ["pyproject.toml", "poetry.lock", "requirements.txt", "a.py"];
        assert_eq!(
            checked(
                &["pyproject.toml", "poetry.lock", "requirements.txt", "a.py"],
                &judged
            )
            .0,
            [""; 0]
        );
        // A lock file the change removes leaves nothing to check.
        assert_eq!(checked(&["uv.lock"], &["pyproject.toml"]).0, [""; 0]);
    }

    #[test]
    fn go_source_go_mod_and_go_sum_are_checked_in_their_nearest_module() {
        let judged = ["go.mod", "a.go", "sub/go.mod", "sub/go.sum", "sub/pkg/b.go"];
        assert_eq!(checked(&["a.go"], &judged).1, ["go.mod"]);
        assert_eq!(
            checked(&["sub/pkg/b.go", "sub/go.sum"], &judged).1,
            ["sub/go.mod"]
        );
        assert_eq!(
            checked(&["sub/go.mod", "lone.go"], &judged).1,
            ["go.mod", "sub/go.mod"]
        );
        assert_eq!(checked(&["gone/c.go"], &["x.go"]).1, [""; 0]);
    }

    #[test]
    fn go_the_go_tool_leaves_out_is_not_checked() {
        let judged = ["go.mod", "testdata/m/go.mod", "testdata/m/go.sum"];
        for touched in [
            "testdata/m/go.sum",
            "testdata/m/a.go",
            "vendor/x/y.go",
            "_tools/t.go",
            "go.work",
            "a_go",
        ] {
            assert_eq!(checked(&[touched], &judged).1, [""; 0], "{touched}");
        }
    }

    #[test]
    fn a_fixture_project_s_uv_lock_is_not_checked() {
        let judged = [
            "uv.lock",
            "tests/fixtures/proj/uv.lock",
            "tests/fixtures/proj/pyproject.toml",
        ];
        assert_eq!(
            checked(&["tests/fixtures/proj/pyproject.toml"], &judged).0,
            [""; 0]
        );
    }

    #[test]
    fn a_go_sum_in_a_directory_the_go_tool_leaves_out_does_not_check_the_module_above() {
        assert_eq!(
            checked(
                &["testdata/fixture/go.sum"],
                &["go.mod", "testdata/fixture/go.sum"]
            )
            .1,
            [""; 0]
        );
    }

    #[test]
    fn tidy_rewrites_are_the_files_of_go_s_diff_headers() {
        let printed = b"diff current/go.mod tidy/go.mod\n--- current/go.mod\n+++ tidy/go.mod\n@@ -1 +1,2 @@\n \
                        +require x v1\n\ndiff current/go.sum tidy/go.sum\n--- current/go.sum\n";
        assert_eq!(
            tidy_rewrites(printed),
            [b"go.mod".to_vec(), b"go.sum".to_vec()]
        );
        assert_eq!(tidy_rewrites(b""), Vec::<Vec<u8>>::new());
    }
}
