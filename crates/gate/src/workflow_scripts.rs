//! The `run:` scripts of a GitHub workflow, as its YAML decodes them: what actionlint gives shellcheck.

use std::collections::HashMap;
use std::ops::RangeInclusive;
use std::rc::Rc;

use granit_parser::{options, Event, Parser, Span};

/// The script one `run:` of a workflow gives.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunScript {
    /// The line of the `run:` key, from 1.
    pub line: u32,
    /// The lines of the file, from 1, that the script's text is written on, without the `|` or `>` that opens a block:
    /// where `run:` names an alias, those of the text it stands for.
    pub written: RangeInclusive<u32>,
    /// The script, its escapes decoded and its folded lines joined.
    pub text: Rc<str>,
}

/// The script of each `run` key in `workflow`, a workflow file's text, in the file's order; None when it does not parse
/// as YAML. Every mapping's `run` whose value is a scalar counts, whether or not GitHub would run it. Only the first
/// document of the file is read, as actionlint and GitHub read no other, so whatever follows it cannot keep its
/// scripts from being read.
pub fn run_scripts(workflow: &str) -> Option<Vec<RunScript>> {
    // As libyaml reads these, from which actionlint's parser is ported.
    let as_libyaml = options! { bom_inside_document_as_content: true, block_scalar_indent_at_least_one: true };
    let mut scripts = vec![];
    let mut scalars: HashMap<usize, Scalar> = HashMap::new();
    let mut open: Vec<Collection> = vec![];
    for event in Parser::new_from_str_with_options(workflow, as_libyaml) {
        let (event, span) = event.ok()?;
        // The node the event completes; an alias stands for its anchor's scalar, or for a collection, None as any is.
        let node = match event {
            Event::Scalar { value, anchor_id, .. } => {
                let scalar = Scalar { text: value.into(), written: lines_of(&span, workflow)? };
                if anchor_id != 0 {
                    scalars.insert(anchor_id, scalar.clone());
                }
                Some(scalar)
            }
            Event::Alias { anchor_id, .. } => scalars.get(&anchor_id).cloned(),
            Event::SequenceStart { .. } => {
                open.push(Collection::Sequence);
                continue;
            }
            Event::MappingStart { .. } => {
                open.push(Collection::Mapping(Next::Key));
                continue;
            }
            Event::SequenceEnd { .. } | Event::MappingEnd { .. } => {
                open.pop();
                None
            }
            Event::DocumentEnd { .. } => break,
            _ => continue,
        };
        let Some(Collection::Mapping(next)) = open.last_mut() else { continue };
        *next = match (&*next, node) {
            (Next::Key, Some(key)) if &*key.text == "run" => Next::ValueOfRun(*lines_of(&span, workflow)?.start()),
            (Next::Key, _) => Next::Value,
            (Next::ValueOfRun(line), Some(Scalar { text, written })) => {
                scripts.push(RunScript { line: *line, written, text });
                Next::Key
            }
            (Next::ValueOfRun(_) | Next::Value, _) => Next::Key,
        };
    }
    Some(scripts)
}

/// A scalar as YAML decodes it, and the lines it is written on.
#[derive(Clone)]
struct Scalar {
    text: Rc<str>,
    written: RangeInclusive<u32>,
}

/// A collection whose end the parser has not reached.
enum Collection {
    Sequence,
    Mapping(Next),
}

/// What the next node of a mapping is.
enum Next {
    Key,
    /// The value of a `run` key on this line.
    ValueOfRun(u32),
    /// Another key's value.
    Value,
}

/// The lines of `workflow` that `span` covers, from 1. A block scalar's span ends where the next node starts, on a line
/// that is none of its own, so a last line the span takes only indentation of is left out. None past `u32::MAX` lines.
fn lines_of(span: &Span, workflow: &str) -> Option<RangeInclusive<u32>> {
    let (first, last) = (span.start.line(), span.end.line());
    let ends_on = workflow[..span.end.byte_offset()?].rsplit('\n').next()?;
    let last = if ends_on.trim().is_empty() { last - 1 } else { last };
    Some(u32::try_from(first).ok()?..=u32::try_from(last.max(first)).ok()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// (line, written, text) of each script of `workflow`.
    fn read(workflow: &str) -> Vec<(u32, RangeInclusive<u32>, String)> {
        let scripts = run_scripts(workflow).unwrap_or_else(|| panic!("not read: {workflow:?}"));
        scripts.into_iter().map(|s| (s.line, s.written, s.text.to_string())).collect()
    }

    #[test]
    fn a_script_is_read_in_every_style_yaml_writes_it() {
        for (workflow, line, written, text) in [
            ("- run: echo a # b\n", 1, 1..=1, "echo a"),
            ("- run: \"a\\n# dis\\x61ble\"\n", 1, 1..=1, "a\n# disable"),
            ("- run: 'it''s\n\n    b'\n", 1, 1..=3, "it's\nb"),
            ("- name: x\n  run: >\n    a\n    b\n\n    c\n  env: {}\n", 2, 3..=6, "a b\nc\n"),
            ("- run: |\n    a\n\n    b\n- x: 1\n", 1, 2..=4, "a\n\nb\n"),
            ("- run: |2-\n      a\n    b", 1, 2..=3, "  a\nb"),
            ("- \"r\\x75n\":\n    a\n    b\n", 1, 2..=3, "a b"),
            ("- {name: a, run: b}\n", 1, 1..=1, "b"),
            ("- ? run\n  : b\n", 1, 2..=2, "b"),
            ("- run: \"a\nb\"\n", 1, 1..=2, "a b"),
        ] {
            assert_eq!(read(workflow), [(line, written, text.to_string())], "{workflow:?}");
        }
    }

    #[test]
    fn an_alias_gives_the_script_its_anchor_holds() {
        assert_eq!(
            read("- name: &s |\n    a\n- run: *s\n- run: &t b\n- run: *t\n"),
            [(3, 2..=2, "a\n".into()), (4, 4..=4, "b".into()), (5, 4..=4, "b".into())]
        );
    }

    #[test]
    fn a_run_that_is_no_scalar_or_no_key_gives_no_script() {
        assert_eq!(read("defaults:\n  run:\n    shell: bash\nname: run\nx: [run, a]\nrun: [a]\nrun2: b\n"), []);
    }

    #[test]
    fn only_the_first_document_is_read_and_must_parse() {
        assert_eq!(read("run: a\n---\nrun: [\n"), [(1, 1..=1, "a".into())]);
        assert_eq!(run_scripts("run: a\nb: [\n"), None);
    }
}
