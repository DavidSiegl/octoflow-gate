//! What lang_rust lists for the doc-names check: a file's definitions and re-exports by their qualified names, and its
//! doc comments.
//! What the check decides with them is crates/gate/tests/doc_names.rs's.

use std::collections::BTreeSet;
use std::path::Path;

use lang_rust::{definitions, doc_comments, re_exports};

const SOURCE: &str = "\
//! The crate's doc,
//! on two lines.

/// A point.
pub struct Point<T>(T);

impl<T> std::fmt::Display for Point<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        fn inner() {}
        Ok(())
    }
}

pub trait Shape {
    /** Its area. */
    fn area(&self) -> f64;
}

mod inner {
    //// Not a doc: four slashes.
    pub enum Kind {}
}
";

#[test]
fn definitions_are_named_by_crate_module_holders_and_own_name_in_the_order_they_start() {
    let named = |path: &str, source: &str| -> Vec<String> {
        definitions(Path::new(path), source.as_bytes()).iter().map(|d| d.name.join("::")).collect()
    };
    let names = named("crates/geo-lib/src/shapes/mod.rs", SOURCE);
    assert_eq!(
        names,
        [
            "geo_lib::shapes::Point",
            "geo_lib::shapes::Point::fmt",
            "geo_lib::shapes::Shape",
            "geo_lib::shapes::Shape::area",
            "geo_lib::shapes::inner::Kind",
        ]
    );
    assert_eq!(named("tests/cli.rs", "fn run() {}"), ["tests::cli::run"]);
    assert_eq!(named("tests/common/mod.rs", "fn run() {}"), ["tests::common::run"]);
}

#[test]
fn a_definition_renamed_unchanged_keeps_its_body_and_an_edited_one_does_not() {
    let body = |source: &str| definitions(Path::new("src/lib.rs"), source.as_bytes())[0].body.clone();
    assert_eq!(body("fn add(a: u8) -> u8 { a + 1 }"), body("/// Doc.\nfn plus(a: u8)  ->  u8 {\n    a + 1\n}"));
    assert_ne!(body("fn add(a: u8) -> u8 { a + 1 }"), body("fn add(a: u8) -> u8 { a + 2 }"));
}

#[test]
fn doc_comments_are_runs_of_line_docs_and_block_docs_with_their_markers_removed() {
    let docs: Vec<(u32, String)> = doc_comments(SOURCE.as_bytes()).into_iter().map(|d| (d.line, d.text)).collect();
    assert_eq!(
        docs,
        [
            (1, "The crate's doc,\non two lines.".to_string()),
            (4, "A point.".to_string()),
            (15, "Its area. ".to_string()),
        ]
    );
}

#[test]
fn docs_pub_uses_and_extern_crates_are_listed_by_the_name_they_bind_a_private_or_an_underscore_one_by_none() {
    let source = "\
pub use render::markdown;
pub use render::{html as page, self, text::{plain, self as texts}};
pub(crate) use crate::other::Thing;
pub use r#async::r#type;
pub use serde;
pub use glob::*;
pub extern crate alloc;
pub extern crate r#gen as made;
pub extern crate core as _;
extern crate std;
pub use std::fmt::Write as _;
use private::Hidden;
pub(self) use private::Own;
pub( in self ) use private::AlsoOwn;

mod inner {
    pub use super::markdown as md;
}

fn f() {
    pub use x::Nested;
}
";
    assert_eq!(
        re_exported(&[("crates/geo-lib/src/shapes.rs", source)]),
        names(&[
            "geo_lib::shapes::markdown",
            "geo_lib::shapes::page",
            "geo_lib::shapes::render",
            "geo_lib::shapes::plain",
            "geo_lib::shapes::texts",
            "geo_lib::shapes::Thing",
            "geo_lib::shapes::type",
            "geo_lib::shapes::serde",
            "geo_lib::shapes::inner::md",
            "geo_lib::shapes::alloc",
            "geo_lib::shapes::made",
        ])
    );
    assert!(re_exports(&[("src/lib.rs".into(), b"pub use \xff::x;\n".to_vec())]).is_empty());
}

/// The names the modules of `files`, each (path, source), re-export, their parts joined by `::`.
fn re_exported(files: &[(&str, &str)]) -> BTreeSet<String> {
    let files: Vec<_> = files.iter().map(|(path, source)| ((*path).into(), source.as_bytes().to_vec())).collect();
    re_exports(&files).iter().map(|name| name.join("::")).collect()
}

/// `written` as [`re_exported`] gives names.
fn names(written: &[&str]) -> BTreeSet<String> {
    written.iter().map(ToString::to_string).collect()
}

