//! The compiled dependencies the misses-change check's Rust runs (rust.rs) take over from the build that the project's
//! own `cargo llvm-cov` left in its working tree. What is known here of a target directory is Cargo's layout of one
//! (<https://doc.rust-lang.org/cargo/reference/build-cache.html>) and where cargo-llvm-cov 0.9.1 has Cargo put it.

use std::collections::HashMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use crate::budget::Budget;
use crate::copies::{copy, failed};

/// Copies into `target_dir`, a target directory for cargo-llvm-cov (`CARGO_LLVM_COV_TARGET_DIR`) that need not exist,
/// what the cargo-llvm-cov build under `tree_build_dir`, the build directory `cargo metadata` gives for a workspace,
/// holds of every package not named in `members`, the workspace's own, so that a run there compiles only the members.
/// The build is only read.
///
/// Nothing of a member is copied: cargo-llvm-cov reports on every executable of a member it finds in its target
/// directory, and an older build's would credit a test with lines the working tree's test does not run.
///
/// It is Cargo that decides whether a copied dependency still fits, by the fingerprint copied with it, and compiles one
/// that does not. So nothing here fails a run: a dependency that cannot be read or written, that `target_dir` holds
/// already, or that `budget` has no time left for, is left out, as all are when there is no such build.
pub(super) fn copy_dependencies(tree_build_dir: &Path, members: &[String], target_dir: &Path, budget: &Budget) {
    let built = tree_build_dir.join("llvm-cov-target");
    // The runs build with Cargo's dev profile, in debug/, or in <triple>/debug/ too where the project's Cargo
    // configuration sets a target.
    let triples = entries(&built).into_iter().filter(|name| built.join(name).join("debug").is_dir());
    for profile_dir in triples.map(|triple| Path::new(&triple).join("debug")).chain([PathBuf::from("debug")]) {
        copy_units(&built.join(&profile_dir), members, &target_dir.join(&profile_dir), budget);
    }
}

/// [`copy_dependencies`] for one profile's directory, `src`, to `dst`.
///
/// Cargo names each unit it compiles or runs `<package>-<hash>`: so are its directory in .fingerprint/, which every
/// unit has, and the one in build/ of a build script; the files it makes in deps/ end in `-<hash>`, before any
/// extension.
fn copy_units(src: &Path, members: &[String], dst: &Path, budget: &Budget) {
    let mut made: HashMap<String, Vec<OsString>> = HashMap::new();
    for file in entries(&src.join("deps")) {
        let stem = file.to_string_lossy().split('.').next().unwrap_or_default().to_string();
        if let Some((_, hash)) = stem.rsplit_once('-') {
            made.entry(hash.to_string()).or_default().push(file);
        }
    }
    for unit in entries(&src.join(".fingerprint")) {
        let name = unit.to_string_lossy();
        let Some((package, hash)) = name.rsplit_once('-') else { continue };
        let fingerprint = Path::new(".fingerprint").join(&unit);
        if members.iter().any(|member| member == package) || dst.join(&fingerprint).exists() {
            continue;
        }
        if budget.left().is_zero() {
            return;
        }
        let deps = made.get(hash).into_iter().flatten().map(|file| Path::new("deps").join(file));
        let build = Some(Path::new("build").join(&unit)).filter(|dir| src.join(dir).is_dir());
        // The fingerprint last: without it, Cargo compiles the unit whatever else of it was copied.
        for part in deps.chain(build).chain([fingerprint]) {
            if copy_with_times(&src.join(&part), &dst.join(&part)).is_err() {
                break;
            }
        }
    }
}

/// Copies `src`, a file or a directory with all it holds, to `dst`, making the directories above it, and gives each
/// file the time `src`'s was last modified, by which Cargo tells whether what it compiled is older than what it
/// compiled it from. Errs, a clause, when `dst` exists or a part cannot be copied.
fn copy_with_times(src: &Path, dst: &Path) -> Result<(), String> {
    let parent = dst.parent().unwrap_or(Path::new("/"));
    std::fs::create_dir_all(parent).map_err(|e| failed("make", parent, &e))?;
    copy(src, dst)?;
    keep_times(src, dst).map_err(|e| failed("set the time of", dst, &e))
}

/// Gives each file at or below `dst`, a copy of `src`, the time its original was last modified; links are left as they
/// are. Errs with the system's error.
fn keep_times(src: &Path, dst: &Path) -> std::io::Result<()> {
    let meta = src.symlink_metadata()?;
    if meta.is_dir() {
        for entry in std::fs::read_dir(src)? {
            let name = entry?.file_name();
            keep_times(&src.join(&name), &dst.join(&name))?;
        }
    } else if meta.is_file() {
        std::fs::File::open(dst)?.set_modified(meta.modified()?)?;
    }
    Ok(())
}

/// The names of what the directory `dir` holds, in no order; none when it cannot be read.
fn entries(dir: &Path) -> Vec<OsString> {
    std::fs::read_dir(dir).into_iter().flatten().flatten().map(|entry| entry.file_name()).collect()
}
