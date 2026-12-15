//! A Cargo package's manifest, as the gate reads it without running Cargo: the package's name, and which of its files
//! are the crate roots of which targets, named as cargo-nextest's binary ids name them.

use std::path::{Component, Path, PathBuf};

/// A kind of target besides the library, as a manifest lists and Cargo finds it.
struct TargetKind {
    /// The manifest's array of them, as `test` for `[[test]]`.
    array: &'static str,
    /// The directory, from the package's, Cargo finds them in unless [`TargetKind::auto_key`] says not to.
    dir: &'static str,
    /// What a binary id puts before the target's name, after the package's name and `::`.
    prefix: &'static str,
    /// The `[package]` key that turns finding them on or off.
    auto_key: &'static str,
}

/// Every [`TargetKind`], in the order [`PackageManifest::binary_id`] tries them.
const TARGET_KINDS: [TargetKind; 4] = [
    TargetKind { array: "bin", dir: "src/bin", prefix: "bin/", auto_key: "autobins" },
    TargetKind { array: "test", dir: "tests", prefix: "", auto_key: "autotests" },
    TargetKind { array: "example", dir: "examples", prefix: "example/", auto_key: "autoexamples" },
    TargetKind { array: "bench", dir: "benches", prefix: "bench/", auto_key: "autobenches" },
];

/// A Cargo.toml with a `[package]` table.
pub struct PackageManifest {
    /// Its `[package] name`, which every binary id of its targets opens with.
    pub name: String,
    /// The manifest whole.
    table: toml::Table,
}

impl PackageManifest {
    /// The manifest of the package whose Cargo.toml is in the directory `dir`, from the top of the tree at `root`;
    /// None when it has no `[package] name`, as a workspace's own manifest. Errs, "cannot read …" or "cannot parse …"
    /// and its path from the top, when it cannot be read or parsed.
    pub fn read(root: &Path, dir: &Path) -> Result<Option<PackageManifest>, String> {
        let path = dir.join("Cargo.toml");
        let shown = || crate::text::shown_path(path.as_os_str());
        let read = std::fs::read_to_string(root.join(&path)).map_err(|e| format!("cannot read {}: {e}", shown()))?;
        let table: toml::Table = read.parse().map_err(|e| format!("cannot parse {}: {e}", shown()))?;
        let name = table.get("package").and_then(|p| p.get("name")).and_then(|n| n.as_str()).map(String::from);
        Ok(name.map(|name| PackageManifest { name, table }))
    }

    /// The binary id cargo-nextest gives the tests of the target whose crate root is the file at `file`, a path from
    /// the package's directory: the package's name for its library, `<name>::<target>` for an integration test,
    /// `<name>::bin/<target>` for a binary, and `example/` or `bench/` in its place for an example or a bench. None
    /// when no target of the package is built from the file.
    ///
    /// A target is one the manifest lists, as `[[test]]`, at its `path` or, with none, at `<name>.rs` or
    /// `<name>/main.rs` in its kind's directory (a binary also at `src/main.rs` when it takes the package's name);
    /// else one Cargo finds in that directory, by its file's stem or its own directory's name, unless the kind's
    /// `auto…` key is false or, not given in a package of edition 2015, the manifest lists targets of that kind, and
    /// unless a listed target of the kind has its name
    /// (<https://doc.rust-lang.org/cargo/reference/cargo-targets.html#target-auto-discovery>). The library is at
    /// `[lib] path`, else at `src/lib.rs` when the manifest has a `[lib]` table or `autolib` is not false;
    /// `src/main.rs` is the binary of the package's name.
    pub fn binary_id(&self, file: &Path) -> Option<String> {
        let file = normal(file);
        if self.is_library(&file) {
            return Some(self.name.clone());
        }
        TARGET_KINDS.iter().find_map(|kind| {
            let name = self.listed_target(kind, &file).or_else(|| self.found_target(kind, &file))?;
            Some(format!("{}::{}{name}", self.name, kind.prefix))
        })
    }