#[test]
fn docs_a_glob_re_exports_what_its_module_shows_others_by_any_path_to_it() {
    let ops = "\
pub fn sum() {}
pub(crate) struct Calc;
impl Calc {
    fn add() {}
}
pub trait Shape {
    fn area();
}
fn hidden() {}
struct Secret;
impl Secret {
    pub fn open() {}
}
pub mod deeper {
    pub fn far() {}
    pub(crate) mod still {
        pub struct Deep;
    }
    mod unseen {
        pub fn lost() {}
    }
}
";
    let brought = ["sum", "Calc", "Calc::add", "Shape", "Shape::area", "deeper::far", "deeper::still::Deep"]
        .map(|name| format!("calc::{name}"));
    let brought: Vec<&str> = brought.iter().map(String::as_str).collect();
    for glob in ["ops::*", "self::ops::*", "crate::ops::*", "{ops::{self as _, *}}", "crate::{ops::*}"] {
        let root = format!("mod ops;\npub use {glob};\n");
        let files = [("crates/calc/src/lib.rs", root.as_str()), ("crates/calc/src/ops.rs", ops)];
        assert_eq!(re_exported(&files), names(&brought), "{glob}");
    }
    let private = [("crates/calc/src/lib.rs", "mod ops;\nuse ops::*;\n"), ("crates/calc/src/ops.rs", ops)];
    assert_eq!(re_exported(&private), names(&[]));
}

#[test]
fn docs_a_glob_reads_inline_modules_its_parent_and_another_crate_of_the_tree() {
    let files = [
        ("crates/calc/src/lib.rs", "pub fn top() {}\nmod a {\n    pub fn one() {}\n}\npub use a::*;\nmod b;\n"),
        ("crates/calc/src/b.rs", "pub use super::*;\npub mod in_b {\n    pub use calc_core::parts::*;\n}\n"),
        ("crates/calc-core/src/lib.rs", "pub fn root() {}\npub mod parts;\n"),
        ("crates/calc-core/src/parts.rs", "pub fn part() {}\npub use ::calc_core::*;\n"),
    ];
    let expected = [
        "calc::one",
        "calc::b::top",
        "calc::b::one",
        "calc::b::in_b::part",
        "calc::b::in_b::root",
        "calc_core::parts::root",
        // parts is one of the names its own glob of calc_core brings it.
        "calc_core::parts::parts::part",
        "calc_core::parts::parts::root",
        "calc::b::in_b::parts::part",
        "calc::b::in_b::parts::root",
    ];
    assert_eq!(re_exported(&files), names(&expected));
}

#[test]
fn docs_a_glob_brings_the_names_of_a_module_in_a_file_of_its_own_where_it_has_a_visibility() {
    let brought = |declaration: &str| {
        let ops = format!("{declaration} deeper;\n");
        re_exported(&[
            ("crates/calc/src/lib.rs", "mod ops;\npub use ops::*;\n"),
            ("crates/calc/src/ops.rs", ops.as_str()),
            ("crates/calc/src/ops/deeper.rs", "pub fn far() {}\n"),
        ])
    };
    assert_eq!(brought("pub mod"), names(&["calc::deeper::far"]));
    assert_eq!(brought("mod"), names(&[]));
}

#[test]
fn docs_a_glob_reads_each_file_a_module_has_for_a_platform() {
    let root = "\
#[cfg(unix)]
#[path = \"unix.rs\"]
mod imp;
#[cfg(windows)]
#[path = \"windows.rs\"]
mod imp;
pub use imp::*;
";
    let files = [
        ("crates/calc/src/lib.rs", root),
        ("crates/calc/src/unix.rs", "pub fn sync() {}\n"),
        ("crates/calc/src/windows.rs", "pub fn other() {}\n"),
    ];
    assert_eq!(re_exported(&files), names(&["calc::sync", "calc::other"]));
}

#[test]
fn docs_a_glob_of_another_crate_brings_the_pub_names_alone_of_each_crate_so_named() {
    let core = "\
pub fn sum() {}
pub(crate) fn helper() {}
mod inner {
    pub fn shown() {}
    pub fn kept() {}
}
pub use inner::shown;
pub(crate) use inner::*;
pub(crate) mod parts {
    pub fn part() {}
}
";
    let files = [
        ("crates/api/src/lib.rs", "pub use calc::*;\n"),
        ("crates/calc/src/lib.rs", core),
        ("tests/fixtures/calc/src/lib.rs", "pub fn other() {}\n"),
    ];
    let brought: BTreeSet<String> = re_exported(&files).into_iter().filter(|n| n.starts_with("api::")).collect();
    assert_eq!(brought, names(&["api::sum", "api::shown", "api::other"]));
}

