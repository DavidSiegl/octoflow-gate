//! lang_rust::test_modules, lang_rust::modules and lang_rust::could_import: the files of a tree that only test code
//! takes in, where each file sits in the module tree, and which files could import which.

use std::collections::BTreeSet;
use std::ffi::OsString;

/// The paths lang_rust::test_modules gives for the tree of `files`, each (path, source), in order.
fn test_modules(files: &[(&str, &str)]) -> BTreeSet<String> {
    let tree: Vec<(OsString, Vec<u8>)> =
        files.iter().map(|&(path, source)| (path.into(), source.as_bytes().to_vec())).collect();
    lang_rust::test_modules(&tree).into_iter().map(|p| p.to_string_lossy().into_owned()).collect()
}

fn paths(paths: &[&str]) -> BTreeSet<String> {
    paths.iter().map(|p| (*p).to_string()).collect()
}

#[test]
fn a_file_a_cfg_test_declaration_takes_in_is_test_code_with_the_files_it_declares() {
    // Wrapped so that no line starts with a cfg, which the release ci/gate.pin names reads as a skip added to this
    // test's body until the pin reaches 0.12.0 (#47).
    let lib = "mod real;\n#[cfg(test)]\nmod fakes;\n#[cfg(all(test, unix))]\n#[path = \"support/helpers.rs\"]\n\
               mod helpers;\n#[cfg(test)]\nmod tests {\n    mod cases;\n}\n";
    let files = [
        ("src/lib.rs", lib),
        ("src/real.rs", "pub fn one() {}\n"),
        ("src/fakes/mod.rs", "mod clock;\n"),
        ("src/fakes/clock.rs", "pub fn now() {}\n"),
        ("src/support/helpers.rs", "pub fn help() {}\n"),
        ("src/tests/cases.rs", "#[test]\nfn case() {}\n"),
    ];
    let expected = paths(&["src/fakes/mod.rs", "src/fakes/clock.rs", "src/support/helpers.rs", "src/tests/cases.rs"]);
    assert_eq!(test_modules(&files), expected);
}

#[test]
fn a_file_declared_by_test_code_and_by_code_alike_is_code_as_is_a_crate_root() {
    let files = [
        ("src/lib.rs", "mod shared;\n"),
        ("src/main.rs", "#[cfg(test)]\nmod shared;\n"),
        ("src/shared.rs", "pub fn s() {}\n"),
        ("tests/it.rs", "#[test]\nfn it() {}\n"),
        ("src/broken.rs", "fn broken( {\n"),
    ];
    assert_eq!(test_modules(&files), BTreeSet::new());
}

#[test]
fn a_file_that_opens_with_cfg_test_is_test_code_with_the_files_it_declares() {
    let files = [
        ("src/lib.rs", "mod only;\n"),
        ("src/only.rs", "#![cfg(test)]\nmod deeper;\n"),
        ("src/only/deeper.rs", "pub fn d() {}\n"),
        ("src/bin/check.rs", "#![cfg(test)]\nfn main() {}\n"),
    ];
    assert_eq!(test_modules(&files), paths(&["src/only.rs", "src/only/deeper.rs", "src/bin/check.rs"]));
}

#[test]
fn a_file_declared_by_test_code_first_and_by_code_after_is_code() {
    // The test declaration of util.rs comes first, by #[path], and so does that of shared.rs, by both children.
    let lib = "#[cfg(test)]\n#[path = \"util.rs\"]\nmod test_util;\nmod util;\n#[cfg(test)]\nmod a;\nmod b;\n";
    let files = [
        ("src/lib.rs", lib),
        ("src/util.rs", "pub fn u() {}\n"),
        ("src/a.rs", "#[path = \"shared.rs\"]\nmod shared;\n"),
        ("src/b.rs", "#[path = \"shared.rs\"]\nmod shared;\n"),
        ("src/shared.rs", "pub fn s() {}\n"),
    ];
    assert_eq!(test_modules(&files), paths(&["src/a.rs"]));
}

