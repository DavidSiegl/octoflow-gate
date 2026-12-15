//! What lang_rust lists for the doc-names check: a file's definitions and re-exports by their qualified names, and its
//! doc comments.
//! What the check decides with them is crates/gate/tests/doc_names.rs's.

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
fn pub_uses_are_listed_by_the_name_they_bind_in_the_module_a_glob_a_private_or_an_underscore_one_by_none() {
    let source = "\
pub use render::markdown;
pub use render::{html as page, self, text::{plain, self as texts}};
pub(crate) use crate::other::Thing;
pub use r#async::r#type;
pub use serde;
pub use glob::*;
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
    let names: Vec<String> =
        re_exports(Path::new("crates/geo-lib/src/shapes.rs"), source.as_bytes()).iter().map(|n| n.join("::")).collect();
    assert_eq!(
        names,
        [
            "geo_lib::shapes::markdown",
            "geo_lib::shapes::page",
            "geo_lib::shapes::render",
            "geo_lib::shapes::plain",
            "geo_lib::shapes::texts",
            "geo_lib::shapes::Thing",
            "geo_lib::shapes::type",
            "geo_lib::shapes::serde",
            "geo_lib::shapes::inner::md",
        ]
    );
    assert!(re_exports(Path::new("src/lib.rs"), b"pub use \xff::x;\n").is_empty());
}
