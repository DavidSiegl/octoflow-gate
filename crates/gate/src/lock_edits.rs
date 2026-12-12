//! The lock files a change edits, side by side, and the packages it adds to them, removes from them or moves to another
//! version, which the quality file lists under its build configuration for the reviewer.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::change::Change;
use crate::sources::{regular_file, regular_files_at_base};
use crate::text;
use crate::Unjudged;

/// A lock file the change edits, adds or deletes, with each side as the change has it: one of [`LOCK_FILES`] by name
/// on every side it has.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LockFile {
    /// The file, from the tree's top: its path in the working tree, or at the base for one the change deletes.
    pub path: OsString,
    /// Its path at the base, from the tree's top: `path` unless the change renames the file, and for one it adds.
    pub base_path: OsString,
    /// Each side's bytes: None where the change adds the file (`base`) or deletes it (`head`); Err with why, a
    /// sentence fragment such as "is not a regular file at the base", where that side is no regular file, as a
    /// symlink, which is not read as a lock file with no packages.
    pub base: Result<Option<Vec<u8>>, String>,
    pub head: Result<Option<Vec<u8>>, String>,
}

/// One lock file the change edits, adds or deletes, and what that does to the packages it locks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LockEdit {
    /// As [`LockFile::path`].
    pub path: OsString,
    /// Each package the file locks a version of on one side only, by name; Err with why, a sentence fragment, when
    /// a side could not be read as such a file.
    pub packages: Result<Vec<PackageEdit>, String>,
}

/// A package whose locked versions the change alters: added when `base` is empty, removed when `head` is. quality.json
/// lists it as it is, under its lock file's build configuration item.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PackageEdit {
    /// The package's name, as its lock file writes it.
    pub name: String,
    /// The versions the base locks and the working tree does not, in byte order.
    pub base: Vec<String>,
    /// The versions the working tree locks and the base does not, in byte order.
    pub head: Vec<String>,
}

/// The lock files, by name wherever they lie in the tree, whose packages are listed: cargo's, uv's, and a Go
/// module's go.mod, whose `require` directives have listed every module of its build since Go 1.17.
const LOCK_FILES: [&str; 3] = ["Cargo.lock", "uv.lock", "go.mod"];

/// The versions of each package a lock file locks, by name, as [`version_from`] writes a crate's or a uv package's and
/// [`go_requires`] a go.mod module's; a package may be locked at several.
type Locked = BTreeMap<String, BTreeSet<String>>;

/// The packages one side of a lock file locks.
#[derive(Debug, Default)]
struct Packages {
    /// Those fetched from outside the tree: from a registry, git or a URL, and in a go.mod every module it requires.
    fetched: Locked,
    /// The names of the tree's own crates and projects, which nothing is fetched for; none in a go.mod.
    own: BTreeSet<String>,
}

/// Each file of `change` named as one of [`LOCK_FILES`] on a side, in the change's order, with both its sides. A
/// rename from one of those names to another, as from `Cargo.lock` to `uv.lock`, is two files, the first deleted and
/// the second added. Call it before any command that may rewrite a lock file, as a test command may. Errs when git
/// cannot show the base's side or the working tree's side cannot be read.
pub fn lock_files(change: &Change) -> Result<Vec<LockFile>, Unjudged> {
    let named = |path: &Option<OsString>| path.clone().filter(|p| lock_file_name(p).is_some());
    let mut sides: Vec<(Option<OsString>, Option<OsString>)> = vec![];
    for f in &change.files {
        match (named(&f.before), named(&f.after)) {
            (None, None) => {}
            (Some(before), Some(after)) if lock_file_name(&before) != lock_file_name(&after) => {
                sides.extend([(Some(before), None), (None, Some(after))]);
            }
            pair => sides.push(pair),
        }
    }
    let base_paths: Vec<OsString> = sides
        .iter()
        .filter_map(|(before, _)| before.clone())
        .collect();
    let at_base = regular_files_at_base(change, &base_paths)?;
    let mut out = vec![];
    for (before, after) in sides {
        let head = match &after {
            None => Ok(None),
            Some(path) if regular_file(&change.root.join(path)) => {
                let full = change.root.join(path);
                let read = std::fs::read(&full).map_err(|e| {
                    Unjudged(format!(
                        "{} could not be read: {e}",
                        text::shown_path(full.as_os_str())
                    ))
                })?;
                Ok(Some(read))
            }
            Some(_) => Err("is not a regular file in the working tree".to_string()),
        };
        let base = match &before {
            None => Ok(None),
            Some(path) => at_base
                .get(path)
                .map(|bytes| Some(bytes.clone()))
                .ok_or_else(|| "is not a regular file at the base".to_string()),
        };
        let path = after.or(before.clone()).unwrap_or_default();
        out.push(LockFile {
            base_path: before.unwrap_or_else(|| path.clone()),
            path,
            base,
            head,
        });
    }
    Ok(out)
}

