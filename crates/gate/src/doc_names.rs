//! The doc-names check: the names of code in docs that the change left naming nothing, as a doc comment naming a
//! method the change removed. doc-references (doc_references.rs) does the same for the names of files.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use checks::ChangedFile;
use model::{Definition, Doc, NameParts};
use pulldown_cmark::{Event, Options, Parser};

use crate::languages::{Language, GO, PYTHON, RUST};
use crate::paths::regular_file;
use crate::report::Finding;
use crate::sources::Sources;
use crate::text::shown_path;
use crate::Unjudged;

/// Each name in a doc of the working tree that named a function, a method or a type the change removed or renamed:
/// a warning of check `doc-names` at the name's line, for the change's author to answer, naming what may be its new
/// name.
///
/// The docs are the doc comments and docstrings of the tree's Python, Rust and Go source (lang_python::doc_comments,
/// lang_rust::doc_comments, lang_go::doc_comments) and its Markdown files, as doc-references takes them, all but those
/// `doc-references.exempt` matches; a name in one is an inline code span of two or more parts joined by `::` or `.`,
/// a `()` after it and a `crate`, `self` or `super` before it aside, as `Change::new` or `report.markdown()`. A bare
/// name, as `new`, is none, and neither is one outside a code span or in a code block.
///
/// A name names a definition (model::Definition) when its parts are the last parts of the definition's name. It is
/// reported when it names a definition one of the change's source files held at the base and none of the working
/// tree's source files, whatever it says now. A name a tree file binds by a re-export, as `pub use render::markdown`
/// or Python's `from .render import *` (lang_rust::re_exports, lang_python::re_exports), keeps it alive as a
/// definition does, so that a function moved and re-exported at its old path is not reported. Its new name may be
/// that of the one definition of the change's files in the working tree whose name the base held in none of them and
/// whose body is the same, when the change removed no other definition with that body: two small definitions, as two
/// empty classes or two whose body is only a docstring, can share one. A file that cannot be read as its language
/// defines nothing and holds no doc; one a tool generated holds no doc either, but what it defines and re-exports
/// counts among the working tree's.
///
/// Errs when a file of the working tree cannot be read.
pub fn doc_names(sources: &Sources) -> Result<Vec<Finding>, Unjudged> {
    let (at_base, now) = changed_definitions(sources)?;
    let base_names: HashSet<&[String]> = at_base.iter().map(|d| d.name.as_slice()).collect();
    let now_names: HashSet<&[String]> = now.iter().map(|d| d.name.as_slice()).collect();
    let gone: Vec<&Definition> = at_base.iter().filter(|d| !now_names.contains(d.name.as_slice())).collect();
    if gone.is_empty() {
        return Ok(vec![]);
    }
    let removed = names_of(&gone);
    let added: Vec<&Definition> = now.iter().filter(|d| !base_names.contains(d.name.as_slice())).collect();
    let (defined, docs) = tree_names_and_docs(sources)?;
    let mut out = vec![];
    let mut seen = HashSet::new();
    for (path, doc) in &docs {
        for (line, written) in code_spans(doc) {
            let Some((parts, joint)) = code_name(&written) else { continue };
            let Some(old) = removed.get(parts.as_slice()).filter(|_| !defined.contains(&parts)) else { continue };
            if seen.insert((path, line, parts.clone())) {
                let last_parts = |d: &Definition| d.name[d.name.len().saturating_sub(parts.len())..].join(joint);
                let new_name = renamed(old, &gone, &added).map(last_parts);
                out.push(finding(path, line, &written, new_name));
            }
        }
    }
    out.sort_by(|a, b| (&a.path, a.line).cmp(&(&b.path, b.line)));
    Ok(out)
}

/// Every name a definition of `defined` answers to ([`answers_to`]), with the first definition that answers to it.
fn names_of<'d>(defined: &[&'d Definition]) -> HashMap<&'d [String], &'d Definition> {
    let mut out = HashMap::new();
    for &definition in defined {
        for name in answers_to(&definition.name) {
            out.entry(name).or_insert(definition);
        }
    }
    out
}

