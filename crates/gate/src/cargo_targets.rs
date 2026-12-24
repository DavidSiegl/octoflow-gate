//! The Cargo targets of a copy of a tree that build its Rust files, as the checks that run a change's Rust tests in
//! the copy, one target at a time, place each test: passes-at-base's Rust half in a copy of the base, misses-change's
//! in one of the working tree.

use std::collections::{HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::budget::Budget;
use crate::changed_tests::ChangedTest;
use crate::copies::failed;
use crate::process::{run_with, Extras};
use crate::rust_test::RustTest;
use crate::sources::project_dir;
use crate::text;

/// Which tree a copy holds, as a [`CrateLayout`]'s reasons name it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CopyOf {
    /// The base, passes-at-base's copy.
    Base,
    /// The working tree, misses-change's copy.
    WorkingTree,
}

impl CopyOf {
    /// Where a crate root or a run is, as a reason ends: "at the base" or "in the working tree".
    fn at(self) -> &'static str {
        match self {
            CopyOf::Base => "at the base",
            CopyOf::WorkingTree => "in the working tree",
        }
    }

    /// The copy, as a reason names it: "the copy of the base" or "the copy of the working tree".
    fn copy(self) -> &'static str {
        match self {
            CopyOf::Base => "the copy of the base",
            CopyOf::WorkingTree => "the copy of the working tree",
        }
    }
}

/// Writes, to a new file at `path`, the nextest configuration of a check's runs in a copy, given to cargo-nextest
/// with `--config-file` in place of the copy's own .config/nextest.toml: its store in `store`, and the JUnit report of
/// its profile `profile` there, as `<store>/<profile>/junit.xml`, which nextest otherwise puts under the workspace's
/// target directory whatever `--target-dir` says (<https://nexte.st/docs/machine-readable/junit/>). Errs, a clause,
/// when it cannot.
pub fn write_nextest_config(path: &Path, store: &Path, profile: &str) -> Result<(), String> {
    use std::io::Write;
    let store = store.to_str().ok_or_else(|| format!("{} is not UTF-8", text::shown_path(store.as_os_str())))?;
    // A JSON string is a TOML basic string.
    let quoted = serde_json::to_string(store).map_err(|e| e.to_string())?;
    let config = format!("[store]\ndir = {quoted}\n\n[profile.{profile}.junit]\npath = \"junit.xml\"\n");
    let written = std::fs::File::create_new(path).and_then(|mut f| f.write_all(config.as_bytes()));
    written.map_err(|e| format!("cannot write {}: {e}", text::shown_path(path.as_os_str())))
}

/// A Cargo target a changed Rust test is built in, as [`CrateLayout::targets`] places it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    /// The directory, from the copy's top, of the package's Cargo.toml; empty for the top.
    pub package: OsString,
    /// cargo's target selection, as `["--test", "cli"]` or `["--lib"]`.
    pub args: Vec<String>,
    /// Whether cargo builds it `--locked`: its workspace's Cargo.lock is in the copy.
    pub locked: bool,
    /// The name of its package, as `cargo metadata` gives it.
    pub name: String,
    /// The names of all the packages of its workspace, its own included.
    pub members: Vec<String>,
    /// The directory Cargo keeps its workspace's compiled files in, from the copy's top; absolute when it lies outside
    /// the copy, as one the user's Cargo configuration sets. Joined to the top of the tree the copy is of, it is where
    /// that tree's own builds are.
    pub build_dir: PathBuf,
}

/// Why [`CrateLayout::targets`] cannot name the targets that build a file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Unplaced {
    /// `cargo metadata` was stopped at the budget's deadline; where it ran, in prose, as "the top level" or
    /// "`engine`".
    Stopped(String),
    /// Why no target is known to build it, a clause: no Cargo.toml lies above a crate root of it, or one that may be
    /// the nearest cannot be stat'ed, `cargo metadata` failed there, or no target is built from that root.
    Unbuilt(String),
}

impl Target {
    /// The target, in prose, as findings name it.
    pub fn label(&self) -> String {
        let place = if self.package.is_empty() {
            "the top level".to_string()
        } else {
            format!("`{}`", text::shown_path(&self.package))
        };
        format!("`{}` of the package at {place}", self.args.join(" "))
    }
}