    /// Whether Cargo takes the file at `file`, a path from the package's directory, for a target's crate root whether
    /// or not it builds one from it: `src/lib.rs`, `src/main.rs`, a file at a place [`PackageManifest::binary_id`]
    /// says Cargo finds targets in, or one the manifest names as a target's `path`. False means only a `mod`
    /// declaring the file can bring it into a build.
    pub fn looks_for_target_at(&self, file: &Path) -> bool {
        let file = normal(file);
        let named = |target: &toml::Value| {
            target.get("path").and_then(|p| p.as_str()).is_some_and(|path| normal(Path::new(path)) == file)
        };
        file == Path::new("src/lib.rs")
            || file == Path::new("src/main.rs")
            || self.table.get("lib").is_some_and(named)
            || TARGET_KINDS
                .iter()
                .any(|kind| found_name(&file, Path::new(kind.dir)).is_some() || self.listed(kind).iter().any(named))
    }

    /// Whether `file`, a path from the package's directory with no `.` component, is the library's crate root.
    fn is_library(&self, file: &Path) -> bool {
        let lib = self.table.get("lib");
        match lib.and_then(|l| l.get("path")).and_then(|p| p.as_str()) {
            Some(path) => normal(Path::new(path)) == file,
            // `autolib` only stops Cargo finding a library the manifest does not declare.
            None => (lib.is_some() || self.auto("autolib") != Some(false)) && file == Path::new("src/lib.rs"),
        }
    }

    /// The `[package]` key `key` when it is a boolean.
    fn auto(&self, key: &str) -> Option<bool> {
        self.table.get("package").and_then(|p| p.get(key)).and_then(|a| a.as_bool())
    }

    /// The targets of `kind` the manifest lists.
    fn listed(&self, kind: &TargetKind) -> &[toml::Value] {
        self.table.get(kind.array).and_then(|l| l.as_array()).map_or(&[][..], |l| &l[..])
    }

    /// The name of the target of `kind` the manifest lists whose crate root is `file`, as
    /// [`PackageManifest::binary_id`] takes them.
    fn listed_target(&self, kind: &TargetKind, file: &Path) -> Option<String> {
        self.listed(kind).iter().find_map(|target| {
            let name = target.get("name").and_then(|n| n.as_str())?;
            let mut paths = match target.get("path").and_then(|p| p.as_str()) {
                Some(path) => vec![normal(Path::new(path))],
                None => {
                    let dir = Path::new(kind.dir);
                    vec![dir.join(format!("{name}.rs")), dir.join(name).join("main.rs")]
                }
            };
            if kind.array == "bin" && name == self.name && target.get("path").is_none() {
                paths.push(PathBuf::from("src/main.rs"));
            }
            paths.contains(&file.to_path_buf()).then(|| name.to_string())
        })
    }

    /// The name of the target of `kind` Cargo finds at `file`, as [`PackageManifest::binary_id`] takes them.
    fn found_target(&self, kind: &TargetKind, file: &Path) -> Option<String> {
        // A package that names no edition is of 2015; one that takes its workspace's is taken for a later one.
        let edition = self.table.get("package").and_then(|p| p.get("edition"));
        let edition_2015 = edition.is_none_or(|e| e.as_str() == Some("2015"));
        if !self.auto(kind.auto_key).unwrap_or(!(edition_2015 && !self.listed(kind).is_empty())) {
            return None;
        }
        let name = if kind.array == "bin" && file == Path::new("src/main.rs") {
            &self.name[..]
        } else {
            found_name(file, Path::new(kind.dir))?
        };
        let listed = self.listed(kind).iter().any(|target| target.get("name").and_then(|n| n.as_str()) == Some(name));
        (!listed).then(|| name.to_string())
    }
}

/// The name of the target Cargo's auto-discovery finds at `file` below the directory `dir`, both from the package's
/// directory: `x` for `<dir>/x.rs` or `<dir>/x/main.rs`; None for any other file.
fn found_name<'f>(file: &'f Path, dir: &Path) -> Option<&'f str> {
    let rest: Vec<&str> = file.strip_prefix(dir).ok()?.iter().map(|c| c.to_str()).collect::<Option<_>>()?;
    match rest[..] {
        [file_name] => file_name.strip_suffix(".rs").filter(|stem| !stem.is_empty()),
        [name, "main.rs"] => Some(name),
        _ => None,
    }
}

