//! The compiled dependencies the misses-change check's Rust runs (rust.rs) take over from the build that the project's
//! own `cargo llvm-cov` left in its working tree. What is known here of a target directory is Cargo's layout of one
//! (<https://doc.rust-lang.org/cargo/reference/build-cache.html>), its fingerprints as Cargo 1.99 writes them, and
//! where cargo-llvm-cov 0.9.1 has Cargo put it.

use std::collections::{HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde::Deserialize;

use crate::budget::Budget;
use crate::copies::{copy, failed, remove_entry};

/// Copies into `target_dir`, a target directory for cargo-llvm-cov (`CARGO_LLVM_COV_TARGET_DIR`) that need not exist,
/// the compiled dependencies that the package `package` was last built with in the cargo-llvm-cov build under
/// `tree_build_dir`, the build directory `cargo metadata` gives for a workspace, so that a run of its tests there need
/// not compile them. The build is only read.
///
/// Left out are the workspace's own packages, `members`: Cargo compiles a member again when its sources are newer than
/// what it compiled, as they are in a copy of the tree. So are what that build holds of older versions, features and
/// flags, which Cargo never removes, and what `target_dir` holds already.
///
/// It is Cargo that decides whether a copied dependency fits a run, by the fingerprint copied with it, and compiles one
/// that does not. So nothing is lost but time when there is no such build, or it cannot be read, or `budget` runs out
/// meanwhile. When a file cannot be copied, as on a full disk, all that this call copied is removed again.
pub(super) fn copy_dependencies(
    tree_build_dir: &Path,
    package: &str,
    members: &[String],
    target_dir: &Path,
    budget: &Budget,
) {
    let built = tree_build_dir.join("llvm-cov-target");
    // The runs build with Cargo's dev profile, in debug/, or in <triple>/debug/ too where the project's Cargo
    // configuration sets a target, what runs on the host, as a build script, staying in debug/.
    let triples = entries(&built).into_iter().filter(|name| built.join(name).join("debug").is_dir());
    let profile_dirs = triples.map(|triple| Path::new(&triple).join("debug")).chain([PathBuf::from("debug")]);
    let mut copied = vec![];
    for part in parts_built_for(package, members, &built, profile_dirs) {
        if budget.left().is_zero() {
            return;
        }
        let dst = target_dir.join(&part);
        if dst.symlink_metadata().is_ok() {
            continue;
        }
        copied.push(dst);
        if copy_with_times(&built.join(&part), &target_dir.join(&part)).is_err() {
            for dst in &copied {
                #[expect(clippy::let_underscore_must_use, reason = "what stays, Cargo weighs as it does the rest")]
                let _ = remove_entry(dst);
            }
            return;
        }
    }
}

/// A unit of a target directory: one crate Cargo compiled in one way, or one build script it ran.
struct Unit {
    /// Its profile's directory, from the target directory.
    profile_dir: PathBuf,
    /// Its name there, `<package>-<hash>`.
    name: String,
    /// What it is of its package, as `lib-serde` or `test-integration-test-cli`.
    kind: String,
    /// Its fingerprint, and those of the units it was compiled with.
    fingerprint: u64,
    dependencies: Vec<u64>,
    /// When it was last compiled.
    compiled: SystemTime,
}

impl Unit {
    fn package(&self) -> &str {
        self.name.rsplit_once('-').map_or("", |(package, _)| package)
    }
}

/// What the units of `target_dir`'s `profile_dirs` consist of that `package` was last compiled with, directly or through
/// others, less those of `members`: files and directories, by their paths from `target_dir`. A unit's fingerprint
/// comes after the rest of it, since Cargo compiles a unit without one whatever else of it is there.
fn parts_built_for(
    package: &str,
    members: &[String],
    target_dir: &Path,
    profile_dirs: impl Iterator<Item = PathBuf>,
) -> Vec<PathBuf> {
    // The files of each profile's directory's deps/, by that directory and the hash their names end in.
    let mut compiled: HashMap<(PathBuf, String), Vec<PathBuf>> = HashMap::new();
    let mut units = vec![];
    for profile_dir in profile_dirs {
        for file in entries(&target_dir.join(&profile_dir).join("deps")) {
            let shown = file.to_string_lossy();
            let stem = shown.split('.').next().unwrap_or_default();
            if let Some((_, hash)) = stem.rsplit_once('-') {
                let path = profile_dir.join("deps").join(&file);
                compiled.entry((profile_dir.clone(), hash.to_string())).or_default().push(path);
            }
        }
        for name in entries(&target_dir.join(&profile_dir).join(".fingerprint")) {
            units.extend(name.to_str().into_iter().flat_map(|name| units_named(name, target_dir, &profile_dir)));
        }
    }
    let mut parts = vec![];
    for unit in last_built_with(package, &units) {
        if members.iter().any(|member| member == unit.package()) {
            continue;
        }
        let hash = unit.name.rsplit_once('-').map_or("", |(_, hash)| hash).to_string();
        parts.extend(compiled.get(&(unit.profile_dir.clone(), hash)).into_iter().flatten().cloned());
        // A build script's program, or what one wrote.
        let build = unit.profile_dir.join("build").join(&unit.name);
        parts.extend(Some(build).filter(|dir| target_dir.join(dir).is_dir()));
        parts.push(unit.profile_dir.join(".fingerprint").join(&unit.name));
    }
    parts
}

/// The units of `units` that `package`'s last build used, its own included, in no order: of each kind of unit it has,
/// as its library or one of its tests, the one compiled last, and all that those were compiled with.
fn last_built_with<'u>(package: &str, units: &'u [Unit]) -> Vec<&'u Unit> {
    let mut last: HashMap<&str, &Unit> = HashMap::new();
    for unit in units.iter().filter(|unit| unit.package() == package) {
        let newest = last.entry(&unit.kind).or_insert(unit);
        if unit.compiled > newest.compiled {
            *newest = unit;
        }
    }
    let mut by_fingerprint: HashMap<u64, Vec<&Unit>> = HashMap::new();
    for unit in units {
        by_fingerprint.entry(unit.fingerprint).or_default().push(unit);
    }
    let mut out: Vec<&Unit> = last.into_values().collect();
    let mut seen: HashSet<u64> = out.iter().map(|unit| unit.fingerprint).collect();
    let mut next = 0;
    while let Some(unit) = out.get(next) {
        next += 1;
        for dependency in unit.dependencies.iter().filter(|dependency| seen.insert(**dependency)).collect::<Vec<_>>() {
            out.extend(by_fingerprint.get(dependency).into_iter().flatten());
        }
    }
    out
}