#[test]
fn docs_an_item_of_its_own_hides_what_a_glob_would_bring_but_a_module_hides_no_function() {
    let files = [
        ("src/lib.rs", "mod ops;\nmod b;\nmod sum;\npub use b::*;\npub use sum::*;\n"),
        ("src/ops.rs", "pub fn total() {}\npub fn kept() {}\npub mod deeper {\n    pub fn far() {}\n}\n"),
        ("src/b.rs", "pub use crate::ops::*;\nfn total() {}\nmod deeper {}\n"),
        ("src/sum.rs", "pub fn sum() {}\n"),
    ];
    assert_eq!(re_exported(&files), names(&["b::kept", "kept", "sum"]));
}

#[test]
fn docs_an_item_only_a_test_build_has_hides_nothing_a_glob_brings() {
    let ops = "pub fn sum() {}\npub mod testing {\n    pub fn near() {}\n}\n";
    let brought = |own: &str, testing: &str| {
        let root = format!("mod ops;\npub use ops::*;\n{own}");
        re_exported(&[("src/lib.rs", root.as_str()), ("src/ops.rs", ops), ("src/testing.rs", testing)])
    };
    let both = names(&["sum", "testing::near"]);
    for own in [
        "#[cfg(test)]\nfn sum() {}\n#[cfg(test)]\nmod testing;\n",
        "#[cfg(all(test, unix))]\nfn sum() {}\nmod testing {\n    #![cfg(test)]\n}\n",
    ] {
        assert_eq!(brought(own, ""), both, "{own}");
    }
    assert_eq!(brought("mod testing;\n", "#![cfg(test)]\n"), both);
    assert_eq!(brought("#[cfg(not(test))]\nfn sum() {}\nmod testing;\n", ""), names(&[]));
}

#[test]
fn docs_a_function_and_a_type_of_one_name_do_not_hide_each_other_but_a_type_and_a_module_do() {
    let class = "pub struct Button;\nimpl Button {\n    pub fn click() {}\n}\n";
    let brought = |own: &str, ops: &str| {
        let own = format!("pub use super::ops::*;\n{own}\n");
        let files =
            [("src/lib.rs", "mod b;\nmod ops;\npub use b::*;\n"), ("src/b.rs", own.as_str()), ("src/ops.rs", ops)];
        re_exported(&files).into_iter().filter(|name| !name.starts_with("b::")).collect::<BTreeSet<String>>()
    };
    assert_eq!(brought("fn Button() {}", class), names(&["Button", "Button::click"]));
    assert_eq!(brought("struct Button {}", "pub fn Button() {}\n"), names(&["Button"]));
    // A struct with no braces is a function of its name too, or a constant.
    for own in ["struct Button;", "struct Button(u8);"] {
        assert_eq!(brought(own, "pub fn Button() {}\n"), names(&[]), "{own}");
    }
    assert_eq!(brought("struct Button {}", class), names(&[]));
    assert_eq!(brought("mod Button {}", class), names(&[]));
    assert_eq!(brought("struct inner {}", "pub mod inner {\n    pub fn far() {}\n}\n"), names(&[]));
}

#[test]
fn docs_a_function_or_a_type_hides_a_name_a_glob_brings_through_a_use_but_a_module_does_not() {
    let brought = |own: &str| {
        let own = format!("pub use super::ops::*;\n{own}\n");
        let files = [
            ("src/lib.rs", "mod b;\nmod ops;\nmod render;\npub use b::*;\n"),
            ("src/b.rs", own.as_str()),
            ("src/ops.rs", "pub use crate::render::markdown;\n"),
            ("src/render.rs", "pub fn markdown() {}\n"),
        ];
        re_exported(&files)
    };
    assert_eq!(brought("fn markdown() {}"), names(&["ops::markdown"]));
    assert_eq!(brought("struct markdown {}"), names(&["ops::markdown"]));
    assert_eq!(brought("mod markdown {}"), names(&["ops::markdown", "b::markdown", "markdown"]));
}

#[test]
fn docs_globs_that_read_each_other_or_nothing_of_the_tree_end() {
    let files = [
        ("src/lib.rs", "mod a;\nmod b;\n"),
        ("src/a.rs", "pub fn one() {}\npub use super::b::*;\npub use self::*;\n"),
        ("src/b.rs", "pub fn two() {}\npub use crate::a::*;\npub use serde::*;\npub use super::super::*;\n"),
    ];
    assert_eq!(re_exported(&files), names(&["a::two", "b::one"]));
}
