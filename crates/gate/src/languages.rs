//! The languages the gate reads the source of: how a file of one is told, by its name or its first line, how one a tool
//! generated is marked, and the front end that reads it (crates/lang-python, crates/lang-rust, crates/lang-go).

use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::io::Read;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use lang_python::FIRST_LINE_BYTES;
use model::{SourceFile, Unreadable};

use crate::paths::regular_file;

/// The file whose directory, and those below it, are a Go module.
pub(crate) const GO_MANIFEST: &str = "go.mod";

/// How one language's source files are told among a change's and read.
pub(crate) struct Language {
    /// Whether the file at `path`, from the tree's top level, holds the language's source. `head` gives the file's
    /// first [`FIRST_LINE_BYTES`] bytes, none for a file that cannot be read, and is called only when the name does
    /// not decide. Asked through [`Language::holds_file`] and [`Language::holds_bytes`].
    holds: fn(path: &[u8], head: &dyn Fn() -> Vec<u8>) -> bool,
    /// The name of the file that makes its directory and those below it a project of the language, as Go's `go.mod`:
    /// a file of the language outside every such directory is not read as the language's. None for a language whose
    /// files are read wherever they are.
    pub(crate) project: Option<&'static str>,
    /// The lines, from 1, of a file that holds the language's source, `source` being all its bytes, that say a tool
    /// generated it, as the language's generators mark their output in its comments.
    generated_markers: fn(source: &[u8]) -> Vec<u32>,
    /// Whether a file that holds the language's source in the working tree has its base read as the language's too,
    /// whatever the base's name and first line say, so that a file is compared with its base under any name.
    pub(crate) base_of_any_name: bool,
    /// The front end's reading of `source`, the file at `path`.
    pub(crate) read: fn(source: &[u8], path: &OsStr, among_tests: bool) -> Result<SourceFile, Unreadable>,
}

impl Language {
    /// Whether the file at `path`, from `root`, a tree's top, holds the language's source, by its name or, where that
    /// does not decide, its first line. A file that is not a regular one, or cannot be read, has no first line.
    pub(crate) fn holds_file(&self, root: &Path, path: &OsStr) -> bool {
        (self.holds)(path.as_bytes(), &|| head(&root.join(path)))
    }

    /// [`Language::holds_file`] of a file at `path` whose bytes are `source`, wherever they come from.
    pub(crate) fn holds_bytes(&self, path: &OsStr, source: &[u8]) -> bool {
        (self.holds)(path.as_bytes(), &|| source[..source.len().min(FIRST_LINE_BYTES)].to_vec())
    }

    /// Whether a file that holds the language's source, `source` being all its bytes, is marked generated: a
    /// generator's output, not code written to be judged. What a check reads of such a file is the check's to say.
    pub(crate) fn generated(&self, source: &[u8]) -> bool {
        !(self.generated_markers)(source).is_empty()
    }
}

pub(crate) const PYTHON: Language = Language {
    holds: |path, head| lang_python::is_python(path, head),
    base_of_any_name: true,
    project: None,
    generated_markers: lang_python::generated_markers,
    read: |source, path, among_tests| lang_python::read(source, Path::new(path), among_tests),
};

pub(crate) const RUST: Language = Language {
    holds: |path, _| path.ends_with(b".rs"),
    base_of_any_name: false,
    // Rust outside a Cargo package is still read, though it is no code under test (sources::RustChange::is_code).
    project: None,
    generated_markers: lang_rust::generated_markers,
    read: |source, _, among_tests| lang_rust::read(source, among_tests),
};

pub(crate) const GO: Language = Language {
    holds: |path, _| lang_go::is_go(path),
    base_of_any_name: false,
    project: Some(GO_MANIFEST),
    generated_markers: lang_go::generated_markers,
    read: |source, _, among_tests| lang_go::read(source, among_tests),
};

/// Every language the gate reads the source of.
pub(crate) const LANGUAGES: [&Language; 3] = [&PYTHON, &RUST, &GO];

