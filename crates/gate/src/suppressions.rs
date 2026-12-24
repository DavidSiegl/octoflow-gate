//! What the quality file tells a reviewer about the change's lines themselves, read from the working tree: the
//! suppressions it adds or brings into effect, and the line ends a linter reads that git does not.

use std::collections::{BTreeSet, HashMap};
use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::Path;
use std::sync::LazyLock;

use regex::Regex;

use crate::diff::ChangedLines;
use crate::languages::generated_markers;
use crate::linters::Linter;
use crate::sources::Before;
use crate::workflow_scripts::{run_scripts, RunScript, ScriptLine};
use crate::Unjudged;

/// How one kind of file silences something the gate runs, a linter or a coverage or mutation tool, which the quality
/// file lists for the reviewer: shell scripts and workflows, whose run scripts actionlint has shellcheck read,
/// Markdown, Rust and Go. Python is told and read its own way ([`python_suppressions`]), ahead of these.
struct Syntax {
    /// Whether the file at `path`, from the tree's top level, is of this kind.
    holds: fn(path: &[u8]) -> bool,
    /// Matches, anywhere in a line, a line that silences something.
    pattern: &'static str,
}

/// What silences gitleaks on a line of any file, wherever on the line it stands, in a string too (gitleaks 8.30.1's
/// `detect.go`). It is a suppression beside those of the file's kind.
const GITLEAKS_ALLOW: &[u8] = b"gitleaks:allow";

/// Matches a Python comment that silences ruff, mypy, coverage.py, mutmut or ruff's formatter (`# fmt: off`, `# fmt:
/// skip`, and `# yapf: disable`, which ruff reads as `# fmt: off`), in each spelling the tool takes: ruff `noqa` in any
/// case, coverage.py its pragmas in capitals too, with or without the colon (coverage 7.14's `DEFAULT_EXCLUDE` and
/// `DEFAULT_PARTIAL`).
const PYTHON_SUPPRESSION: &str = concat!(
    r"#.*\b(?:(?i:noqa)|type:\s*ignore|(?:pragma|PRAGMA)[:\s]?\s*(?:no|NO)\s*(?:cover|COVER|branch|BRANCH)",
    r"|pragma:\s*no\s*mutate|fmt:\s*(?:off|skip)|yapf:\s*disable)\b"
);

/// Matches a line with a comment for shellcheck whose `disable=` may follow other directives, as in `shell=sh
/// disable=SC2086`. What stands between is not read: shellcheck takes more there than its manual says, as
/// `shell="sh"disable=SC2086`.
const SHELLCHECK_DISABLE: &str = r"#.*\bshellcheck\b.*\bdisable\s*=";

/// The kinds of file, the first that holds a file deciding; a file of none holds only [`GITLEAKS_ALLOW`].
static SYNTAXES: [Syntax; 4] = [
    Syntax { holds: |path| path.ends_with(b".sh") || is_workflow(path), pattern: SHELLCHECK_DISABLE },
    // pymarkdown's pragma, an HTML comment from the line's first column to its end (pymarkdownlnt 0.9.41's
    // PragmaToken.look_for_pragmas).
    Syntax { holds: |path| path.ends_with(b".md"), pattern: r"(?i)^<!---?\s*pyml\s+disable.*-->\s*$" },
    // An attribute for clippy and rustc: an allow or expect inside one attribute's brackets, also inside a cfg_attr,
    // as in `#![cfg_attr(test, allow(...))]`, or alone on a line, as rustfmt wraps a long cfg_attr's; and
    // cargo-mutants' own `#[mutants::skip]`, which keeps a function from being mutated, and rustfmt's
    // `#[rustfmt::skip]`, which keeps an item from being formatted, with its older spelling `rustfmt_skip`, which
    // rustfmt 1.x still takes, as in `#[cfg_attr(rustfmt, rustfmt_skip)]`; each also inside a cfg_attr, wrapped or not.
    Syntax {
        holds: |path| path.ends_with(b".rs"),
        pattern: concat!(
            r"#!?\[[^\]]*\b(?:allow|expect)\s*\(|^\s*(?:allow|expect)\s*\(",
            r"|#!?\[[^\]]*\b(?:mutants::skip|rustfmt::skip|rustfmt_skip)\b",
            r"|^\s*(?:mutants::skip|rustfmt::skip|rustfmt_skip)\b"
        ),
    },
    // A directive for golangci-lint, `//nolint` or `//nolint:linter,...`, and `// nolint`, which its 1.x releases also
    // took; one for staticcheck, `//lint:ignore` or `//lint:file-ignore`; and a line that has staticcheck, as
    // golangci-lint 2.15.0 runs it, take the file for a generated one and report nothing on it, wherever the line
    // stands, below the `package` clause and in a raw string too: the generated-code header
    // (https://go.dev/s/generatedcode), also with nothing between its two halves, and the one older cgo releases wrote.
    // The gate itself reads only a header that marks the file (lang_go::generated_markers).
    Syntax {
        holds: |path| path.ends_with(b".go"),
        pattern: concat!(
            r"//\s*nolint\b|//lint:(?:file-)?ignore\b",
            r"|^// Code generated (?:.* )?DO NOT EDIT\.\r?$|^// Created by cgo - DO NOT EDIT\r?$"
        ),
    },
];