/// Which Cargo targets of a copy of a tree build which of its Rust files: the module tree its `.rs` files make
/// (lang_rust::modules), each crate root's file matched to a target's by `cargo metadata`.
pub struct CrateLayout {
    /// The copy, its path with no link in it, as the paths `cargo metadata` gives start.
    tree: PathBuf,
    /// The places of each `.rs` file of the copy, by its path from the copy's top, as lang_rust::modules gives them.
    modules: HashMap<OsString, Vec<(OsString, Vec<String>)>>,
    /// The paths of the copy's tests in each crate root's target, by the root's path from the copy's top, as
    /// lang_rust::test_fns gives them.
    tests: HashMap<OsString, Vec<String>>,
    /// The paths of the copy's modules in each crate root's target, keyed as `tests`, as lang_rust::module_paths gives
    /// them.
    module_paths: HashMap<OsString, HashSet<String>>,
    /// What `cargo metadata` read, run in each directory of the copy it has been run in, by the directory's path from
    /// the copy's top; or why that failed.
    packages: HashMap<PathBuf, Result<Workspace, Unplaced>>,
    /// The budget of the runs in the copy, which `cargo metadata` is stopped at.
    budget: Budget,
    /// Which tree the copy is of, as messages name it.
    copy_of: CopyOf,
}

/// The Cargo workspace one run of `cargo metadata --no-deps` reads.
struct Workspace {
    /// Its targets, each with its package's directory from the copy's top and its package's name.
    targets: Vec<(OsString, String, CargoTarget)>,
    /// The names of its packages.
    packages: Vec<String>,
    /// Whether the copy holds its Cargo.lock, a link included: the copy holds the files git tracks, so this is
    /// crate::clippy's rule of building `--locked` when git tracks the lock file.
    locked: bool,
    /// As [`Target::build_dir`].
    build_dir: PathBuf,
}

/// A target of a package, as `cargo metadata` describes it
/// (<https://doc.rust-lang.org/cargo/commands/cargo-metadata.html>).
#[derive(Clone, Deserialize)]
struct CargoTarget {
    name: String,
    /// Its kinds, as `["lib"]`, `["cdylib", "rlib"]`, `["test"]` or `["custom-build"]`.
    kind: Vec<String>,
    /// Its crate root's file, an absolute path.
    src_path: PathBuf,
}

/// What [`CrateLayout`] reads of `cargo metadata`'s output.
#[derive(Deserialize)]
struct CargoMetadata {
    packages: Vec<CargoPackage>,
    /// The directory of the workspace's root manifest, an absolute path.
    workspace_root: PathBuf,
    /// The workspace's target directory, an absolute path.
    target_directory: PathBuf,
    /// Where it keeps what it compiles, an absolute path, the target directory unless `build.build-dir` is set; None
    /// from a Cargo older than that setting.
    build_directory: Option<PathBuf>,
}

/// A package of [`CargoMetadata`].
#[derive(Deserialize)]
struct CargoPackage {
    name: String,
    targets: Vec<CargoTarget>,
    /// Its Cargo.toml, an absolute path.
    manifest_path: PathBuf,
}

impl CrateLayout {
    /// The layout of the copy at `tree`, a copy of the tree `copy_of` says, its `cargo metadata` runs stopped at
    /// `budget`'s deadline. Errs, a clause, when the copy's files cannot be listed or read.
    pub fn of(tree: &Path, budget: &Budget, copy_of: CopyOf) -> Result<CrateLayout, String> {
        let tree = tree.canonicalize().map_err(|e| failed("resolve", tree, &e))?;
        let mut files = vec![];
        rust_files(&tree, Path::new(""), &mut files)?;
        let modules = lang_rust::modules(&files);
        let mut tests: HashMap<OsString, Vec<String>> = HashMap::new();
        for (root, test) in lang_rust::test_fns(&files) {
            tests.entry(root).or_default().push(test);
        }
        let mut module_paths: HashMap<OsString, HashSet<String>> = HashMap::new();
        for (root, module) in lang_rust::module_paths(&files) {
            module_paths.entry(root).or_default().insert(module);
        }
        Ok(CrateLayout {
            tree,
            modules,
            tests,
            module_paths,
            packages: HashMap::new(),
            budget: budget.clone(),
            copy_of,
        })
    }