/// Each of `files` with the packages its edit adds, removes or moves to another version, in their order: only those
/// fetched from outside the tree (from a registry, git or a URL), not the tree's own crates and projects, and in
/// go.mod every module it requires. A file whose packages differ in no version, as one whose checksums or the tree's
/// own crates alone change, is left out.
pub fn lock_edits(files: &[LockFile]) -> Vec<LockEdit> {
    let mut out = vec![];
    for file in files {
        let name = lock_file_name(&file.path).unwrap_or_default();
        let side_locked = |bytes: &Result<Option<Vec<u8>>, String>, at: &str| match bytes.clone()? {
            Some(bytes) => packages(name, &bytes, at).map(|p| p.fetched),
            None => Ok(Locked::new()),
        };
        let edits = side_locked(&file.base, " at the base")
            .and_then(|base| Ok(package_edits(&base, &side_locked(&file.head, "")?)));
        if edits.as_ref().is_ok_and(Vec::is_empty) {
            continue;
        }
        out.push(LockEdit {
            path: file.path.clone(),
            packages: edits,
        });
    }
    out
}

/// The names of the packages the base's side of `file`, when `at_base`, or the working tree's locks only as the tree's
/// own crates and projects, at no version fetched from outside the tree: none for a go.mod, or for a side the file
/// lacks, that is no regular file or that does not parse.
pub fn own_packages(file: &LockFile, at_base: bool) -> BTreeSet<String> {
    let side = if at_base { &file.base } else { &file.head };
    let (Some(name), Ok(Some(bytes))) = (lock_file_name(&file.path), side) else {
        return BTreeSet::new();
    };
    let Ok(Packages { fetched, own }) = packages(name, bytes, "") else {
        return BTreeSet::new();
    };
    own.into_iter()
        .filter(|n| !fetched.contains_key(n))
        .collect()
}

/// The name of [`LOCK_FILES`] `path` has, if any.
fn lock_file_name(path: &OsStr) -> Option<&'static str> {
    let name = Path::new(path).file_name()?;
    LOCK_FILES.into_iter().find(|n| name == OsStr::new(n))
}

/// The packages `bytes`, a lock file named `name` (one of [`LOCK_FILES`]), locks; Err with why, a sentence fragment
/// that puts `at` (empty, or as " at the base") after its verb, when it is not such a file.
fn packages(name: &str, bytes: &[u8], at: &str) -> Result<Packages, String> {
    if name == "go.mod" {
        return Ok(Packages {
            fetched: go_requires(bytes),
            own: BTreeSet::new(),
        });
    }
    #[derive(Deserialize)]
    struct Lock {
        #[serde(default)]
        package: Vec<Package>,
    }
    #[derive(Deserialize)]
    struct Package {
        name: String,
        version: Option<String>,
        /// Cargo.lock's a string, `registry+…` or `git+…`, absent for a crate of the tree; uv.lock's a table whose
        /// key says where it came from: `registry`, `git`, `url`, or for the tree's own `editable`, `virtual`,
        /// `directory` or `path`.
        source: Option<toml::Value>,
    }
    let text = std::str::from_utf8(bytes).map_err(|e| format!("is not UTF-8{at}: {e}"))?;
    let lock: Lock =
        toml::from_str(text).map_err(|e| format!("does not parse{at}: {}", e.message()))?;
    let mut out = Packages::default();
    for p in lock.package {
        match p
            .version
            .zip(p.source)
            .and_then(|(v, source)| version_from(v, &source))
        {
            Some(version) => {
                out.fetched.entry(p.name).or_default().insert(version);
            }
            None => {
                out.own.insert(p.name);
            }
        }
    }
    Ok(out)
}