/// Whether the file at `path`, from the tree's top level, is a workflow, whose run scripts actionlint has shellcheck
/// read.
fn is_workflow(path: &[u8]) -> bool {
    path.starts_with(b".github/workflows/") && (path.ends_with(b".yml") || path.ends_with(b".yaml"))
}

/// The (path, line, text) of each line of `candidates`, in the working tree at `root`, that silences something the gate
/// runs, in path and line order, the text stripped and cut to 160 characters, or only `gitleaks:allow` for a line that
/// holds [`GITLEAKS_ALLOW`], which may hold a secret. `candidates` is what Sources::added_or_brought_into_effect gives,
/// not the added lines alone (Change::changed), which lack a marker of the base that the change makes count. A file's
/// suppressions are those of its kind: Python's ([`python_suppressions`]) for a `.py` file or a script whose `#!` line
/// names python, whatever else its name says, and otherwise those of the first of [`SYNTAXES`] that holds it; in a file
/// of Python, Rust or Go, also a line that holds its language's generated-file marker (languages::generated_markers),
/// which takes the whole file out of the linters but gitleaks, the parser checks and coverage, so that a hand-written
/// file that gains one is seen; in every file, also a line that holds [`GITLEAKS_ALLOW`].
///
/// A workflow's are those of its `run:` scripts as YAML decodes them, which the change can bring about without adding
/// a line, each at the line of its `run:` ([`script_suppressions`]) and, where YAML joins it from several lines of the
/// file, shown as its [`directive`] alone; one that does not parse as YAML is read line by line, as a shell script.
/// `before` gives the base's side of the file now at a path, None where it had none.
///
/// Errs when a file with a line in `candidates`, or a workflow the change edits, cannot be read.
pub fn added_suppressions<'b>(
    root: &Path,
    candidates: &ChangedLines,
    before: &dyn Fn(&OsStr) -> Option<Before<'b>>,
) -> Result<Vec<(OsString, u32, String)>, Unjudged> {
    let mut out = vec![];
    for (path, numbers, lines) in files_to_search(root, candidates)? {
        let text = |n: u32| lines.get(n as usize - 1).map(|l| String::from_utf8_lossy(l)).unwrap_or_default();
        let source = lines.join(&b'\n');
        let scripts = if is_workflow(path.as_bytes()) { scripts_of(&source) } else { None };
        let mut suppressing = match scripts {
            Some(_) => BTreeSet::new(),
            None => suppressing_as_its_kind(path, &lines),
        };
        suppressing.extend(generated_markers(path, &source));
        let allowing = (1..).zip(&lines).filter(|(_, line)| contains(line, GITLEAKS_ALLOW));
        let allowed: BTreeSet<u32> = allowing.map(|(n, _)| n).collect();
        suppressing.extend(&allowed);
        let given = suppressing.intersection(numbers);
        let mut found: Vec<(u32, String)> = given.map(|&n| (n, shown(&text(n), allowed.contains(&n)))).collect();
        if let Some(scripts) = scripts {
            found.extend(suppressing_in_scripts(&scripts, before(path), lines.len(), &allowed));
            // In line order, the same text at one `run:` listed once.
            found.sort();
            found.dedup();
        }
        out.extend(found.into_iter().map(|(n, text)| (path.clone(), n, text)));
    }
    Ok(out)
}

/// The numbers, from 1, of the lines of the file at `path` that suppress something in the way of the file's kind, as
/// [`added_suppressions`] tells it, a workflow's as a shell script's. `lines` is the file's lines, never none.
fn suppressing_as_its_kind(path: &OsStr, lines: &[Vec<u8>]) -> BTreeSet<u32> {
    static PATTERNS: LazyLock<Vec<Regex>> =
        LazyLock::new(|| SYNTAXES.iter().map(|s| Regex::new(s.pattern).expect("a valid regex")).collect());
    let path = path.as_bytes();
    // A workflow is actionlint's to read whatever its first line, a comment to YAML, says.
    if !is_workflow(path) && lang_python::is_python(path, || lines[0].clone()) {
        return python_suppressions(lines).into_iter().collect();
    }
    let Some(k) = SYNTAXES.iter().position(|s| (s.holds)(path)) else { return BTreeSet::new() };
    let matching = (1..).zip(lines).filter(|(_, line)| PATTERNS[k].is_match(&String::from_utf8_lossy(line)));
    matching.map(|(n, _)| n).collect()
}

/// What the quality file shows of `line`, one that suppresses something: `gitleaks:allow` alone where it `allows` with
/// that, as it may hold a secret, else its text stripped and cut to 160 characters.
fn shown(line: &str, allows: bool) -> String {
    match allows {
        true => String::from_utf8_lossy(GITLEAKS_ALLOW).into_owned(),
        false => crate::text::py_strip(line).chars().take(160).collect(),
    }
}

/// The scripts of a workflow's `run:` keys ([`run_scripts`]), `workflow` being its bytes; None when it does not parse.
fn scripts_of(workflow: &[u8]) -> Option<Vec<RunScript>> {
    run_scripts(&String::from_utf8_lossy(workflow))
}