    /// The targets that build the Rust test `t`, whose file's path is taken from the copy's top, each with the test as
    /// it is named there. Errs when a target that builds it cannot be told, as [`CrateLayout::roots`] says.
    pub fn targets(&mut self, t: &ChangedTest) -> Result<Vec<(Target, RustTest)>, Unplaced> {
        let mut out = vec![];
        for (root, target, module) in self.roots(&t.path)? {
            let name = module.iter().chain([&t.name]).map(String::as_str).collect::<Vec<_>>().join("::");
            let beside_module = self.module_paths.get(&root).is_some_and(|modules| modules.contains(&name));
            let test = RustTest::new(name, t.sets_at.is_some(), self.tests.get(&root).into_iter().flatten());
            let test = match t.sets_at.filter(|_| beside_module) {
                Some(lines) => test.beside_module(self.tree.join(&t.path), lines),
                None => test,
            };
            out.push((target, test));
        }
        Ok(out)
    }

    /// Each crate root whose module tree reaches the Rust file at `path`, a path from the copy's top, by its file's
    /// path, with the target of the package nearest above that file, by `cargo metadata` run there, whose crate root it
    /// is, and `path`'s module path from that root, as `["calc", "tests"]`. A library of any kind is
    /// selected by `--lib`, a target of another kind by its kind and name, as `--test cli`. A build script's crate
    /// root runs no tests and adds none.
    ///
    /// Errs when a crate root that reaches the file is no build script and has no target that can be told, so that
    /// a test is never judged by only some of the targets that build it: [`Unplaced::Stopped`] when `cargo
    /// metadata` was stopped, else [`Unplaced::Unbuilt`], as for a file only build scripts or no crate root reach.
    fn roots(&mut self, path: &OsStr) -> Result<Vec<(OsString, Target, Vec<String>)>, Unplaced> {
        let places = self.modules.get(path).cloned().unwrap_or_default();
        if places.is_empty() {
            return Err(Unplaced::Unbuilt(format!("it is not in {}", self.copy_of.copy())));
        }
        let (mut out, mut whys, mut build_scripts) = (vec![], vec![], vec![]);
        for (root, module) in places {
            match self.target_of_root(&root) {
                Ok(Some(target)) => out.push((root, target, module)),
                Ok(None) => build_scripts.push(root),
                Err(Unplaced::Unbuilt(why)) => whys.push(why),
                Err(stopped) => return Err(stopped),
            }
        }
        if out.is_empty() {
            let at = self.copy_of.at();
            whys.extend(
                build_scripts.iter().map(|root| {
                    format!("no Cargo target {at} is built from its crate root `{}`", text::shown_path(root))
                }),
            );
        }
        if !whys.is_empty() {
            whys.dedup();
            return Err(Unplaced::Unbuilt(whys.join("; ")));
        }
        Ok(out)
    }