/// `version` as [`Locked`] holds it for a package from `source`, a lock file's `source` (as [`packages`]' `Package`
/// reads it): as it is for a registry's, followed by the source in parentheses for one from git or a URL, so that a
/// swap of source at one version is a move; None for the tree's own, which is not fetched.
fn version_from(version: String, source: &toml::Value) -> Option<String> {
    match source {
        toml::Value::String(s) if s.starts_with("registry+") || s.starts_with("sparse+") => {
            Some(version)
        }
        toml::Value::String(s) => Some(format!("{version} ({s})")),
        toml::Value::Table(t) if t.contains_key("registry") => Some(version),
        toml::Value::Table(t) => ["git", "url"].iter().find_map(|kind| {
            let place = t.get(*kind)?.as_str()?;
            Some(format!("{version} ({kind}+{place})"))
        }),
        _ => None,
    }
}

/// The modules a go.mod requires, from its `require` lines and blocks, each at the version it names, followed, for one
/// a `replace` swaps for other code, by what replaces it in parentheses after `=>`, as `v1.0.0 (=> example.com/fork
/// v1.2.0)` or `v1.0.0 (=> ../fork)` ([`go_replacement`] reads it back): so adding, retargeting or removing a replace
/// moves the module, as a swap of source does a crate ([`version_from`]). As the go tool does, a replace naming the
/// required version wins over one naming none, and one naming another version, or a module not required, is not read.
fn go_requires(go_mod: &[u8]) -> Locked {
    let text = String::from_utf8_lossy(go_mod);
    let replaces = go_replaces(&text);
    let replacement = |module: &str, version: &str| {
        let of = |v: Option<&str>| replaces.iter().find(|r| r.old == module && r.old_version == v);
        of(Some(version)).or_else(|| of(None)).map(|r| r.new.join(" "))
    };
    let mut out = Locked::new();
    for entry in go_directives(&text, "require") {
        if let [module, version] = entry[..] {
            let listed = match replacement(module, version) {
                Some(new) => format!("{version} (=> {new})"),
                None => version.into(),
            };
            out.entry(module.into()).or_default().insert(listed);
        }
    }
    out
}

/// What replaces a go.mod module whose version [`LockEdit::packages`] lists as `listed`: the module, or the directory
/// as the go.mod writes it, and the module's version, None for a directory; None when `listed` names no replacement,
/// as a crate's or a uv package's version never does.
pub fn go_replacement(listed: &str) -> Option<(&str, Option<&str>)> {
    let (_, new) = listed.strip_suffix(')')?.split_once(" (=> ")?;
    Some(match new.split_once(' ') {
        Some((module, version)) => (module, Some(version)),
        None => (new, None),
    })
}

/// One entry of a go.mod's `replace` directives: `old [old_version] => new`.
struct GoReplace<'a> {
    /// The module it replaces.
    old: &'a str,
    /// The one version of `old` it replaces; None for every version.
    old_version: Option<&'a str>,
    /// What replaces it, never empty: a module and its version, or a directory alone.
    new: Vec<&'a str>,
}