/// The units whose fingerprints the directory `name` of `profile_dir`'s .fingerprint/ holds: for each, its fingerprint
/// in hexadecimal, low byte first, in a file named after its kind, and what that was made of beside it, in a `.json`.
/// One that cannot be read so, as of a Cargo that writes them otherwise, is left out.
fn units_named(name: &str, target_dir: &Path, profile_dir: &Path) -> Vec<Unit> {
    /// What is read of that `.json`.
    #[derive(Deserialize)]
    struct MadeOf {
        /// The units it was compiled with: each one's package, its name there, whether it is public, its fingerprint.
        deps: Vec<(u64, String, bool, u64)>,
    }
    let dir = target_dir.join(profile_dir).join(".fingerprint").join(name);
    let read = |file: OsString| -> Option<Unit> {
        let kind = Path::new(&file).file_stem().filter(|_| Path::new(&file).extension() == Some(OsStr::new("json")))?;
        let made_of: MadeOf = serde_json::from_slice(&std::fs::read(dir.join(&file)).ok()?).ok()?;
        let fingerprint = u64::from_str_radix(&std::fs::read_to_string(dir.join(kind)).ok()?, 16).ok()?;
        Some(Unit {
            profile_dir: profile_dir.to_path_buf(),
            name: name.to_string(),
            kind: kind.to_str()?.to_string(),
            fingerprint: fingerprint.swap_bytes(),
            dependencies: made_of.deps.into_iter().map(|(_, _, _, fingerprint)| fingerprint).collect(),
            compiled: dir.join(kind).metadata().ok()?.modified().ok()?,
        })
    };
    entries(&dir).into_iter().filter_map(read).collect()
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

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::scratch::ScratchDir;

    /// Writes to the build under `tree`, as Cargo does, the unit `name`, its library `compiled` seconds into the epoch,
    /// with `fingerprint` and compiled with the units of `dependencies`, by theirs.
    fn put_unit(tree: &Path, name: &str, compiled: u64, fingerprint: u64, dependencies: &[u64]) {
        let debug = tree.join("llvm-cov-target/debug");
        let dir = debug.join(".fingerprint").join(name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::create_dir_all(debug.join("deps")).unwrap();
        std::fs::write(debug.join(format!("deps/lib{name}.rlib")), name).unwrap();
        let deps: Vec<(u64, &str, bool, u64)> = dependencies.iter().map(|d| (1, "dep", false, *d)).collect();
        std::fs::write(dir.join("lib.json"), serde_json::json!({"rustc": 1, "deps": deps}).to_string()).unwrap();
        std::fs::write(dir.join("lib"), format!("{:016x}", fingerprint.swap_bytes())).unwrap();
        let at = SystemTime::UNIX_EPOCH + Duration::from_secs(compiled);
        std::fs::File::open(dir.join("lib")).unwrap().set_modified(at).unwrap();
    }

    /// A build of a member calc, twice, first with old-1, then with new-2, which was compiled with deep-3 through the
    /// member other; and of other-9's own dependency lone-4.
    fn put_build(tree: &Path) {
        put_unit(tree, "calc-a", 10, 0xa, &[1]);
        put_unit(tree, "calc-b", 20, 0xb, &[2, 0xc]);
        put_unit(tree, "other-c", 20, 0xc, &[3]);
        put_unit(tree, "other-9", 30, 9, &[4]);
        for (name, fingerprint) in [("old-1", 1), ("new-2", 2), ("deep-3", 3), ("lone-4", 4)] {
            put_unit(tree, name, 5, fingerprint, &[]);
        }
    }

    /// What `dir`'s `within` holds, sorted.
    fn held(dir: &Path, within: &str) -> Vec<OsString> {
        let mut held = entries(&dir.join("debug").join(within));
        held.sort();
        held
    }

    #[test]
    fn only_what_the_package_was_last_built_with_is_copied_and_nothing_of_a_member() {
        let (tree, target) = (ScratchDir::new(), ScratchDir::new());
        put_build(&tree);
        let members = ["calc".to_string(), "other".to_string()];
        let budget = Budget::ending_in(60, Duration::from_secs(60));
        copy_dependencies(&tree, "calc", &members, &target, &budget);
        assert_eq!(held(&target, ".fingerprint"), ["deep-3", "new-2"]);
        assert_eq!(held(&target, "deps"), ["libdeep-3.rlib", "libnew-2.rlib"]);
        let time = |dir: PathBuf| dir.join("debug/.fingerprint/new-2/lib").metadata().unwrap().modified().unwrap();
        assert_eq!(time(target.to_path_buf()), time(tree.join("llvm-cov-target")));
        // A later run, of another package, adds that one's.
        copy_dependencies(&tree, "other", &members, &target, &budget);
        assert_eq!(held(&target, ".fingerprint"), ["deep-3", "lone-4", "new-2"]);
    }

    #[test]
    fn a_file_that_cannot_be_copied_leaves_nothing_copied() {
        let (tree, target) = (ScratchDir::new(), ScratchDir::new());
        put_build(&tree);
        // A file where the fingerprints' directory would go.
        std::fs::create_dir_all(target.join("debug")).unwrap();
        std::fs::write(target.join("debug/.fingerprint"), "").unwrap();
        let budget = Budget::ending_in(60, Duration::from_secs(60));
        copy_dependencies(&tree, "calc", &["calc".to_string(), "other".to_string()], &target, &budget);
        assert_eq!(held(&target, "deps"), Vec::<OsString>::new());
    }
}