/// The lines, from 1, of `source`, the bytes of the file at `path` from the tree's top level, that hold the
/// generated-file marker ([`Language::generated_markers`]) of any language that holds the file, as
/// sources::Sources::generated asks each of them: a `.rs` file with a python `#!` line is Python's and Rust's both.
/// None for a file no language holds.
pub(crate) fn generated_markers(path: &OsStr, source: &[u8]) -> BTreeSet<u32> {
    let held = LANGUAGES.into_iter().filter(|language| language.holds_bytes(path, source));
    held.flat_map(|language| (language.generated_markers)(source)).collect()
}

/// Whether the file at `path`, from `root`, a tree's top, holds the source of a language the gate reads, by its name
/// or, where the working tree has a regular file there, its first line ([`Language::holds_file`]), in one of the
/// language's projects or not.
pub(crate) fn names_source(root: &Path, path: &OsStr) -> bool {
    LANGUAGES.iter().any(|language| language.holds_file(root, path))
}

/// The first [`FIRST_LINE_BYTES`] bytes of the file at `full`, none for one that is not a regular file or cannot be
/// read: opening a FIFO, or a symlink to one, would block (sources::Sources).
fn head(full: &Path) -> Vec<u8> {
    let mut head = vec![];
    let first = |file: std::fs::File| file.take(FIRST_LINE_BYTES as u64).read_to_end(&mut head);
    let read = regular_file(full).then(|| std::fs::File::open(full).and_then(first));
    if matches!(read, Some(Ok(_))) {
        head
    } else {
        vec![]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_is_marked_generated_by_a_comment_opening_with_at_generated_in_its_first_five_lines() {
        let python = [
            ("# @generated by protoc\n", true),
            ("#!/usr/bin/env python3\n#\n#  @generated\n", true),
            ("x = 1  # @generated\n", true),
            ("N = 10 // 3  # @generated\n", true),
            ("URL = \"http://x\"  # @generated\n", true),
            ("\n\n\n\n# @generated SignedSource<<0123>>\n", true),
            ("#!/usr/bin/env python3\n\n\n\n\"\"\"@generated\"\"\"\n", false),
            ("x@ @generated", false),
            ("# (@generated)\n", false),
            ("# see http://@generated\n", false),
            ("#! @generated\n", false),
            ("x = \"#\"  # @generated\n", true),
            ("// @generated\n", false),
            ("\n\n\n\n\n# @generated\n", false),
            ("# @generated_by x\n", false),
            ("# x@generated.dev\n", false),
            ("# @Generated\n", false),
            ("\"\"\"\n# @generated\n\"\"\"\n", false),
            ("x = \"# @generated\"\n", false),
            ("# @generated by x\ndef broken(:\n", true),
            ("# @generated by x\nname = '\u{e9}'\n", true),
            ("", false),
        ];
        let rust = [
            ("// @generated\n", true),
            ("//! @generated by a tool\n", true),
            ("/// @generated\n", true),
            ("// This file is @generated by prost-build.\r\n", true),
            ("#![allow(clippy::all)] // @generated\n", true),
            ("//! Detects files tagged @generated by codegen tools.\n", false),
            ("//! # @generated files\n", false),
            ("/// # @generated\n", false),
            ("# @generated\n", false),
            ("//// @generated\n", false),
            ("const X: &str = \"//\"; // @generated\n", true),
            ("const X: &str = \"// @generated\";\n", false),
            ("const X: &str = r#\"\n// @generated\n\"#;\n", false),
            ("/* // @generated */\n", false),
            ("// @generated\nfn broken( {\n", true),
        ];
        for (language, cases) in [(&PYTHON, &python[..]), (&RUST, &rust[..])] {
            for &(source, generated) in cases {
                assert_eq!(language.generated(source.as_bytes()), generated, "{source:?}");
            }
        }
        // A file in an encoding other than UTF-8 is marked as any other.
        assert!(PYTHON.generated(b"# -*- coding: latin-1 -*-\n# @generated\nname = '\xe9'\n"));
    }
}