    /// The target whose crate root is the file at `root`, a path from the copy's top; None when `cargo metadata` lists
    /// it as a build script's; or why it has no target that can be told, as [`CrateLayout::roots`] says.
    fn target_of_root(&mut self, root: &OsStr) -> Result<Option<Target>, Unplaced> {
        let (shown, at) = (text::shown_path(root), self.copy_of.at());
        let dir = project_dir(&self.tree, root, "Cargo.toml")
            .map_err(|unstatable| {
                let why = format!("the package of its crate root `{shown}` cannot be told {at}");
                Unplaced::Unbuilt(format!("{why}, since the gate cannot stat {unstatable}"))
            })?
            .ok_or_else(|| Unplaced::Unbuilt(format!("no Cargo.toml lies above its crate root `{shown}` {at}")))?
            .to_path_buf();
        // A workspace's `cargo metadata` lists every member, so a run that read another member serves this one, ahead
        // of a run here that failed, as one in a member can where one at the workspace's root does not.
        let listed = self.packages.iter().find(|(_, read)| {
            read.as_ref().is_ok_and(|read| read.targets.iter().any(|(package, _, _)| Path::new(package) == dir))
        });
        let ran_in = match listed.map(|(ran_in, _)| ran_in) {
            Some(ran_in) => ran_in.clone(),
            None if self.packages.contains_key(&dir) => dir,
            None => {
                let read = self.cargo_metadata(&dir);
                self.packages.insert(dir.clone(), read);
                dir
            }
        };
        let workspace = self.packages[&ran_in].as_ref().map_err(Unplaced::clone)?;
        let file = self.tree.join(root);
        let (package, name, target) =
            workspace.targets.iter().find(|(_, _, t)| t.src_path == file).ok_or_else(|| {
                Unplaced::Unbuilt(format!("no Cargo target {at} is built from its crate root `{shown}`"))
            })?;
        if target.kind.iter().any(|k| k == "custom-build") {
            return Ok(None);
        }
        let kind = ["bin", "test", "bench", "example"].into_iter().find(|k| target.kind.iter().any(|t| t == k));
        let args = match kind {
            Some(kind) => vec![format!("--{kind}"), target.name.clone()],
            None => vec!["--lib".to_string()],
        };
        Ok(Some(Target {
            package: package.clone(),
            args,
            locked: workspace.locked,
            name: name.clone(),
            members: workspace.packages.clone(),
            build_dir: workspace.build_dir.clone(),
        }))
    }

    /// The workspace `cargo metadata --no-deps`, run in `dir`, a directory from the copy's top, reads. Errs with
    /// [`Unplaced::Stopped`] when it is stopped at the deadline, and [`Unplaced::Unbuilt`] when it cannot start, fails,
    /// or prints what cannot be read so.
    fn cargo_metadata(&self, dir: &Path) -> Result<Workspace, Unplaced> {
        let argv = ["cargo", "metadata", "--no-deps", "--format-version", "1"].map(OsStr::new);
        let extras = Extras { env: &[("CARGO_TERM_COLOR", OsStr::new("never"))], ..Extras::default() };
        let (left, at) = (self.budget.left(), self.copy_of.at());
        let shown = if dir.as_os_str().is_empty() {
            "the top level".to_string()
        } else {
            format!("`{}`", text::shown_path(dir.as_os_str()))
        };
        let done = run_with(&argv, &self.tree.join(dir), left, &extras)
            .map_err(|e| Unplaced::Unbuilt(format!("`cargo metadata` could not start at {shown} {at}: {e}")))?;
        if done.stopped {
            return Err(Unplaced::Stopped(shown));
        }
        if done.status != 0 {
            let said = done.said();
            let why = format!("`cargo metadata` at {shown} exited with status {} {at}: {said}", done.status);
            return Err(Unplaced::Unbuilt(why));
        }
        let read: CargoMetadata = serde_json::from_slice(&done.stdout).map_err(|e| {
            Unplaced::Unbuilt(format!("`cargo metadata` at {shown} printed what the gate cannot read: {e}"))
        })?;
        let (mut out, mut packages) = (vec![], vec![]);
        for package in read.packages {
            packages.push(package.name.clone());
            let manifest_dir = package.manifest_path.parent().unwrap_or(Path::new(""));
            let Ok(from_top) = manifest_dir.strip_prefix(&self.tree) else {
                continue;
            };
            let place = from_top.as_os_str().to_owned();
            out.extend(package.targets.into_iter().map(|t| (place.clone(), package.name.clone(), t)));
        }
        let lock = read.workspace_root.join("Cargo.lock");
        let locked = lock.starts_with(&self.tree) && lock.symlink_metadata().is_ok();
        let build_dir = read.build_directory.unwrap_or(read.target_directory);
        let build_dir = build_dir.strip_prefix(&self.tree).map(Path::to_path_buf).unwrap_or(build_dir);
        Ok(Workspace { targets: out, packages, locked, build_dir })
    }
}