/// The entries of `go_mod`'s `replace` lines and blocks, in order, leaving out one that is not `old [version] => new`
/// with something after the `=>`, as go would refuse it.
fn go_replaces<'a>(go_mod: &'a str) -> Vec<GoReplace<'a>> {
    go_directives(go_mod, "replace")
        .into_iter()
        .filter_map(|entry| {
            let arrow = entry.iter().position(|&field| field == "=>")?;
            let (old, new) = (&entry[..arrow], &entry[arrow + 1..]);
            let (old, old_version) = match *old {
                [old] => (old, None),
                [old, version] => (old, Some(version)),
                _ => return None,
            };
            (!new.is_empty()).then(|| GoReplace {
                old,
                old_version,
                new: new.to_vec(),
            })
        })
        .collect()
}

/// The fields of each entry of the `keyword` directives of `go_mod`, a go.mod's text, lines and blocks alike, in
/// order, with comments cut and quotes taken off.
fn go_directives<'a>(go_mod: &'a str, keyword: &str) -> Vec<Vec<&'a str>> {
    let mut out = vec![];
    let mut in_block = false;
    for line in go_mod.lines() {
        let line = line.split("//").next().unwrap_or_default().trim();
        let rest = if in_block {
            line
        } else {
            let Some(body) = directive_body(line, keyword) else {
                continue;
            };
            in_block = body.starts_with('(');
            body.trim_start_matches('(')
        };
        // A block may close on the line that opens it.
        let entry = match rest.split_once(')') {
            Some((entry, _)) if in_block => {
                in_block = false;
                entry
            }
            _ => rest,
        };
        let fields: Vec<&str> = entry.split_whitespace().map(|f| f.trim_matches('"')).collect();
        if !fields.is_empty() {
            out.push(fields);
        }
    }
    out
}

/// What follows `keyword` in `line`, a go.mod line with its comment cut, when it is that directive: one entry, or a
/// block's `(` and what follows it. go's lexer ends the keyword at `(` as at a space, so `require(` opens a block
/// too. None for any other line.
fn directive_body<'a>(line: &'a str, keyword: &str) -> Option<&'a str> {
    let body = line.strip_prefix(keyword)?;
    body.starts_with([' ', '\t', '('])
        .then(|| body.trim_start())
}