/// (line of its `run:`, what the quality file shows of it) for each line [`script_suppressions`] gives for the same
/// `scripts`, `before` and `length`: its [`directive`] alone where YAML joins it from several lines of the file, else as
/// [`shown`], `allowed` being the numbers of the file's lines that hold [`GITLEAKS_ALLOW`].
fn suppressing_in_scripts(
    scripts: &[RunScript],
    before: Option<Before>,
    length: usize,
    allowed: &BTreeSet<u32>,
) -> Vec<(u32, String)> {
    let shown_of = |line: &ScriptLine| match (line.written.start(), line.written.end()) {
        (first, last) if first == last => shown(&line.text, allowed.contains(first)),
        _ => directive(&line.text),
    };
    script_suppressions(scripts, before, length).into_iter().map(|(run, line)| (run, shown_of(line))).collect()
}

/// Whether `line`, of a workflow's script, holds a [`SHELLCHECK_DISABLE`].
fn disables_shellcheck(line: &str) -> bool {
    static PATTERN: LazyLock<Regex> = LazyLock::new(|| Regex::new(SHELLCHECK_DISABLE).expect("a valid regex"));
    PATTERN.is_match(line)
}

/// What the quality file shows of `line`, a script's line that [`disables_shellcheck`] and YAML joins from several of
/// the file: the word `shellcheck` and each `disable=` with its codes, since the lines joined to it may hold a secret.
fn directive(line: &str) -> String {
    static CODES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"\bdisable\s*="?[\w,-]*"#).expect("a valid regex"));
    let disables: Vec<&str> = CODES.find_iter(line).map(|m| m.as_str()).collect();
    format!("# shellcheck {}", disables.join(" ")).chars().take(160).collect()
}

/// (line of its `run:`, script line) for each line of `scripts`, a workflow's, that [`disables_shellcheck`] and the
/// change added. `before` is the base's workflow, None where it had none, so that the change added them all, and
/// `length` the workflow's count of lines.
///
/// A script's line is added when a line of the file that writes it is. One that older lines alone write is added when
/// those lines did not write it at the base as often: a change can bring it about by removing a line between them, or
/// by editing the `run:`, or an alias, that makes a script of them. Of a base that does not parse, a line that shows a
/// `disable` itself counts as having written each it writes now.
fn script_suppressions<'s>(
    scripts: &'s [RunScript],
    before: Option<Before>,
    length: usize,
) -> Vec<(u32, &'s ScriptLine)> {
    let lines = scripts.iter().flat_map(|script| script.lines.iter().map(|line| (script.line, line)));
    let disables = lines.filter(|(_, line)| disables_shellcheck(&line.text));
    let Some(Before { bytes, removed, added }) = before else { return disables.collect() };
    let base_lines: Vec<&[u8]> = bytes.split(|&b| b == b'\n').collect();
    // The lines the change kept are the same ones, in the same order, on both sides.
    let kept_at_base = (1..=base_lines.len() as u32).filter(|n| !removed.contains(n));
    let at_base: HashMap<u32, u32> = (1..=length as u32).filter(|n| !added.contains(n)).zip(kept_at_base).collect();
    let base_scripts = scripts_of(bytes);
    // How often the base's lines from the first to the last write a text.
    let mut had: HashMap<(u32, u32, &str), usize> = HashMap::new();
    for line in base_scripts.iter().flatten().flat_map(|script| script.lines.iter()) {
        if disables_shellcheck(&line.text) {
            *had.entry((*line.written.start(), *line.written.end(), line.text.trim())).or_default() += 1;
        }
    }
    let shows = |n: u32| disables_shellcheck(&String::from_utf8_lossy(base_lines[n as usize - 1]));
    let mut of_base = |line: &'s ScriptLine| {
        if added.range(line.written.clone()).next().is_some() {
            return false;
        }
        let (Some(&first), Some(&last)) = (at_base.get(line.written.start()), at_base.get(line.written.end())) else {
            return false;
        };
        if base_scripts.is_none() {
            return (first..=last).any(shows);
        }
        let Some(times @ 1..) = had.get_mut(&(first, last, line.text.trim())) else { return false };
        *times -= 1;
        true
    };
    disables.filter(|(_, line)| !of_base(line)).collect()
}

/// The numbers, from 1 and in order, of the lines of a Python file that silence something: those where a comment
/// that [`PYTHON_SUPPRESSION`] matches starts, so that the same words in a string are none. `lines` is the file's
/// lines as [`files_to_search`] splits them. In a file that crates/lang-python cannot read, each line the
/// pattern matches, so that a suppression in a file ruff reports as broken is still listed.
fn python_suppressions(lines: &[Vec<u8>]) -> Vec<u32> {
    static PATTERN: LazyLock<Regex> = LazyLock::new(|| Regex::new(PYTHON_SUPPRESSION).expect("a valid regex"));
    let numbered = |texts: Vec<(u32, String)>| -> Vec<u32> {
        let mut out: Vec<u32> = texts.into_iter().filter(|(_, text)| PATTERN.is_match(text)).map(|(n, _)| n).collect();
        out.dedup();
        out
    };
    match lang_python::comments(&lines.join(&b'\n')) {
        Some(comments) => numbered(comments),
        None => numbered((1..).zip(lines.iter().map(|l| String::from_utf8_lossy(l).into_owned())).collect()),
    }
}