/// What lang_rust::modules gives for the tree of `files`, each (path, source): each file's crate roots and module
/// paths, as `root: a::b`, in order.
fn modules(files: &[(&str, &str)]) -> Vec<(String, Vec<String>)> {
    let tree: Vec<(OsString, Vec<u8>)> =
        files.iter().map(|&(path, source)| (path.into(), source.as_bytes().to_vec())).collect();
    let mut out: Vec<(String, Vec<String>)> = lang_rust::modules(&tree)
        .into_iter()
        .map(|(file, places)| {
            let mut places: Vec<String> = places
                .into_iter()
                .map(|(root, path)| format!("{}: {}", root.to_string_lossy(), path.join("::")))
                .collect();
            places.sort();
            (file.to_string_lossy().into_owned(), places)
        })
        .collect();
    out.sort();
    out
}

#[test]
fn each_file_is_placed_from_every_crate_root_that_reaches_it() {
    let files = [
        ("src/lib.rs", "mod calc;\n"),
        ("src/calc/mod.rs", "#[cfg(test)]\nmod tests;\n"),
        ("src/calc/tests.rs", "#[test]\nfn t() {}\n"),
        ("src/main.rs", "mod cli;\n"),
        ("src/cli.rs", "#[path = \"../support/args.rs\"]\nmod args;\n"),
        ("support/args.rs", "pub fn parse() {}\n"),
        ("tests/a.rs", "mod common;\n"),
        ("tests/b.rs", "mod common;\n"),
        ("tests/common/mod.rs", "pub fn shared() {}\n"),
        ("src/broken.rs", "fn broken( {\n"),
    ];
    let place = |file: &str, places: &[&str]| (file.to_string(), places.iter().map(|p| p.to_string()).collect());
    assert_eq!(
        modules(&files),
        vec![
            place("src/broken.rs", &["src/broken.rs: "]),
            place("src/calc/mod.rs", &["src/lib.rs: calc"]),
            place("src/calc/tests.rs", &["src/lib.rs: calc::tests"]),
            place("src/cli.rs", &["src/main.rs: cli"]),
            place("src/lib.rs", &["src/lib.rs: "]),
            place("src/main.rs", &["src/main.rs: "]),
            place("support/args.rs", &["src/main.rs: cli::args"]),
            place("tests/a.rs", &["tests/a.rs: "]),
            place("tests/b.rs", &["tests/b.rs: "]),
            place("tests/common/mod.rs", &["tests/a.rs: common", "tests/b.rs: common"]),
        ]
    );
}

#[test]
fn a_file_could_import_another_of_its_crate_that_neither_holds_unless_it_is_test_code() {
    let files: Vec<(OsString, Vec<u8>)> = [
        ("src/lib.rs", "mod a;\nmod b;\nmod c;\n#[cfg(test)] mod t;\n"),
        ("src/a.rs", "mod inner;\n"),
        ("src/a/inner.rs", "pub fn f() {}\n"),
        ("src/b.rs", "pub fn g() {}\n"),
        ("src/c.rs", "#![cfg(test)]\npub fn h() {}\n"),
        ("src/t.rs", "pub fn k() {}\n"),
        ("other/lib.rs", "pub fn m() {}\n"),
    ]
    .iter()
    .map(|&(path, source)| (path.into(), source.as_bytes().to_vec()))
    .collect();
    let could = lang_rust::could_import(&files);
    let pair = |from: &str, to: &str| could(from.as_ref(), to.as_ref());
    assert!(pair("src/a.rs", "src/b.rs") && pair("src/b.rs", "src/a.rs") && pair("src/a/inner.rs", "src/b.rs"));
    // One module holds the other.
    assert!(!pair("src/lib.rs", "src/a.rs") && !pair("src/a/inner.rs", "src/a.rs") && !pair("src/a.rs", "src/a.rs"));
    // Test code, a file only test code declares, or one opening with a crate-level cfg(test).
    assert!(!pair("src/t.rs", "src/b.rs") && !pair("src/c.rs", "src/b.rs"));
    // No crate in common, or not a file of the tree.
    assert!(!pair("src/b.rs", "other/lib.rs") && !pair("src/b.rs", "src/missing.rs"));
}