/// Each package `base` and `head` lock at different versions, by name, with the versions only one of them locks.
fn package_edits(base: &Locked, head: &Locked) -> Vec<PackageEdit> {
    let names: BTreeSet<&String> = base.keys().chain(head.keys()).collect();
    let empty = BTreeSet::new();
    let only =
        |a: &BTreeSet<String>, b: &BTreeSet<String>| a.difference(b).cloned().collect::<Vec<_>>();
    names
        .into_iter()
        .filter_map(|name| {
            let (b, h) = (
                base.get(name).unwrap_or(&empty),
                head.get(name).unwrap_or(&empty),
            );
            (b != h).then(|| PackageEdit {
                name: name.clone(),
                base: only(b, h),
                head: only(h, b),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn edits(name: &str, base: &str, head: &str) -> Vec<(String, Vec<String>, Vec<String>)> {
        let (base, head) = (
            packages(name, base.as_bytes(), "").unwrap().fetched,
            packages(name, head.as_bytes(), "").unwrap().fetched,
        );
        package_edits(&base, &head)
            .into_iter()
            .map(|p| (p.name, p.base, p.head))
            .collect()
    }

    const CRATES_IO: &str = "registry+https://github.com/rust-lang/crates.io-index";

    fn edit(name: &str, base: &[&str], head: &[&str]) -> (String, Vec<String>, Vec<String>) {
        let strings = |v: &[&str]| v.iter().map(|s| s.to_string()).collect();
        (name.into(), strings(base), strings(head))
    }

    #[test]
    fn cargo_lock_s_fetched_crates_are_listed_and_the_tree_s_own_are_not() {
        let crate_ = |name: &str, version: &str, source: bool| {
            let source = if source {
                "source = \"registry+https://github.com/rust-lang/crates.io-index\"\n"
            } else {
                ""
            };
            format!("[[package]]\nname = \"{name}\"\nversion = \"{version}\"\n{source}\n")
        };
        let base = [
            crate_("gate", "0.1.0", false),
            crate_("serde", "1.0.1", true),
            crate_("old", "0.3.0", true),
        ];
        let head = [
            crate_("gate", "0.2.0", false),
            crate_("serde", "1.0.2", true),
            crate_("new", "2.0.0", true),
        ];
        assert_eq!(
            edits("Cargo.lock", &base.concat(), &head.concat()),
            [
                edit("new", &[], &["2.0.0"]),
                edit("old", &["0.3.0"], &[]),
                edit("serde", &["1.0.1"], &["1.0.2"]),
            ]
        );
    }

    #[test]
    fn a_second_version_of_a_crate_is_listed_alone() {
        let lock = |versions: &[&str]| {
            let source = "source = \"registry+https://github.com/rust-lang/crates.io-index\"";
            versions
                .iter()
                .map(|v| format!("[[package]]\nname = \"rand\"\nversion = \"{v}\"\n{source}\n"))
                .collect()
        };
        let (base, head): (String, String) = (lock(&["0.8.5"]), lock(&["0.8.5", "0.9.0"]));
        assert_eq!(
            edits("Cargo.lock", &base, &head),
            [edit("rand", &[], &["0.9.0"])]
        );
    }

    #[test]
    fn uv_lock_s_packages_from_a_registry_git_or_url_are_listed() {
        let package = |name: &str, version: &str, source: &str| {
            format!("[[package]]\nname = \"{name}\"\nversion = \"{version}\"\nsource = {{ {source} }}\n\n")
        };
        let base = [
            "version = 1\n\n".into(),
            package("app", "0.1.0", "editable = \".\""),
            package(
                "requests",
                "2.31.0",
                "registry = \"https://pypi.org/simple\"",
            ),
            package("lib", "1.0", "git = \"https://example.com/lib\""),
        ];
        let head = [
            "version = 1\n\n".into(),
            package("app", "0.2.0", "editable = \".\""),
            package("member", "0.1.0", "virtual = \"member\""),
            package(
                "requests",
                "2.32.0",
                "registry = \"https://pypi.org/simple\"",
            ),
            package(
                "wheel",
                "0.1",
                "url = \"https://example.com/wheel-0.1.whl\"",
            ),
        ];
        assert_eq!(
            edits("uv.lock", &base.concat(), &head.concat()),
            [
                edit("lib", &["1.0 (git+https://example.com/lib)"], &[]),
                edit("requests", &["2.31.0"], &["2.32.0"]),
                edit(
                    "wheel",
                    &[],
                    &["0.1 (url+https://example.com/wheel-0.1.whl)"]
                ),
            ]
        );
    }

    #[test]
    fn go_mod_s_requires_are_listed_single_or_in_a_block() {
        let base =
            "module example.com/m\n\ngo 1.22\n\nrequire golang.org/x/text v0.14.0\n\nrequire (\n\
                    \texample.com/a v1.0.0\n\texample.com/b v1.2.0 // indirect\n)\n";
        let head = "module example.com/m\n\ngo 1.22\n\nrequire (\n\texample.com/a v1.1.0\n\t\"example.com/c\" v0.1.0\n\
                    \tgolang.org/x/text v0.14.0\n)\n\nreplace example.com/a v1.1.0 => ../a\n";
        assert_eq!(
            edits("go.mod", base, head),
            [
                edit("example.com/a", &["v1.0.0"], &["v1.1.0 (=> ../a)"]),
                edit("example.com/b", &["v1.2.0"], &[]),
                edit("example.com/c", &[], &["v0.1.0"]),
            ]
        );
    }

    #[test]
    fn a_package_fetched_from_git_or_a_url_names_its_source_so_a_swap_at_one_version_is_a_move() {
        let crate_ = |source: &str| {
            format!("[[package]]\nname = \"serde\"\nversion = \"1.0.1\"\nsource = \"{source}\"\n")
        };
        let fork = "git+https://example.com/fork#abc";
        assert_eq!(
            edits("Cargo.lock", &crate_(CRATES_IO), &crate_(fork)),
            [edit("serde", &["1.0.1"], &[&format!("1.0.1 ({fork})")])]
        );
        let package = |source: &str| {
            format!(
                "[[package]]\nname = \"requests\"\nversion = \"2.31.0\"\nsource = {{ {source} }}\n"
            )
        };
        assert_eq!(
            edits(
                "uv.lock",
                &package("registry = \"https://pypi.org/simple\""),
                &package("url = \"https://example.com/requests.whl\"")
            ),
            [edit(
                "requests",
                &["2.31.0"],
                &["2.31.0 (url+https://example.com/requests.whl)"]
            )]
        );
    }

    #[test]
    fn go_mod_s_require_block_may_open_without_a_space_or_on_one_line() {
        let base =
            "module m\n\nrequire(\n\texample.com/a v1.0.0\n)\n\nrequire ( example.com/b v0.1.0 )\n";
        let head =
            "module m\n\nrequire(\n\texample.com/a v1.1.0\n)\n\nrequire ( example.com/b v0.2.0 )\n";
        assert_eq!(
            edits("go.mod", base, head),
            [
                edit("example.com/a", &["v1.0.0"], &["v1.1.0"]),
                edit("example.com/b", &["v0.1.0"], &["v0.2.0"]),
            ]
        );
    }

    /// A go.mod that requires `example.com/a` at v1.0.0, with `replace`, a directive or none, after it.
    fn go_mod_replacing(replace: &str) -> String {
        format!("module m\n\ngo 1.22\n\nrequire example.com/a v1.0.0\n{replace}")
    }

    #[test]
    fn a_replace_added_to_a_module_go_mod_requires_moves_it_to_the_replacement() {
        let head = go_mod_replacing("replace example.com/a => example.com/a-fork v1.2.0\n");
        assert_eq!(
            edits("go.mod", &go_mod_replacing(""), &head),
            [edit("example.com/a", &["v1.0.0"], &["v1.0.0 (=> example.com/a-fork v1.2.0)"])]
        );
    }

    #[test]
    fn a_replace_retargeted_moves_the_module_it_replaces() {
        let base = go_mod_replacing("replace example.com/a v1.0.0 => example.com/a-fork v1.2.0\n");
        let head = go_mod_replacing("replace (\n\texample.com/a => ../a\n)\n");
        assert_eq!(
            edits("go.mod", &base, &head),
            [edit("example.com/a", &["v1.0.0 (=> example.com/a-fork v1.2.0)"], &["v1.0.0 (=> ../a)"])]
        );
    }

    #[test]
    fn a_replace_removed_moves_the_module_back_to_its_required_version() {
        let base = go_mod_replacing("replace example.com/a => ../a\n");
        assert_eq!(
            edits("go.mod", &base, &go_mod_replacing("")),
            [edit("example.com/a", &["v1.0.0 (=> ../a)"], &["v1.0.0"])]
        );
    }

    #[test]
    fn a_replace_of_another_version_or_module_moves_nothing() {
        let head = go_mod_replacing(concat!(
            "replace example.com/a v0.9.0 => ../a\n",
            "replace example.com/unrequired => ../b\n",
        ));
        assert_eq!(edits("go.mod", &go_mod_replacing(""), &head), []);
    }

    #[test]
    fn a_replace_of_the_required_version_wins_over_one_of_every_version() {
        let head = go_mod_replacing(concat!(
            "replace example.com/a v1.0.0 => ../pinned\n",
            "replace example.com/a => ../any\n",
        ));
        assert_eq!(
            edits("go.mod", &go_mod_replacing(""), &head),
            [edit("example.com/a", &["v1.0.0"], &["v1.0.0 (=> ../pinned)"])]
        );
    }

    #[test]
    fn go_mod_s_replaces_are_read_single_or_in_a_block_and_their_replacement_read_back() {
        let go_mod = concat!(
            "module m\n\n",
            "replace example.com/a => example.com/a-fork v1.2.0 // pinned\n",
            "replace (\n\texample.com/b v1.0.0 => \"example.com/b-fork\" v1.0.1\n\texample.com/c => ../c\n)\n",
            "require (\n\texample.com/a v0.1.0\n\texample.com/b v1.0.0\n",
            "\texample.com/c v0.2.0\n\texample.com/d v1.0.0\n)\n",
        );
        let listed: Vec<(String, String)> = (packages("go.mod", go_mod.as_bytes(), "").unwrap().fetched)
            .into_iter()
            .flat_map(|(name, versions)| versions.into_iter().map(move |v| (name.clone(), v)))
            .collect();
        let pair = |name: &str, version: &str| (name.to_string(), version.to_string());
        assert_eq!(
            listed,
            [
                pair("example.com/a", "v0.1.0 (=> example.com/a-fork v1.2.0)"),
                pair("example.com/b", "v1.0.0 (=> example.com/b-fork v1.0.1)"),
                pair("example.com/c", "v0.2.0 (=> ../c)"),
                pair("example.com/d", "v1.0.0"),
            ]
        );
        let replacements: Vec<_> = listed.iter().map(|(_, v)| go_replacement(v)).collect();
        assert_eq!(
            replacements,
            [
                Some(("example.com/a-fork", Some("v1.2.0"))),
                Some(("example.com/b-fork", Some("v1.0.1"))),
                Some(("../c", None)),
                None,
            ]
        );
        assert_eq!(go_replacement("1.0.1 (git+https://example.com/fork#abc)"), None);
    }

    #[test]
    fn own_packages_are_those_the_tree_alone_locks_a_name_of() {
        let cargo_lock = concat!(
            "version = 4\n",
            "[[package]]\nname = \"app\"\nversion = \"0.1.0\"\n",
            "[[package]]\nname = \"log\"\nversion = \"0.1.0\"\n",
            "[[package]]\nname = \"log\"\nversion = \"0.4.0\"\n",
            "source = \"registry+https://github.com/rust-lang/crates.io-index\"\n",
        );
        let file = |path: &str, base: Option<&str>, head: Option<&str>| LockFile {
            path: path.into(),
            base_path: path.into(),
            base: Ok(base.map(|b| b.as_bytes().to_vec())),
            head: Ok(head.map(|h| h.as_bytes().to_vec())),
        };
        let lock = file("Cargo.lock", None, Some(cargo_lock));
        assert_eq!(
            own_packages(&lock, false),
            BTreeSet::from(["app".to_string()])
        );
        assert_eq!(own_packages(&lock, true), BTreeSet::new());
        let go_mod = file("go.mod", None, Some("module m\nrequire app v1.0.0\n"));
        assert_eq!(own_packages(&go_mod, false), BTreeSet::new());
    }

    #[test]
    fn a_lock_file_that_does_not_parse_says_why() {
        assert!(packages("Cargo.lock", b"[[package]\n", "")
            .unwrap_err()
            .starts_with("does not parse: "));
        assert!(packages("uv.lock", b"\xff", "")
            .unwrap_err()
            .starts_with("is not UTF-8: "));
    }

    #[test]
    fn only_lock_files_are_named_as_one() {
        assert_eq!(lock_file_name(OsStr::new("svc/go.mod")), Some("go.mod"));
        assert_eq!(lock_file_name(OsStr::new("Cargo.lock")), Some("Cargo.lock"));
        assert_eq!(lock_file_name(OsStr::new("go.sum")), None);
        assert_eq!(lock_file_name(OsStr::new("notuv.lock")), None);
    }
}