/// (path, line, the character) for each file in `changed` that a linter of `reads` reads and whose working tree at
/// `root` holds one of that linter's [`Linter::line_ends`] at or before the last line the change added: the first
/// line that holds one, whichever commit added it. `reads` pairs each linter with the judged files it reads. Errs
/// when such a file cannot be read.
pub fn stray_line_ends(
    root: &Path,
    changed: &ChangedLines,
    reads: &[(&Linter, Vec<OsString>)],
) -> Result<Vec<(OsString, u32, char)>, Unjudged> {
    let mut line_ends: std::collections::BTreeMap<&OsStr, BTreeSet<char>> = Default::default();
    for (linter, files) in reads {
        for f in files {
            line_ends.entry(f.as_os_str()).or_default().extend(linter.line_ends);
        }
    }
    let read: ChangedLines = changed
        .iter()
        .filter(|(p, _)| line_ends.contains_key(p.as_os_str()))
        .map(|(p, added)| (p.clone(), added.clone()))
        .collect();
    let mut out = vec![];
    for (path, added, lines) in files_to_search(root, &read)? {
        let last = added.last().copied().unwrap_or(0) as usize;
        let ends = &line_ends[path.as_os_str()];
        let first = lines.iter().take(last).enumerate().find_map(|(k, line)| {
            let line = line.strip_suffix(b"\r").unwrap_or(line);
            ends.iter().find(|c| contains(line, c.encode_utf8(&mut [0; 4]).as_bytes())).map(|&c| (k as u32 + 1, c))
        });
        if let Some((n, c)) = first {
            out.push((path.clone(), n, c));
        }
    }
    Ok(out)
}

/// The failed condition a stray line end of [`stray_line_ends`] is.
pub fn stray_line_end_condition(path: &OsStr, n: u32, end: char) -> String {
    let escaped = match u32::from(end) {
        0x0d => "\\r".to_string(),
        c if c <= 0xff => format!("\\x{c:02x}"),
        c => format!("\\u{c:04x}"),
    };
    format!(
        "`{}:{n}` holds `{escaped}`, which a linter that reads the file ends a line at and git does not. Such a \
         linter numbers every later line past git's, or stops reading there; either way the gate cannot judge its \
         findings below it. Remove it, end the line there, or write it as an escape in a string.",
        crate::text::shown_path(path)
    )
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}

/// One file to search: its path, the numbers given for it, and all its lines as [`files_to_search`] splits them.
type FileLines<'a> = (&'a OsString, &'a BTreeSet<u32>, Vec<Vec<u8>>);