/// `path` with no `.` component, as a manifest's `./tests/x.rs` names `tests/x.rs`.
fn normal(path: &Path) -> PathBuf {
    path.components().filter(|c| *c != Component::CurDir).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The manifest of the package `calc` whose Cargo.toml holds `keys` in its `[package]` table after its name, and
    /// `tables` after it.
    fn manifest(keys: &str, tables: &str) -> PackageManifest {
        let table = format!("[package]\nname = \"calc\"\n{keys}\n{tables}").parse().unwrap();
        PackageManifest { name: "calc".into(), table }
    }

    /// The binary ids `m` gives each of `files`, in order, "-" for none.
    fn ids(m: &PackageManifest, files: &[&str]) -> Vec<String> {
        files.iter().map(|f| m.binary_id(Path::new(f)).unwrap_or_else(|| "-".into())).collect()
    }

    #[test]
    fn the_targets_cargo_finds_are_named_as_nextest_names_their_binaries() {
        let files = [
            ("src/lib.rs", "calc"),
            ("src/main.rs", "calc::bin/calc"),
            ("src/bin/tool.rs", "calc::bin/tool"),
            ("src/bin/other/main.rs", "calc::bin/other"),
            ("tests/a.rs", "calc::a"),
            ("tests/b/main.rs", "calc::b"),
            ("examples/demo.rs", "calc::example/demo"),
            ("benches/speed.rs", "calc::bench/speed"),
            ("src/calc.rs", "-"),
            ("tests/b/helper.rs", "-"),
            ("build.rs", "-"),
        ];
        let m = manifest("edition = \"2021\"", "");
        assert_eq!(ids(&m, &files.map(|(file, _)| file)), files.map(|(_, id)| id));
    }

    #[test]
    fn a_listed_target_is_named_by_its_name_at_its_path_or_at_its_kind_s_default_one() {
        let tables = "[lib]\npath = \"./lib/calc.rs\"\n\n[[test]]\nname = \"cli\"\npath = \"tests/a.rs\"\n\n\
                      [[test]]\nname = \"b\"\n\n[[bin]]\nname = \"calc\"\n";
        let m = manifest("edition = \"2021\"", tables);
        let files = ["lib/calc.rs", "src/lib.rs", "tests/a.rs", "tests/b.rs", "tests/c.rs", "src/main.rs"];
        assert_eq!(ids(&m, &files), ["calc", "-", "calc::cli", "calc::b", "calc::c", "calc::bin/calc"]);
    }

    #[test]
    fn an_auto_key_or_a_listed_target_in_edition_2015_stops_cargo_finding_targets() {
        let files = ["tests/built.rs", "tests/unbuilt.rs", "src/lib.rs", "src/main.rs"];
        let listed = "[[test]]\nname = \"built\"\n";
        let off = manifest("edition = \"2021\"\nautotests = false\nautolib = false", listed);
        assert_eq!(ids(&off, &files), ["calc::built", "-", "-", "calc::bin/calc"]);
        assert_eq!(ids(&manifest("", listed), &files), ["calc::built", "-", "calc", "calc::bin/calc"]);
        let on = manifest("autotests = true", listed);
        assert_eq!(ids(&on, &files), ["calc::built", "calc::unbuilt", "calc", "calc::bin/calc"]);
    }

    #[test]
    fn cargo_finds_no_target_whose_name_a_listed_one_of_its_kind_has() {
        let m = manifest("edition = \"2021\"", "[[test]]\nname = \"cli\"\npath = \"tests/a.rs\"\n");
        assert_eq!(ids(&m, &["tests/a.rs", "tests/cli.rs", "tests/b.rs"]), ["calc::cli", "-", "calc::b"]);
    }

    #[test]
    fn cargo_looks_for_targets_at_their_kinds_places_and_listed_paths_built_or_not() {
        let tables = "[lib]\npath = \"lib/calc.rs\"\n\n[[test]]\nname = \"cli\"\npath = \"check/cli.rs\"\n";
        let m = manifest("edition = \"2021\"\nautotests = false\nautobins = false", tables);
        let looked = ["src/lib.rs", "src/main.rs", "lib/calc.rs", "check/cli.rs", "tests/a.rs", "src/bin/x/main.rs"];
        assert!(looked.iter().all(|f| m.looks_for_target_at(Path::new(f))), "{looked:?}");
        let not = ["src/unix.rs", "tests/a/helper.rs", "build.rs", "check/other.rs"];
        assert!(!not.iter().any(|f| m.looks_for_target_at(Path::new(f))), "{not:?}");
    }

    #[test]
    fn a_lib_table_with_no_path_is_at_src_lib_rs_whatever_autolib_says() {
        let m = manifest("edition = \"2021\"\nautolib = false", "[lib]\ncrate-type = [\"rlib\"]\n");
        assert_eq!(ids(&m, &["src/lib.rs"]), ["calc"]);
    }
}