/// Adds to `out` each `.rs` file below `dir`, a directory from the top of the tree at `tree`, as (its path from the
/// top, its bytes); a link is followed to a file, but not to a directory. Errs, a clause, when a directory cannot be
/// listed or a file read.
fn rust_files(tree: &Path, dir: &Path, out: &mut Vec<(OsString, Vec<u8>)>) -> Result<(), String> {
    let full = tree.join(dir);
    for entry in std::fs::read_dir(&full).map_err(|e| failed("list", &full, &e))? {
        let entry = entry.map_err(|e| failed("list", &full, &e))?;
        let path = dir.join(entry.file_name());
        let kind = entry.file_type().map_err(|e| failed("read", &entry.path(), &e))?;
        if kind.is_dir() {
            rust_files(tree, &path, out)?;
        } else if path.as_os_str().as_bytes().ends_with(b".rs") && entry.path().is_file() {
            let bytes = std::fs::read(entry.path()).map_err(|e| failed("read", &entry.path(), &e))?;
            out.push((path.into_os_string(), bytes));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::scratch::ScratchDir;

    /// [`CrateLayout::roots`]' targets and module paths, without the roots.
    fn targets(layout: &mut CrateLayout, path: &OsStr) -> Result<Vec<(Target, Vec<String>)>, Unplaced> {
        let roots = layout.roots(path)?;
        Ok(roots.into_iter().map(|(_, target, module)| (target, module)).collect())
    }

    /// The target `args` select of the package `name` in the directory `package`, a workspace of its own whose target
    /// directory is Cargo's default.
    fn target(package: &str, name: &str, args: &[&str]) -> Target {
        Target {
            package: package.into(),
            args: args.iter().map(|a| a.to_string()).collect(),
            locked: false,
            name: name.into(),
            members: vec![name.into()],
            build_dir: Path::new(package).join("target"),
        }
    }

    fn put(tree: &Path, path: &str) {
        let path = tree.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, "").unwrap();
    }

    #[test]
    fn a_target_names_its_selection_and_package_in_prose() {
        assert_eq!(target("", "calc", &["--test", "cli"]).label(), "`--test cli` of the package at the top level");
        assert_eq!(target("engine", "engine", &["--lib"]).label(), "`--lib` of the package at `engine`");
    }

    #[test]
    fn the_targets_of_a_file_are_those_of_the_crate_roots_that_reach_it() {
        let tree = ScratchDir::new();
        let manifest = "[package]\nname = \"calc\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n\
                        [[test]]\nname = \"cli\"\npath = \"checks/cli.rs\"\n";
        for (path, source) in [
            ("Cargo.toml", manifest),
            ("src/lib.rs", "mod calc;\n"),
            ("src/calc/mod.rs", "mod tests;\n"),
            ("src/calc/tests.rs", ""),
            ("src/main.rs", "mod cli;\n#[path = \"../support/args.rs\"]\nmod args;\nfn main() {}\n"),
            ("src/cli.rs", ""),
            ("support/args.rs", ""),
            ("checks/cli.rs", ""),
            ("tests/a.rs", "mod common;\n"),
            ("tests/b.rs", "mod common;\n"),
            ("tests/common/mod.rs", ""),
            ("tests/orphan/helpers.rs", ""),
            ("benches/speed.rs", ""),
            ("examples/demo.rs", "fn main() {}\n"),
            ("build.rs", "fn main() {}\n"),
            ("engine/Cargo.toml", "[package]\nname = \"engine\"\nversion = \"0.1.0\"\nedition = \"2021\"\n"),
            ("engine/src/lib.rs", ""),
        ] {
            put(&tree, path);
            std::fs::write(tree.join(path), source).unwrap();
        }
        let budget = Budget::ending_in(60, Duration::from_secs(60));
        let mut layout = CrateLayout::of(&tree, &budget, CopyOf::Base).unwrap();
        let words = |w: &[&str]| w.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let placed = |package: &str, args: &[&str], module: &[&str]| {
            let name = if package.is_empty() { "calc" } else { package };
            (target(package, name, args), words(module))
        };
        for (path, expected) in [
            ("src/lib.rs", vec![placed("", &["--lib"], &[])]),
            ("src/calc/tests.rs", vec![placed("", &["--lib"], &["calc", "tests"])]),
            // A module of src/main.rs, though the package has src/lib.rs, and one a #[path] places.
            ("src/cli.rs", vec![placed("", &["--bin", "calc"], &["cli"])]),
            ("support/args.rs", vec![placed("", &["--bin", "calc"], &["args"])]),
            // A [[test]] with a path of its own.
            ("checks/cli.rs", vec![placed("", &["--test", "cli"], &[])]),
            (
                "tests/common/mod.rs",
                vec![placed("", &["--test", "a"], &["common"]), placed("", &["--test", "b"], &["common"])],
            ),
            ("benches/speed.rs", vec![placed("", &["--bench", "speed"], &[])]),
            ("examples/demo.rs", vec![placed("", &["--example", "demo"], &[])]),
            ("engine/src/lib.rs", vec![placed("engine", &["--lib"], &[])]),
        ] {
            let mut found = targets(&mut layout, OsStr::new(path)).unwrap();
            found.sort_by(|a, b| a.0.args.cmp(&b.0.args));
            assert_eq!(found, expected, "{path}");
        }
        for (path, why) in [
            (
                "tests/orphan/helpers.rs",
                "no Cargo target at the base is built from its crate root \
                                         `tests/orphan/helpers.rs`",
            ),
            ("build.rs", "no Cargo target at the base is built from its crate root `build.rs`"),
            ("src/gone.rs", "it is not in the copy of the base"),
        ] {
            assert_eq!(targets(&mut layout, OsStr::new(path)), Err(Unplaced::Unbuilt(why.into())), "{path}");
        }
    }

    #[test]
    fn a_crate_root_with_no_package_or_a_package_cargo_cannot_read_has_no_target() {
        let tree = ScratchDir::new();
        put(&tree, "loose/a.rs");
        put(&tree, "broken/Cargo.toml");
        put(&tree, "broken/src/lib.rs");
        std::fs::write(tree.join("broken/Cargo.toml"), "[package\n").unwrap();
        let budget = Budget::ending_in(60, Duration::from_secs(60));
        let mut layout = CrateLayout::of(&tree, &budget, CopyOf::Base).unwrap();
        let why = "no Cargo.toml lies above its crate root `loose/a.rs` at the base";
        assert_eq!(targets(&mut layout, OsStr::new("loose/a.rs")), Err(Unplaced::Unbuilt(why.into())));
        let broken = "`cargo metadata` at `broken` exited with status 101 at the base: ";
        let Err(Unplaced::Unbuilt(why)) = targets(&mut layout, OsStr::new("broken/src/lib.rs")) else {
            panic!("placed")
        };
        assert!(why.starts_with(broken), "{why}");
    }

    #[test]
    fn a_file_one_of_whose_crate_roots_has_no_target_is_not_placed_in_the_others() {
        let tree = ScratchDir::new();
        let package = |name: &str| format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n");
        for (path, source) in [
            ("good/Cargo.toml", package("good")),
            ("good/src/lib.rs", "#[path = \"../../shared.rs\"]\nmod shared;\n".to_string()),
            ("broken/Cargo.toml", "[package\n".to_string()),
            ("broken/src/lib.rs", "#[path = \"../../shared.rs\"]\nmod shared;\n".to_string()),
            ("shared.rs", String::new()),
        ] {
            put(&tree, path);
            std::fs::write(tree.join(path), source).unwrap();
        }
        let budget = Budget::ending_in(60, Duration::from_secs(60));
        let mut layout = CrateLayout::of(&tree, &budget, CopyOf::Base).unwrap();
        let Err(Unplaced::Unbuilt(why)) = targets(&mut layout, OsStr::new("shared.rs")) else { panic!("placed") };
        assert!(why.starts_with("`cargo metadata` at `broken` exited with status 101 at the base: "), "{why}");
    }

    #[test]
    fn a_module_a_build_script_shares_with_the_library_is_run_in_the_library() {
        let tree = ScratchDir::new();
        for (path, source) in [
            ("Cargo.toml", "[package]\nname = \"calc\"\nversion = \"0.1.0\"\nedition = \"2021\"\n"),
            ("build.rs", "#[path = \"src/shared.rs\"]\nmod shared;\n\nfn main() {}\n"),
            ("src/lib.rs", "mod shared;\n"),
            ("src/shared.rs", ""),
        ] {
            put(&tree, path);
            std::fs::write(tree.join(path), source).unwrap();
        }
        let budget = Budget::ending_in(60, Duration::from_secs(60));
        let mut layout = CrateLayout::of(&tree, &budget, CopyOf::Base).unwrap();
        let lib = target("", "calc", &["--lib"]);
        assert_eq!(targets(&mut layout, OsStr::new("src/shared.rs")), Ok(vec![(lib, vec!["shared".to_string()])]));
    }

    #[test]
    fn a_module_also_reached_from_a_root_no_target_of_its_nearest_package_has_is_not_placed() {
        let tree = ScratchDir::new();
        let bin = "[package]\nname = \"tools\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n\
                   [[bin]]\nname = \"gen\"\npath = \"../src/gen.rs\"\n";
        for (path, source) in [
            ("Cargo.toml", "[package]\nname = \"calc\"\nversion = \"0.1.0\"\nedition = \"2021\"\n"),
            ("src/lib.rs", "mod shared;\n"),
            ("src/gen.rs", "mod shared;\n\nfn main() {}\n"),
            ("src/shared.rs", ""),
            ("tools/Cargo.toml", bin),
        ] {
            put(&tree, path);
            std::fs::write(tree.join(path), source).unwrap();
        }
        let budget = Budget::ending_in(60, Duration::from_secs(60));
        let mut layout = CrateLayout::of(&tree, &budget, CopyOf::Base).unwrap();
        let why = "no Cargo target at the base is built from its crate root `src/gen.rs`";
        assert_eq!(targets(&mut layout, OsStr::new("src/shared.rs")), Err(Unplaced::Unbuilt(why.into())));
    }

    #[test]
    fn a_member_whose_own_cargo_metadata_failed_is_placed_by_its_workspace_s() {
        let tree = ScratchDir::new();
        let package = |name: &str| format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n");
        // cargo reads m's .cargo/config.toml only when it runs in m.
        for (path, source) in [
            ("Cargo.toml", format!("{}\n[workspace]\nmembers = [\"m\"]\n", package("calc"))),
            ("src/lib.rs", String::new()),
            ("m/Cargo.toml", package("m")),
            ("m/src/lib.rs", String::new()),
            ("m/.cargo/config.toml", "[build\n".to_string()),
        ] {
            put(&tree, path);
            std::fs::write(tree.join(path), source).unwrap();
        }
        let budget = Budget::ending_in(60, Duration::from_secs(60));
        let member = OsStr::new("m/src/lib.rs");
        let lib = |package: &str, name: &str| Target {
            members: vec!["m".into(), "calc".into()],
            build_dir: "target".into(),
            ..target(package, name, &["--lib"])
        };
        // Each layout's map of runs is hashed afresh, so the runs are looked through in a new order each time.
        for _ in 0..8 {
            let mut layout = CrateLayout::of(&tree, &budget, CopyOf::Base).unwrap();
            assert!(matches!(targets(&mut layout, member), Err(Unplaced::Unbuilt(_))));
            assert_eq!(targets(&mut layout, OsStr::new("src/lib.rs")), Ok(vec![(lib("", "calc"), vec![])]));
            assert_eq!(targets(&mut layout, member), Ok(vec![(lib("m", "m"), vec![])]));
        }
    }

    #[test]
    fn a_copy_of_the_working_tree_names_itself_in_the_reasons() {
        let tree = ScratchDir::new();
        put(&tree, "loose/a.rs");
        let budget = Budget::ending_in(60, Duration::from_secs(60));
        let mut layout = CrateLayout::of(&tree, &budget, CopyOf::WorkingTree).unwrap();
        let why = "no Cargo.toml lies above its crate root `loose/a.rs` in the working tree";
        assert_eq!(targets(&mut layout, OsStr::new("loose/a.rs")), Err(Unplaced::Unbuilt(why.into())));
        let gone = "it is not in the copy of the working tree";
        assert_eq!(targets(&mut layout, OsStr::new("src/gone.rs")), Err(Unplaced::Unbuilt(gone.into())));
    }
}