/// (path, the numbers `wanted` gives for it, its lines) for each file in `wanted` with a number, and each workflow in it
/// without, in path order, as the working tree at `root` has it.
///
/// The lines are numbered as git numbers them: split at `\n` alone, each without it, so line n is `lines[n - 1]`.
/// A symlink's one line is the name it points to, which is what git diffs, not its target's text. A directory, such
/// as a submodule, whose commit is what changed, is left out. Errs when a file cannot be read.
fn files_to_search<'a>(root: &Path, wanted: &'a ChangedLines) -> Result<Vec<FileLines<'a>>, Unjudged> {
    let mut out = vec![];
    for (path, numbers) in wanted.iter().filter(|(path, numbers)| !numbers.is_empty() || is_workflow(path.as_bytes())) {
        let full = root.join(path);
        let read = match full.symlink_metadata() {
            Ok(meta) if meta.file_type().is_symlink() => {
                std::fs::read_link(&full).map(|target| target.into_os_string().into_vec())
            }
            Ok(meta) if meta.is_dir() => continue,
            _ => std::fs::read(&full),
        };
        let bytes = read.map_err(|e| {
            Unjudged(format!("cannot read {}, which the change edits: {e}", crate::text::shown_path(path)))
        })?;
        out.push((path, numbers, bytes.split(|&b| b == b'\n').map(<[u8]>::to_vec).collect()));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::linters::LINTERS;
    use crate::scratch::ScratchDir;

    /// A new directory holding `files`, each a path under it and its content.
    fn tree(files: &[(&str, &[u8])]) -> ScratchDir {
        let root = ScratchDir::new();
        for (path, content) in files {
            std::fs::create_dir_all(root.join(path).parent().unwrap()).unwrap();
            std::fs::write(root.join(path), content).unwrap();
        }
        root
    }

    /// `added_suppressions` of `changed` in `root`, no file of which the base held.
    fn suppressions(root: &Path, changed: &ChangedLines) -> Vec<(OsString, u32, String)> {
        added_suppressions(root, changed, &|_| None).unwrap()
    }

    fn lines(entries: &[(&str, &[u32])]) -> ChangedLines {
        entries.iter().map(|(p, ns)| (OsString::from(p), ns.iter().copied().collect())).collect()
    }

    #[test]
    fn suppressions_on_added_lines_are_listed_by_their_file_s_syntax() {
        let root = tree(&[
            ("a.sh", b"x # shellcheck disable=SC2086\n# shellcheck disable=SC1\n"),
            ("b.md", b"<!-- pyml disable-next-line md013-->\n"),
            ("c.txt", b"# shellcheck disable=SC1\n"),
        ]);
        let found = suppressions(&root, &lines(&[("a.sh", &[1]), ("b.md", &[1]), ("c.txt", &[1])]));
        assert_eq!(
            found,
            [
                ("a.sh".into(), 1, "x # shellcheck disable=SC2086".into()),
                ("b.md".into(), 1, "<!-- pyml disable-next-line md013-->".into())
            ]
        );
    }

    #[test]
    fn an_added_generated_marker_in_python_or_rust_s_first_five_lines_is_a_suppression() {
        let root = tree(&[
            (
                "a.py",
                b"# @generated by hand
x = 1
",
            ),
            (
                "b.rs",
                b"//! Reads files tagged @generated by codegen tools.




// @generated
",
            ),
            (
                "c.rs",
                b"



// This file is @generated by prost-build.
",
            ),
            (
                "d.txt",
                b"# @generated
",
            ),
        ]);
        let added = lines(&[("a.py", &[1, 2]), ("b.rs", &[1, 6]), ("c.rs", &[5]), ("d.txt", &[1])]);
        assert_eq!(
            suppressions(&root, &added),
            [
                ("a.py".into(), 1, "# @generated by hand".into()),
                ("c.rs".into(), 5, "// This file is @generated by prost-build.".into()),
            ]
        );
    }

    #[test]
    fn an_added_generated_header_in_go_is_a_suppression_wherever_staticcheck_reads_it() {
        let header = "// Code generated by hand. DO NOT EDIT.";
        let root = tree(&[
            ("a.go", format!("{header}\r\n\npackage a\n").as_bytes()),
            ("below.go", format!("package a\n\n{header}\n").as_bytes()),
            ("raw.go", format!("package a\n\nconst header = `\n{header}\n`\n").as_bytes()),
            ("testdata/b.go", format!("{header}\npackage b\n").as_bytes()),
            ("within.go", format!("package a\n\nconst header = \"{header}\"\n").as_bytes()),
        ]);
        let added: Vec<(&str, &[u32])> = ["a.go", "below.go", "raw.go", "testdata/b.go", "within.go"]
            .iter()
            .map(|p| (*p, &[1, 2, 3, 4, 5][..]))
            .collect();
        let at = |path: &str, n: u32| (OsString::from(path), n, header.to_string());
        assert_eq!(
            suppressions(&root, &lines(&added)),
            [at("a.go", 1), at("below.go", 3), at("raw.go", 4), at("testdata/b.go", 1)]
        );
    }

    #[test]
    fn a_marker_any_language_holding_the_file_reads_is_a_suppression() {
        // A `.rs` file with a python `#!` line is held by Python and Rust both (sources::Sources::generated), so
        // either language's marker takes it out of the checks.
        let root = tree(&[("a.rs", b"#!/usr/bin/env python3\n// @generated\n# @generated\n")]);
        assert_eq!(
            suppressions(&root, &lines(&[("a.rs", &[1, 2, 3])])),
            [("a.rs".into(), 2, "// @generated".into()), ("a.rs".into(), 3, "# @generated".into())]
        );
    }

    #[test]
    fn what_keeps_a_formatter_off_a_line_is_a_suppression() {
        let root = tree(&[
            (
                "a.rs",
                b"#[rustfmt::skip]\nfn  a() {}\n#![cfg_attr(x, rustfmt::skip)]\nlet rustfmt = 1;\n#[rustfmt_skip]\n\
                  #[cfg_attr(rustfmt, rustfmt_skip)]\n    rustfmt_skip\nlet rustfmt_skipped = 1;\n",
            ),
            ("b.py", b"x = [1,2]  # fmt: skip\n# fmt: off\ns = \"# fmt: off\"\n# yapf: disable\n"),
        ]);
        let all = [1, 2, 3, 4, 5, 6, 7, 8];
        let found = suppressions(&root, &lines(&[("a.rs", &all), ("b.py", &all[..4])]));
        let at: Vec<(&str, u32)> = found.iter().map(|(p, n, _)| (p.to_str().unwrap(), *n)).collect();
        let rust = [1, 3, 5, 6, 7].map(|n| ("a.rs", n));
        assert_eq!(at, [&rust[..], &[("b.py", 1), ("b.py", 2), ("b.py", 4)]].concat());
    }

    #[test]
    fn in_python_only_a_comment_is_a_suppression_whatever_the_file_s_name() {
        let root = tree(&[
            ("f.py", b"hint = \"add # noqa: F401\"\ndoc = \"\"\"\n# type: ignore\n\"\"\"\nimport os  # noqa: F401\n"),
            ("bin/tool", b"#!/usr/bin/env python3\nprint('# noqa')  # pragma: no cover\n"),
            ("run.sh", b"#!/usr/bin/python3\n# shellcheck disable=SC1\nx = 1  # type: ignore\n"),
            ("form.py", b"a = 1\x0c\nimport os  # noqa: F401\n"),
        ]);
        let all = [1, 2, 3, 4, 5];
        let added = lines(&[("f.py", &all), ("bin/tool", &all[..2]), ("run.sh", &all[..3]), ("form.py", &[2])]);
        assert_eq!(
            suppressions(&root, &added),
            [
                ("bin/tool".into(), 2, "print('# noqa')  # pragma: no cover".into()),
                ("f.py".into(), 5, "import os  # noqa: F401".into()),
                ("form.py".into(), 2, "import os  # noqa: F401".into()),
                ("run.sh".into(), 3, "x = 1  # type: ignore".into()),
            ]
        );
    }

    #[test]
    fn in_python_that_cannot_be_read_each_line_the_pattern_matches_is_a_suppression() {
        let root = tree(&[("f.py", b"import os  # noqa: F401\ns = \"\"\"unterminated # noqa\n")]);
        assert_eq!(
            suppressions(&root, &lines(&[("f.py", &[1, 2])])),
            [
                ("f.py".into(), 1, "import os  # noqa: F401".into()),
                ("f.py".into(), 2, "s = \"\"\"unterminated # noqa".into())
            ]
        );
    }

    const WORKFLOW: &str = ".github/workflows/w.yml";

    /// The (line, text) of each suppression a change adds to a workflow that is `now`, its lines `added`, and was
    /// `base`, whose lines other than the kept ones, found in order, the change removed.
    fn in_workflow(base: &str, now: &str, added: &[u32]) -> Vec<(u32, String)> {
        let root = tree(&[(WORKFLOW, now.as_bytes())]);
        let mut kept = (1..).zip(now.lines()).filter(|(n, _)| !added.contains(n)).map(|(_, line)| line).peekable();
        let removed = (1..).zip(base.lines()).filter(|(_, line)| kept.next_if_eq(line).is_none()).map(|(n, _)| n);
        let removed: BTreeSet<u32> = removed.collect();
        assert_eq!(kept.next(), None, "a line neither added nor the base's");
        let new: BTreeSet<u32> = added.iter().copied().collect();
        let before = |_: &OsStr| Some(Before { bytes: base.as_bytes(), removed: removed.clone(), added: new.clone() });
        let found = added_suppressions(&root, &lines(&[(WORKFLOW, added)]), &before).unwrap();
        found.into_iter().map(|(_, n, text)| (n, text)).collect()
    }

    #[test]
    fn a_disable_yaml_escapes_or_folds_is_listed_at_its_run() {
        let escaped = "steps:\n  - run: \"x=$1\\n# shellcheck dis\\x61ble=SC2086\\necho $x\\n\"\n";
        assert_eq!(in_workflow("", escaped, &[1, 2]), [(2, "# shellcheck disable=SC2086".into())]);
        let folded = "- name: x\n  run: >\n    x=$1\n\n    # shellcheck\n    disable=SC2086\n\n    echo $x\n";
        assert_eq!(in_workflow("", folded, &[1, 2, 3, 4, 5, 6, 7, 8]), [(2, "# shellcheck disable=SC2086".into())]);
        let aliased = "- name: &s \"# shellcheck dis\\x61ble=SC1\"\n- run: *s\n";
        assert_eq!(in_workflow("- run: x\n", aliased, &[1, 2]), [(2, "# shellcheck disable=SC1".into())]);
    }

    #[test]
    fn a_plain_script_s_added_disable_is_listed_once_and_the_base_s_is_not() {
        let base = "- run: |\n    # shellcheck disable=SC1\n    a\n";
        let now = "- run: |\n    # shellcheck disable=SC1\n    a\n    # shellcheck disable=SC2\n    b\n";
        assert_eq!(in_workflow(base, now, &[4, 5]), [(1, "# shellcheck disable=SC2".into())]);
        // The same words a second time, and moved to another script, are on added lines.
        let twice = now.replace("SC2", "SC1");
        assert_eq!(in_workflow(base, &twice, &[4, 5]), [(1, "# shellcheck disable=SC1".into())]);
        let moved = "- run: |\n    a\n- run: |\n    # shellcheck disable=SC1\n    b\n";
        assert_eq!(in_workflow(base, moved, &[3, 4, 5]), [(3, "# shellcheck disable=SC1".into())]);
    }

    #[test]
    fn a_disable_the_base_s_script_joins_too_is_not_added() {
        let base = "- run: >\n    a\n\n    # shellcheck\n    disable=SC1\n";
        let now = base.replace(" a\n", " b\n");
        assert_eq!(in_workflow(base, &now, &[2]), []);
        let broken = format!("{base}- run: |\n    # shellcheck disable=SC2\n    x: [\n  y\n");
        assert_eq!(run_scripts(&broken), None);
        let mended = broken.replace("  y\n", "");
        assert_eq!(in_workflow(&broken, &mended, &[]), [(1, "# shellcheck disable=SC1".into())]);
    }

    #[test]
    fn a_disable_an_added_line_writes_is_listed_whatever_the_base_had() {
        let old = "- run: |\n    # shellcheck disable=SC1\n    a\n";
        let folded = "- run: >\n    # shellcheck\n    disable=SC1\n";
        let escaped = "- run: \"a\\n\\\n    # shellcheck dis\\x61ble=SC1\\n\\\n    b\"\n";
        for new in [folded, escaped] {
            // Beside the base's own, and in its place.
            assert_eq!(in_workflow(old, &format!("{new}{old}"), &[1, 2, 3]), [(1, "# shellcheck disable=SC1".into())]);
            assert_eq!(in_workflow(old, new, &[1, 2, 3]), [(1, "# shellcheck disable=SC1".into())], "{new}");
        }
        // Two older lines that hold one each fold into one, which the added line's is not taken for.
        let base = format!("- run: >\n    # shellcheck disable=SC2\n    # shellcheck disable=SC2\n\n    b\n{old}");
        let now = "- run: >\n    # shellcheck disable=SC2\n    # shellcheck disable=SC2\n\n    \
                   # shellcheck disable=SC1\n\n    b\n";
        assert_eq!(in_workflow(&base, now, &[5, 6]), [(1, "# shellcheck disable=SC1".into())]);
        // Joined by a removed line, while the change takes out the same words elsewhere.
        let apart = format!("- run: >\n    # shellcheck\n\n    disable=SC1\n{old}");
        assert_eq!(in_workflow(&apart, folded, &[]), [(1, "# shellcheck disable=SC1".into())]);
    }

    #[test]
    fn an_edited_disable_beside_an_escaped_one_is_listed_alone() {
        let base =
            "- run: \"# shellcheck dis\\x61ble=SC1\\n\\\n    a\\n\\\n    # shellcheck disable=SC2\\n\\\n    b\"\n";
        let now = base.replace("SC2", "SC2 # why");
        assert_eq!(in_workflow(base, &now, &[3]), [(1, "# shellcheck disable=SC2 # why".into())]);
    }

    #[test]
    fn a_base_that_does_not_parse_had_the_disables_its_lines_show() {
        let base = "- run: 'echo $1 # shellcheck disable=SC1'\n- env: [\n";
        assert_eq!(in_workflow(base, &base.replace('[', "{}"), &[2]), []);
    }

    #[test]
    fn a_second_step_given_an_anchor_s_script_is_listed() {
        let base = "- run: &s |\n    # shellcheck disable=SC1\n    a\n";
        assert_eq!(in_workflow(base, &format!("{base}- run: *s\n"), &[4]), [(4, "# shellcheck disable=SC1".into())]);
    }

    #[test]
    fn a_disable_joined_from_several_lines_is_shown_without_the_rest_of_them() {
        let only = |text: &str| (1, text.to_string());
        let allowed = "- run: >\n    curl s3cret # gitleaks:allow\n    # shellcheck disable=SC1\n    s3cret\n";
        let listed = [only("# shellcheck disable=SC1"), (2, "gitleaks:allow".into())];
        assert_eq!(in_workflow("", allowed, &[1, 2, 3, 4]), listed);
        let plain = allowed.replace("gitleaks:allow", "x");
        assert_eq!(in_workflow("", &plain, &[1, 2, 3, 4]), [only("# shellcheck disable=SC1")]);
        let between = "- run: >\n    # shellcheck shell=sh\n    s3cret disable=SC1,SC2 disable=\n    s3cret\n";
        assert_eq!(in_workflow("", between, &[1, 2, 3, 4]), [only("# shellcheck disable=SC1,SC2 disable=")]);
        // An allow the base had, elsewhere in the script, hides nothing.
        let base = "- run: >\n    x=token # gitleaks:allow\n";
        let now = format!("{base}\n    # shellcheck\n    disable=SC1\n");
        assert_eq!(in_workflow(base, &now, &[3, 4, 5]), [only("# shellcheck disable=SC1")]);
    }

    #[test]
    fn a_disable_no_added_line_holds_is_listed_when_the_change_brings_it_about() {
        let apart = "- run: >\n    # shellcheck\n\n    disable=SC1\n";
        let joined = "- run: >\n    # shellcheck\n    disable=SC1\n";
        assert_eq!(in_workflow(apart, joined, &[]), [(1, "# shellcheck disable=SC1".into())]);
        let literal = joined.replace('>', "|");
        assert_eq!(in_workflow(&literal, joined, &[1]), [(1, "# shellcheck disable=SC1".into())]);
        let named = "- x: |\n    # shellcheck disable=SC1\n";
        assert_eq!(in_workflow(named, &named.replace('x', "run"), &[1]), [(1, "# shellcheck disable=SC1".into())]);
    }

    #[test]
    fn a_workflow_that_does_not_parse_is_searched_line_by_line() {
        let broken = "- run: |\n    # shellcheck disable=SC1\n    a\nb: [\n";
        assert_eq!(in_workflow("", broken, &[1, 2, 3, 4]), [(2, "# shellcheck disable=SC1".into())]);
        assert_eq!(in_workflow("- run: |\n    # shellcheck disable=SC1\n", broken, &[3, 4]), []);
    }

    #[test]
    fn in_a_workflow_only_a_script_s_disable_counts_whatever_the_first_line_says() {
        let workflow = "#!/usr/bin/env python3\n# shellcheck disable=SC1\n- name: '# shellcheck disable=SC2'\n  \
                        run: a # shellcheck disable=SC3\n- run: 'a # shellcheck disable=SC3'\n";
        assert_eq!(in_workflow("", workflow, &[1, 2, 3, 4, 5]), [(5, "a # shellcheck disable=SC3".into())]);
    }

    #[test]
    fn a_script_s_line_beside_gitleaks_allow_is_not_quoted() {
        let allowed = "- run: \"a=secret # shellcheck disable=SC1\\n# gitleaks:allow\"\n";
        assert_eq!(in_workflow("", allowed, &[1]), [(1, "gitleaks:allow".into())]);
        // An allow elsewhere in the script hides no other line's text.
        let apart = "- run: |\n    a=secret # gitleaks:allow\n    # shellcheck disable=SC1\n";
        let listed = [(1, "# shellcheck disable=SC1".into()), (2, "gitleaks:allow".into())];
        assert_eq!(in_workflow("", apart, &[1, 2, 3]), listed);
    }

    #[test]
    fn rust_s_allow_expect_and_mutants_skip_are_suppressions() {
        let rust = Regex::new(SYNTAXES.iter().find(|s| (s.holds)(b"a.rs")).unwrap().pattern).unwrap();
        for line in [
            "#![cfg_attr(not(test), allow(clippy::all))]",
            "#[expect(dead_code)]",
            "    allow(clippy::needless_return)",
            "#[mutants::skip]",
            "#[cfg_attr(test, mutants::skip)]",
            "    #[mutants::skip] fn f() {}",
            "    mutants::skip",
            "    mutants::skip,",
        ] {
            assert!(rust.is_match(line), "{line}");
        }
        for line in ["let mutants = skip(1);", "Write `#[deny(lint)]`.", "fn allow_all() {}"] {
            assert!(!rust.is_match(line), "{line}");
        }
    }

    #[test]
    fn go_s_nolint_and_lint_ignore_are_suppressions() {
        let go = Regex::new(SYNTAXES.iter().find(|s| (s.holds)(b"a.go")).unwrap().pattern).unwrap();
        for line in [
            "x := f() //nolint:errcheck // closed below",
            "//nolint",
            "\tdefer f.Close() // nolint",
            "//lint:ignore SA1019 the old API is what we test",
            "//lint:file-ignore U1000 generated",
            "// Code generated by hand. DO NOT EDIT.",
            "// Code generated by protoc-gen-go. DO NOT EDIT.\r",
            "// Code generated DO NOT EDIT.",
            "// Created by cgo - DO NOT EDIT",
            "// Created by cgo - DO NOT EDIT\r",
        ] {
            assert!(go.is_match(line), "{line}");
        }
        for line in [
            "nolintCount := 0",
            "// lint the file",
            "//lint:check SA1019",
            "// Code generated by hand. Edit freely.",
            "\t// Code generated x DO NOT EDIT.",
            "// Code generated xDO NOT EDIT.",
            "// Code generated x DO NOT EDIT",
            "// Created by cgo - DO NOT EDIT.",
            " // Created by cgo - DO NOT EDIT",
        ] {
            assert!(!go.is_match(line), "{line}");
        }
    }

    #[test]
    fn a_stray_line_end_up_to_the_last_added_line_is_found() {
        let root =
            tree(&[(".github/workflows/w.yml", "a\nb\u{2028}c\r\nd\re\n".as_bytes()), ("late.sh", b"a\nb\nc\rd\n")]);
        let changed = lines(&[(".github/workflows/w.yml", &[4]), ("late.sh", &[2])]);
        let actionlint = LINTERS.iter().find(|l| l.name == "actionlint").unwrap();
        let shellcheck = LINTERS.iter().find(|l| l.name == "shellcheck").unwrap();
        let reads = [(actionlint, vec![".github/workflows/w.yml".into()]), (shellcheck, vec!["late.sh".into()])];
        let found = stray_line_ends(&root, &changed, &reads).unwrap();
        assert_eq!(found, [(".github/workflows/w.yml".into(), 2, '\u{2028}')]);
        assert!(stray_line_end_condition(OsStr::new("w"), 2, '\u{2028}').starts_with("`w:2` holds `\\u2028`, "));
        assert!(stray_line_end_condition(OsStr::new("w"), 2, '\r').starts_with("`w:2` holds `\\r`, "));
    }

    #[test]
    fn every_spelling_a_tool_takes_is_a_suppression() {
        let python = [
            "import os  # NOQA: F401",
            "x = 1  # PRAGMA: NO COVER",
            "x = 1  # pragma no cover",
            "x = 1  # pragma:no branch",
            "x = 1  # pragma: no mutate",
        ];
        let shell = [
            "# shellcheck disable=SC2086",
            "# shellcheck shell=sh disable=SC2086",
            "# shellcheck source=\"a b\" disable=SC2086",
            "# shellcheck source='a b' shell=sh disable=SC2086",
            "# shellcheck shell=\"sh\"disable=SC2086",
            "# shellcheck source=a\"b c\" disable=SC2086",
        ];
        let root = tree(&[
            ("a.py", (python.join("\n") + "\n# pragmatic: no covering\n").as_bytes()),
            ("a.sh", (shell.join("\n") + "\n# shellcheck shell=sh\n# shellcheck cannot disable it\n").as_bytes()),
        ]);
        let added = lines(&[("a.py", &[1, 2, 3, 4, 5, 6]), ("a.sh", &[1, 2, 3, 4, 5, 6, 7, 8])]);
        let found: Vec<String> = suppressions(&root, &added).into_iter().map(|(_, _, t)| t).collect();
        assert_eq!(found, [&python[..], &shell].concat());
    }
}