/// One language as the check reads it: the change's files of it, and its front end's readers of a file.
struct Front<'s> {
    language: &'static Language,
    files: &'s [ChangedFile],
    /// The definitions of the file at a path, from the tree's top, given its bytes.
    definitions: fn(&Path, &[u8]) -> Vec<Definition>,
    /// The qualified names the modules of a tree, given every file of the language as (path from the tree's top, its
    /// bytes), bind by re-exports, which keep a name alive as a definition does.
    re_exports: ReadReExports,
    /// The doc comments of a file, given its bytes.
    doc_comments: fn(&[u8]) -> Vec<Doc>,
}

/// A front end's reader of the re-exports of a tree's files.
type ReadReExports = fn(&[(OsString, Vec<u8>)]) -> BTreeSet<NameParts>;

/// Each language of `sources`' change as the check reads it. Go has no re-exports.
fn fronts<'s>(sources: &'s Sources) -> [Front<'s>; 3] {
    [
        Front {
            language: &PYTHON,
            files: &sources.python.files,
            definitions: lang_python::definitions,
            re_exports: lang_python::re_exports,
            doc_comments: lang_python::doc_comments,
        },
        Front {
            language: &RUST,
            files: &sources.rust.files,
            definitions: lang_rust::definitions,
            re_exports: lang_rust::re_exports,
            doc_comments: lang_rust::doc_comments,
        },
        Front {
            language: &GO,
            files: &sources.go.files,
            definitions: |_, source| lang_go::definitions(source),
            re_exports: |_| BTreeSet::new(),
            doc_comments: lang_go::doc_comments,
        },
    ]
}

/// The definitions of the source files of `sources`' change, (at the base, in the working tree). Errs when a file of
/// the working tree cannot be read.
fn changed_definitions(sources: &Sources) -> Result<(Vec<Definition>, Vec<Definition>), Unjudged> {
    let (mut at_base, mut now) = (vec![], vec![]);
    for Front { files, definitions, .. } in fronts(sources) {
        for before in files.iter().filter_map(|f| f.before.as_ref()) {
            at_base.extend(definitions(Path::new(&before.path), sources.at_base(&before.path).unwrap_or_default()));
        }
        for after in files.iter().filter_map(|f| f.after.as_ref()) {
            now.extend(definitions(Path::new(&after.path), &read(sources, &after.path)?));
        }
    }
    Ok((at_base, now))
}

/// Every name the definitions and re-exports of the working tree's source files answer to ([`answers_to`]), generated
/// files' included, and the docs of the tree, each with its file's path, as [`doc_names`] takes them. Errs when a file
/// of the working tree cannot be read.
fn tree_names_and_docs(sources: &Sources) -> Result<(HashSet<Vec<String>>, Docs), Unjudged> {
    let change = sources.change;
    let exempt = |path: &OsStr| change.settings.doc_references_exempt.matches(path);
    let mut defined = HashSet::new();
    let mut docs = vec![];
    for Front { language, definitions, re_exports, doc_comments, .. } in fronts(sources) {
        let files = sources.tree_sources(language, |_| true)?;
        for name in re_exports(&files) {
            defined.extend(answers_to(&name).map(<[String]>::to_vec));
        }
        for (path, bytes) in files {
            for definition in definitions(Path::new(&path), &bytes) {
                defined.extend(answers_to(&definition.name).map(<[String]>::to_vec));
            }
            if !exempt(&path) && !language.generated(&bytes) {
                docs.extend(doc_comments(&bytes).into_iter().map(|doc| (path.clone(), doc)));
            }
        }
    }
    let markdown = change.judged.iter().filter(|p| p.as_bytes().ends_with(b".md") && !exempt(p));
    for path in markdown.filter(|p| regular_file(&change.root.join(p))) {
        let text = String::from_utf8_lossy(&read(sources, path)?).into_owned();
        docs.push((path.clone(), Doc { line: 1, text }));
    }
    Ok((defined, docs))
}