#[test]
fn a_file_a_path_attribute_names_declares_its_modules_beside_it() {
    let files = [
        ("src/lib.rs", "#[path = \"foo_impl.rs\"] mod foo;\n#[cfg(test)] #[path = \"lib_tests.rs\"] mod tests;\n"),
        ("src/foo_impl.rs", "mod bar;\n"),
        ("src/bar.rs", "mod deep;\n"),
        ("src/bar/deep.rs", "pub fn d() {}\n"),
        ("src/lib_tests.rs", "mod helpers;\n"),
        ("src/helpers.rs", "pub fn h() {}\n"),
    ];
    assert_eq!(test_modules(&files), paths(&["src/lib_tests.rs", "src/helpers.rs"]));
    let tree: Vec<(OsString, Vec<u8>)> =
        files.iter().map(|&(path, source)| (path.into(), source.as_bytes().to_vec())).collect();
    let placed = lang_rust::modules(&tree);
    let place = |path: &str| placed[std::ffi::OsStr::new(path)].clone();
    let below = |names: &[&str]| vec![("src/lib.rs".into(), names.iter().map(|n| (*n).to_string()).collect())];
    assert_eq!(place("src/bar.rs"), below(&["foo", "bar"]));
    // A module `mod bar;` declares is again looked for below its own name.
    assert_eq!(place("src/bar/deep.rs"), below(&["foo", "bar", "deep"]));
}

#[test]
fn the_test_fns_are_those_with_an_attribute_that_may_make_a_test_in_every_module_of_each_crate_root() {
    let lib = "\
mod a;
#[cfg(windows)]
mod b {
    #[tokio::test]
    async fn waits() {}
    #[allow(unused)]
    /// Helps.
    fn helps() {}
    struct S;
    impl S {
        #[rstest]
        fn method() {}
    }
    #[rstest]
    fn r#match() {
        #[test]
        fn nested() {}
    }
}
fn plain() {}
";
    let tree: Vec<(OsString, Vec<u8>)> = [
        ("src/lib.rs", lib),
        ("src/a.rs", "#![cfg(windows)]\n#[test]\nfn one() {}\n"),
        ("tests/it.rs", "#[path = \"../src/a.rs\"]\nmod shared;\n#[test]\nfn top() {}\n"),
    ]
    .map(|(path, source)| (path.into(), source.as_bytes().to_vec()))
    .to_vec();
    let got: BTreeSet<String> = lang_rust::test_places(&tree)
        .into_iter()
        .map(|test| format!("{} {}", test.root.to_string_lossy(), test.path))
        .collect();
    let expected = [
        "src/lib.rs a::one",
        "src/lib.rs b::waits",
        "src/lib.rs b::match",
        "tests/it.rs shared::one",
        "tests/it.rs top",
    ];
    assert_eq!(got, paths(&expected));
}

#[test]
fn the_module_places_are_those_of_files_and_inline_modules_from_each_crate_root() {
    let tree: Vec<(OsString, Vec<u8>)> = [
        ("src/lib.rs", "mod a;\n#[cfg(windows)]\nmod b {\n    mod r#match {}\n}\nitems! { mod unseen {} }\n"),
        ("src/a.rs", "mod tests {}\n"),
        ("tests/it.rs", "#[path = \"../src/a.rs\"]\nmod shared;\n"),
    ]
    .map(|(path, source)| (path.into(), source.as_bytes().to_vec()))
    .to_vec();
    let text = |m: &lang_rust::ItemPlace| {
        let (_, source) = tree.iter().find(|(path, _)| *path == m.file).unwrap();
        String::from_utf8(source[m.bytes.clone()].to_vec()).unwrap()
    };
    let got: BTreeSet<String> = lang_rust::module_places(&tree)
        .into_iter()
        .map(|m| format!("{} {}: {} {}", m.root.display(), m.path, m.file.display(), text(&m)))
        .collect();
    let expected = [
        "src/lib.rs a: src/a.rs mod tests {}\n",
        "src/lib.rs a::tests: src/a.rs mod tests {}",
        "src/lib.rs b: src/lib.rs #[cfg(windows)]\nmod b {\n    mod r#match {}\n}",
        "src/lib.rs b::match: src/lib.rs mod r#match {}",
        "tests/it.rs shared: src/a.rs mod tests {}\n",
        "tests/it.rs shared::tests: src/a.rs mod tests {}",
    ];
    assert_eq!(got, paths(&expected));
}
