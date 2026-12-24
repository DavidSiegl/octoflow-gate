//! The `run:` scripts of a GitHub workflow, as its YAML decodes them: what actionlint gives shellcheck.

use std::collections::{HashMap, VecDeque};
use std::ops::RangeInclusive;
use std::rc::Rc;

use granit_parser::{options, Event, Parser, ScalarStyle, Span};

/// The script one `run:` of a workflow gives.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunScript {
    /// The line of the `run:` key, from 1.
    pub line: u32,
    /// The script's lines, its escapes decoded and its folded lines joined.
    pub lines: Rc<[ScriptLine]>,
}

/// A line of a script, as YAML decodes it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScriptLine {
    pub text: String,
    /// The first to the last line of the file, from 1, that writes a character of it other than whitespace: where
    /// `run:` names an alias, of the text it stands for. For a line of whitespace alone, a line of its script.
    pub written: RangeInclusive<u32>,
}

/// The script of each `run` key in `workflow`, a workflow file's text, in the file's order; None when it does not parse
/// as YAML. Every mapping's `run` whose value is a scalar counts, whether or not GitHub would run it. Only the first
/// document of the file is read, as actionlint and GitHub read no other, so whatever follows it cannot keep its
/// scripts from being read.
pub fn run_scripts(workflow: &str) -> Option<Vec<RunScript>> {
    // As libyaml reads these, from which actionlint's parser is ported.
    let as_libyaml = options! { bom_inside_document_as_content: true, block_scalar_indent_at_least_one: true };
    let source = Source::new(workflow);
    let mut scripts = vec![];
    let mut scalars: HashMap<usize, Scalar> = HashMap::new();
    let mut open: Vec<Collection> = vec![];
    for event in Parser::new_from_str_with_options(workflow, as_libyaml) {
        let (event, span) = event.ok()?;
        // The node the event completes; an alias stands for its anchor's scalar, or for a collection, None as any is.
        let node = match event {
            Event::Scalar { value: decoded, anchor_id, style, .. } => {
                // Only a key, or what may be a script, now or through an alias, is looked at.
                let is_script = matches!(open.last(), Some(Collection::Mapping(Next::ValueOfRun(_))));
                let lines =
                    if is_script || anchor_id != 0 { source.script_lines(&decoded, style, &span)? } else { [].into() };
                let scalar = Scalar { is_run: decoded == "run", lines };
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
            (Next::Key, Some(key)) if key.is_run => Next::ValueOfRun(source.line_at(span.start.byte_offset()?)?),
            (Next::Key, _) => Next::Value,
            (Next::ValueOfRun(line), Some(Scalar { lines, .. })) => {
                scripts.push(RunScript { line: *line, lines });
                Next::Key
            }
            (Next::ValueOfRun(_) | Next::Value, _) => Next::Key,
        };
    }
    Some(scripts)
}

/// A scalar, as a key or a script.
#[derive(Clone)]
struct Scalar {
    /// Whether it is the word `run`.
    is_run: bool,
    /// Its lines; none for one that is no script and has no anchor.
    lines: Rc<[ScriptLine]>,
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

/// A workflow's text, its lines numbered as git numbers them, at `\n` alone, where YAML also ends one at a lone `\r`.
struct Source<'w> {
    text: &'w str,
    /// The byte each line starts at.
    starts: Vec<usize>,
}

impl<'w> Source<'w> {
    fn new(text: &'w str) -> Source<'w> {
        Source { text, starts: std::iter::once(0).chain(text.match_indices('\n').map(|(at, _)| at + 1)).collect() }
    }

    /// The line, from 1, that holds the byte at `offset`. None past `u32::MAX` lines.
    fn line_at(&self, offset: usize) -> Option<u32> {
        u32::try_from(self.starts.partition_point(|&start| start <= offset)).ok()
    }

    /// The lines of the scalar YAML decodes to `value`, written in `style` at `span`. None past `u32::MAX` lines.
    ///
    /// Folding and escapes change only whitespace between the characters, so the scalar's other characters come from
    /// the file's in order, and counting them on each line of the file says which line writes which.
    fn script_lines(&self, value: &str, style: ScalarStyle, span: &Span) -> Option<Rc<[ScriptLine]>> {
        let (start, end) = (span.start.byte_offset()?, span.end.byte_offset()?);
        let first = self.line_at(start)?;
        let quote = match style {
            ScalarStyle::SingleQuoted { .. } => Some('\''),
            ScalarStyle::DoubleQuoted { .. } => Some('"'),
            _ => None,
        };
        let written = self.text.get(start..end)?;
        let written = quote.and_then(|q| written.strip_prefix(q)?.strip_suffix(q)).unwrap_or(written);
        // (line, how many characters it writes that no line of the script has taken yet), in order.
        let mut left: VecDeque<(u32, usize)> = (first..)
            .zip(written.split('\n'))
            .map(|(n, line)| (n, quote.map_or_else(|| solid(line), |q| solid_quoted(line, q))))
            .filter(|(_, count)| *count > 0)
            .collect();
        let last = left.back().map_or(first, |(n, _)| *n);
        let lines = value.split('\n').map(|text| {
            let mut wanted = solid(text);
            let from = left.front().map_or(last, |(n, _)| *n);
            let mut to = from;
            while wanted > 0 {
                let Some((n, count)) = left.front_mut() else { break };
                to = *n;
                let taken = wanted.min(*count);
                wanted -= taken;
                *count -= taken;
                if *count == 0 {
                    left.pop_front();
                }
            }
            ScriptLine { text: text.to_string(), written: from..=to }
        });
        Some(lines.collect())
    }
}

/// How many characters of `text` are not whitespace.
fn solid(text: &str) -> usize {
    text.chars().filter(|c| !c.is_whitespace()).count()
}

/// How many characters other than whitespace `line`, a line of the file within a scalar quoted by `quote`, writes,
/// each escape counted as what it stands for.
fn solid_quoted(line: &str, quote: char) -> usize {
    let line = line.trim_end_matches('\r');
    // A `\` that escapes the line's end would escape the quote put there.
    let escapes_end = quote == '"' && (line.len() - line.trim_end_matches('\\').len()) % 2 == 1;
    let line = if escapes_end { &line[..line.len() - 1] } else { line };
    let alone = format!("{quote}{line}{quote}");
    let decoded = Parser::new_from_str(&alone).find_map(|event| match event {
        Ok((Event::Scalar { value, .. }, _)) => Some(solid(&value)),
        _ => None,
    });
    decoded.unwrap_or_else(|| solid(line))
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    /// How a style of scalar opens and closes, and what its lines may hold before a word.
    const STYLES: [(&str, &str, [&str; 6]); 5] = [
        ("|\n", "\n", ["", "# ", "\\n", "'", "\u{e9}  ", "\u{a0}"]),
        (">\n", "\n", ["", "# ", "\\n", "'", "\u{e9}  ", "\u{a0}"]),
        ("", "\n", ["", "a#", "\\n", "a'", "\u{e9}  ", "a\u{a0}"]),
        ("'", "'\n", ["", "# ", "\\n", "''", "\u{e9}  ", "''''"]),
        ("\"", "\"\n", ["", "# ", r"\n", r"\\", r#"\""#, r"\x41\u0020\t\_\ud83d\ude00"]),
    ];

    proptest! {
        /// Each line of the file writes a word of its own, so a line of the script holds the words of just those lines
        /// that it says write it.
        #[test]
        fn a_script_s_line_names_the_lines_whose_words_it_holds(
            (open, close, starts) in proptest::sample::select(&STYLES[..]),
            file in proptest::collection::vec((0..6usize, 1..4usize, any::<bool>()), 1..8),
        ) {
            let mut workflow = format!("- run: {open}");
            let mut words = vec![];
            for (k, (start, ends, escaped)) in file.iter().enumerate() {
                words.push((workflow.matches('\n').count() as u32 + 1, format!("w{k}w")));
                workflow += &format!("    {}w{k}w", starts[*start]);
                if k + 1 < file.len() {
                    workflow += if *escaped && open == "\"" { "\\" } else { "" };
                    workflow += &"\n".repeat(*ends);
                }
            }
            workflow += close;
            workflow += "- x: 1\n";
            let scripts = run_scripts(&workflow).unwrap_or_else(|| panic!("not read: {workflow:?}"));
            for line in scripts[0].lines.iter().filter(|line| line.text.contains('w')) {
                for (n, word) in &words {
                    prop_assert_eq!(line.text.contains(word), line.written.contains(n), "{:?} {:?}", workflow, line);
                }
            }
        }
    }

    /// (line, the lines from the first to the last that write it, text) of each script of `workflow`.
    fn read(workflow: &str) -> Vec<(u32, RangeInclusive<u32>, String)> {
        let scripts = run_scripts(workflow).unwrap_or_else(|| panic!("not read: {workflow:?}"));
        let text = |s: &RunScript| s.lines.iter().map(|line| line.text.as_str()).collect::<Vec<_>>().join("\n");
        let written = |s: &RunScript| *s.lines[0].written.start()..=*s.lines[s.lines.len() - 1].written.end();
        scripts.iter().map(|s| (s.line, written(s), text(s))).collect()
    }

    #[test]
    fn each_line_of_a_script_names_the_lines_of_the_file_that_write_it() {
        for (workflow, written) in [
            ("run: |\n  a\n\n  b c\n# d\nx: 1\n", vec![("a", 2..=2), ("b c", 4..=4)]),
            (
                "run: >\n  a\n  b\n\n  c\n    d\n  e\n  f\n",
                vec![("a b", 2..=3), ("c", 5..=5), ("  d", 6..=6), ("e f", 7..=8)],
            ),
            ("run: a\n  b\n\n  c # d\n", vec![("a b", 1..=2), ("c", 4..=4)]),
            ("run: 'it''s\n  b''\n\n  c'\n", vec![("it's b'", 1..=2), ("c", 4..=4)]),
            (
                "run: \"a\\x62\\n\\\n  \\\"c\\\\\n  d\\u0020\\t\\ne\\\n  \\ud83d\\ude00f\\ng\"\n",
                vec![("ab", 1..=1), ("\"c\\ d \t", 2..=3), ("e\u{1f600}f", 3..=4), ("g", 4..=4)],
            ),
            ("# x\r# y\nrun: |\r\n  a\r\n  b\r\n", vec![("a", 3..=3), ("b", 4..=4)]),
        ] {
            let scripts = run_scripts(workflow).unwrap_or_else(|| panic!("not read: {workflow:?}"));
            let lines = scripts[0].lines.iter().filter(|line| !line.text.trim().is_empty());
            let found: Vec<(&str, RangeInclusive<u32>)> = lines.map(|l| (l.text.as_str(), l.written.clone())).collect();
            assert_eq!(found, written, "{workflow:?}");
        }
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