/// The finding on the name `written` at `line` of the file at `path`, of code the change removed, with `new_name`,
/// written as the doc writes names, what may be its new name.
fn finding(path: &OsString, line: u32, written: &str, new_name: Option<String>) -> Finding {
    let renamed = match new_name {
        Some(new_name) => format!("; `{new_name}`, which it added with the same code, may be its new name"),
        None => String::new(),
    };
    let message = format!(
        "`{written}` names code the change removed{renamed}. No function, method or type of the working tree is named \
         `{written}` now, so the doc may no longer tell its reader the truth."
    );
    let (path, line) = (Some(path.clone()), Some(line));
    Finding { path, line, severity: "warning".into(), rule: "doc-names".into(), message }
}

/// Docs, each with the path of its file from the tree's top.
type Docs = Vec<(OsString, Doc)>;

/// The bytes of the working tree's file at `path`, from the tree's top; errs when it cannot be read.
fn read(sources: &Sources, path: &OsStr) -> Result<Vec<u8>, Unjudged> {
    let full = sources.change.root.join(path);
    std::fs::read(full).map_err(|e| Unjudged(format!("cannot read {}: {e}", shown_path(path))))
}

/// The names a doc can call the definition named `name` by: each run of its last parts, of two or more.
fn answers_to(name: &[String]) -> impl Iterator<Item = &[String]> {
    (0..name.len().saturating_sub(1)).map(move |i| &name[i..])
}

/// The definition among `added` that may be `old`'s new name, as [`doc_names`] tells it, `gone` being every
/// definition the change removed, `old` among them; None for none.
fn renamed<'d>(old: &Definition, gone: &[&Definition], added: &[&'d Definition]) -> Option<&'d Definition> {
    let mut alike = added.iter().copied().filter(|d| d.body == old.body);
    let only_one_gone = gone.iter().filter(|d| d.body == old.body).count() == 1;
    match (alike.next(), alike.next()) {
        (Some(new), None) if only_one_gone => Some(new),
        _ => None,
    }
}

/// Each inline code span of `doc`'s Markdown, with the file's line it opens on, in the order they are written.
fn code_spans(doc: &Doc) -> Vec<(u32, String)> {
    let line_starts: Vec<usize> = doc.text.match_indices('\n').map(|(i, _)| i + 1).collect();
    let line_of = |offset: usize| {
        let n = u32::try_from(line_starts.partition_point(|&s| s <= offset)).unwrap_or(u32::MAX);
        doc.line.saturating_add(n)
    };
    let events = Parser::new_ext(&doc.text, Options::empty()).into_offset_iter();
    events
        .filter_map(|(event, span)| match event {
            Event::Code(code) => Some((line_of(span.start), code.to_string())),
            _ => None,
        })
        .collect()
}

/// The parts of the name of code a code span `written` holds, as [`doc_names`] defines it, with the joint between
/// them, `::` or `.`; None where it holds no such name.
fn code_name(written: &str) -> Option<(Vec<String>, &'static str)> {
    let written = written.trim();
    let written = written.strip_suffix("()").unwrap_or(written);
    let joint = if written.contains("::") { "::" } else { "." };
    let mut parts: Vec<&str> = written.split(joint).collect();
    while parts.len() > 1 && matches!(parts[0], "crate" | "self" | "super") {
        parts.remove(0);
    }
    let identifier = |part: &&str| {
        part.chars().next().is_some_and(|c| c.is_alphabetic() || c == '_')
            && part.chars().all(|c| c.is_alphanumeric() || c == '_')
    };
    (parts.len() >= 2 && parts.iter().all(identifier)).then(|| (parts.into_iter().map(String::from).collect(), joint))
}
