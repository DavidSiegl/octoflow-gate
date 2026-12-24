//! The parser checks (crates/checks) on a change: its source files as their languages' front ends read them, each side
//! of each file ([`Sources`]), and the checks run over them.

use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::OsStrExt;

use checks::complexity::Sums;
use checks::duplicates::Copied;
use checks::{complexity, cycles, duplicates, integrity, layers, names, sleeps, Finding};
use model::{CodeToken, Import, ImportGraph};

use crate::change::Change;
use crate::glob::Globs;
use crate::languages::{Language, GO, PYTHON, RUST};
use crate::sources::{GoChange, Sources, TreeFiles};
use crate::Unjudged;

/// The test-integrity check's findings on `sources`: the golden files the change edits ([`changed_golden_files`]),
/// when it edits a language's code under test (PythonChange::edits_code, RustChange::edits_code,
/// [`GoChange::edits_code`]), by path, then the findings on Python, then those on Rust, then those on Go, each by path
/// and line. Each finding's severity says whether it fails the gate ([`Finding::severity`]).
pub fn weakened_tests(sources: &Sources) -> Vec<Finding> {
    let python_edited = sources.python.edits_code();
    let rust_edited = sources.rust.edits_code();
    let go_edited = sources.go.edits_code();
    let mut out = if python_edited || rust_edited || go_edited { changed_golden_files(sources.change) } else { vec![] };
    out.extend(integrity::weakened_tests(&sources.python.files, python_edited));
    out.extend(integrity::weakened_tests(&sources.rust.files, rust_edited));
    let mut go = integrity::weakened_tests(&sources.go.files, go_edited);
    go.extend(platform_named(&sources.go));
    out.extend(by_path_and_line(go));
    out
}

/// The test-integrity platform-only findings on the `_test.go` files of `go` whose names the change gave a
/// platform suffix that narrows the platforms their names at the base built them on
/// (lang_go::narrowing_platform_suffix), as `calc_test.go` renamed to `calc_windows_test.go`, which turns its tests
/// off on the other platforms as a `//go:build windows` line would. One about each whole file, by its path in the
/// working tree.
fn platform_named(go: &GoChange) -> Vec<Finding> {
    let mut out = vec![];
    for file in &go.files {
        let Some(after) = file.after.as_ref().filter(|a| a.among_tests) else { continue };
        let base = file.before.as_ref().map(|b| b.path.as_bytes());
        if let Some(suffix) = lang_go::narrowing_platform_suffix(base, after.path.as_bytes()) {
            out.push(Finding {
                path: Some(after.path.clone()),
                line: None,
                severity: "warning".into(),
                rule: "test-integrity platform-only".into(),
                message: format!(
                    "`{suffix}` added to the file's name: it turns the file's tests off on the other platforms."
                ),
            });
        }
    }
    out
}

/// The test-sleeps check's findings on `sources`, by path and line, the files gate.toml's `test-files.support` names
/// taken as test code whole.
pub fn added_sleeps(sources: &Sources) -> Vec<Finding> {
    let support = &sources.change.settings.test_support;
    let test_support = |path: &OsStr| support.matches(path);
    let mut out = sleeps::added_sleeps(&sources.python.files, &test_support);
    out.extend(sleeps::added_sleeps(&sources.rust.files, &test_support));
    out.extend(sleeps::added_sleeps(&sources.go.files, &test_support));
    by_path_and_line(out)
}

/// The cognitive-complexity check's findings on `sources`, but on the files gate.toml's `complexity.exempt` names,
/// by path and line, with the rise its `complexity.growth` weighs. A function takes its base score only from a
/// function of its own language.
pub fn too_complex(sources: &Sources) -> Vec<Finding> {
    let settings = &sources.change.settings;
    let exempt = |path: &OsStr| settings.complexity_exempt.matches(path);
    let growth = settings.complexity_growth;
    let mut out = complexity::too_complex(&sources.python.files, &exempt, growth);
    out.extend(complexity::too_complex(&sources.rust.files, &exempt, growth));
    out.extend(complexity::too_complex(&sources.go.files, &exempt, growth));
    by_path_and_line(out)
}

/// The cognitive complexity of the functions `sources` adds, edits or deletes, summed on each side over Python, Rust
/// and Go, as complexity::sums says, over the files the cognitive-complexity check reads: generated files
/// (Sources::generated) and those gate.toml's `complexity.exempt` names left out. For quality.json's `metrics`, which
/// judge nothing.
pub fn complexity_sums(sources: &Sources) -> Sums {
    let settings = &sources.change.settings;
    let exempt = |path: &OsStr| settings.complexity_exempt.matches(path);
    let each =
        [&sources.python.files, &sources.rust.files, &sources.go.files].map(|files| complexity::sums(files, &exempt));
    Sums {
        base: each.iter().map(|s| s.base).sum(),
        now: each.iter().map(|s| s.now).sum(),
        functions: each.iter().map(|s| s.functions).sum(),
    }
}

/// The vague-names check's findings on `sources`, by path and line.
pub fn vague_names(sources: &Sources) -> Vec<Finding> {
    let mut out = names::vague_names(&sources.python.files);
    out.extend(names::vague_names(&sources.rust.files));
    out.extend(names::vague_names(&sources.go.files));
    by_path_and_line(out)
}

/// The dependency-cycles check's findings on `sources`, by path and line: on Python where the change holds Python,
/// and on Rust where it holds Rust, each language's imports read (lang_python::imports, lang_rust::imports) over all
/// the tree's judged files of its name (Change::judged), `.py` or `.rs`, outside mutmut's state, at the base and in
/// the working tree, generated ones included, as their imports are real. A cycle is found only where a line the
/// change added outside a generated file closes it (Sources::changed_by_hand), so that a generated file is judged
/// alike whatever else the change touches. The files gate.toml's `dependency-cycles.exempt` names take part in no
/// cycle. Errs when one of the working tree's files cannot be read.
pub fn dependency_cycles(sources: &Sources) -> Result<Vec<Finding>, Unjudged> {
    let mut out = vec![];
    if !sources.python.files.is_empty() {
        out.extend(new_cycles_in(sources, b".py", lang_python::imports)?);
    }
    if !sources.rust.files.is_empty() {
        out.extend(new_cycles_in(sources, b".rs", lang_rust::imports)?);
    }
    Ok(by_path_and_line(out))
}

/// The dependency-cycles check's findings on the files of `sources`' change whose paths end in `suffix`, which
/// `imports` reads, as [`dependency_cycles`] says.
fn new_cycles_in(sources: &Sources, suffix: &[u8], imports: ReadImports) -> Result<Vec<Finding>, Unjudged> {
    let change = sources.change;
    let (base, now) = import_graphs(sources, sources.trees(suffix)?, imports);
    let exempt = |path: &OsStr| change.settings.cycles_exempt.matches(path);
    Ok(cycles::new_cycles(&base, &now, &sources.changed_by_hand, &exempt))
}

/// The import graphs `imports` reads of `trees`, the files of one language as [`Sources::trees`] gives them at the
/// base and in the working tree: (base's, working tree's), the base's files and the files they import under the
/// names the change gives them, as the checks over both graphs compare them.
fn import_graphs(
    sources: &Sources,
    (base, now): (TreeFiles, TreeFiles),
    imports: ReadImports,
) -> (ImportGraph, ImportGraph) {
    let renamed: HashMap<&OsStr, &OsString> = sources
        .change
        .files
        .iter()
        .filter_map(|f| Some((f.before.as_deref()?, f.after.as_ref()?)))
        .filter(|(before, after)| before != after)
        .collect();
    let named_now = |path: OsString| renamed.get(path.as_os_str()).map_or(path, |&after| after.clone());
    let base_graph: ImportGraph = imports(&base)
        .into_iter()
        .map(|(path, found)| {
            let found = found.into_iter().map(|i| Import { module: named_now(i.module), ..i }).collect();
            (named_now(path), found)
        })
        .collect();
    (base_graph, imports(&now))
}

/// The import-layers check on `sources`: (findings, failed conditions) by gate.toml's `[layers]` rules
/// (Settings::layers), both empty, and nothing read, when it has none.
///
/// The findings, each failing the gate, by path and line, are on the imports the change adds that a rule forbids
/// (checks::layers::forbidden_imports): on Python where the change holds Python, and on Rust where it holds Rust, over
/// the graphs [`dependency_cycles`] reads, no file exempt, on its lines added outside a generated file as it says.
///
/// The failed conditions, in the rules' order, name each rule that can forbid nothing, whatever the change: one for
/// each of its globs, its key's and then its list's, that matches no judged `.py` or `.rs` file of the working tree
/// (Sources::trees); then one for each pair of its key's glob and a glob of its list, each matching such a file, that
/// no import the gate reads can join: the two do not each match a Python file, and no Rust file the key's glob matches
/// could import one the list's glob matches (lang_rust::could_import).
///
/// Errs when one of the working tree's files cannot be read.
pub fn import_layers(sources: &Sources) -> Result<(Vec<Finding>, Vec<String>), Unjudged> {
    let rules: Vec<Rule> = sources.change.settings.layers.iter().map(Rule::of).collect();
    if rules.is_empty() {
        return Ok((vec![], vec![]));
    }
    let python = sources.trees(b".py")?;
    let rust = sources.trees(b".rs")?;
    let files = ImportableFiles::of(&python.1, &rust.1);
    let conditions = rules.iter().flat_map(|rule| rule.conditions(&files)).collect();
    let broken = |from: &OsStr, to: &OsStr| rules.iter().find_map(|rule| rule.broken_by(from, to));
    let added = &sources.changed_by_hand;
    let mut out = vec![];
    for (held, trees, imports) in [
        (!sources.python.files.is_empty(), python, lang_python::imports as ReadImports),
        (!sources.rust.files.is_empty(), rust, lang_rust::imports),
    ] {
        if held {
            let (base, now) = import_graphs(sources, trees, imports);
            out.extend(layers::forbidden_imports(&base, &now, added, &broken));
        }
    }
    Ok((by_path_and_line(out), conditions))
}

/// One rule of gate.toml's `[layers]`, its globs read.
struct Rule<'s> {
    /// The rule as gate.toml writes it, `"a/**" = ["b/**"]`, for findings and conditions to quote.
    written: String,
    /// The key: the files that may not import those of `forbidden`.
    importers: (&'s str, Globs),
    /// The list, a glob each.
    forbidden: Vec<(&'s str, Globs)>,
}

/// The judged Python and Rust files of the working tree, the files an import the gate reads can join, by which
/// [`Rule::conditions`] tells a rule that can forbid nothing.
struct ImportableFiles<'t> {
    /// Each `.py` file's path, from the tree's top level.
    python: Vec<&'t OsStr>,
    /// Each `.rs` file's path, from the tree's top level.
    rust: Vec<&'t OsStr>,
    rust_could_import: CouldImport,
}

/// Whether code in the first of two Rust files, by their paths from the tree's top level, could ever import the
/// second (lang_rust::could_import).
type CouldImport = Box<dyn Fn(&OsStr, &OsStr) -> bool>;

impl<'t> ImportableFiles<'t> {
    /// The files of `python` and `rust`, the working tree's sides of [`Sources::trees`] for `.py` and `.rs`.
    fn of(python: &'t TreeFiles, rust: &'t TreeFiles) -> ImportableFiles<'t> {
        ImportableFiles {
            python: python.iter().map(|(path, _)| path.as_os_str()).collect(),
            rust: rust.iter().map(|(path, _)| path.as_os_str()).collect(),
            rust_could_import: Box::new(lang_rust::could_import(rust)),
        }
    }
}

impl<'s> Rule<'s> {
    /// The rule `key = list` of [`Settings::layers`](crate::settings::Settings::layers).
    fn of((key, list): &'s (String, Vec<String>)) -> Rule<'s> {
        let quoted: Vec<String> = list.iter().map(|g| toml_string(g)).collect();
        Rule {
            written: format!("{} = [{}]", toml_string(key), quoted.join(", ")),
            importers: (key, Globs::new(&[key])),
            forbidden: list.iter().map(|g| (g.as_str(), Globs::new(&[g]))).collect(),
        }
    }

    /// What an import in the file `from` of the file `to` breaks, as checks::layers::forbidden_imports takes it: this
    /// rule, quoted, where it forbids the import; else None.
    fn broken_by(&self, from: &OsStr, to: &OsStr) -> Option<String> {
        let forbids = self.importers.1.matches(from) && self.forbidden.iter().any(|(_, g)| g.matches(to));
        forbids.then(|| format!("the `[layers]` rule `{}`", self.written))
    }

    /// The failed conditions on the rule, by `files`, as [`import_layers`] says.
    fn conditions<'f>(&self, files: &ImportableFiles<'f>) -> Vec<String> {
        let matched = |globs: &Globs| {
            let of = |paths: &[&'f OsStr]| -> Vec<&'f OsStr> {
                paths.iter().copied().filter(|p| globs.matches(p)).collect()
            };
            (of(&files.python), of(&files.rust))
        };
        let mut out = vec![];
        let globs = std::iter::once(&self.importers).chain(&self.forbidden);
        for (glob, (python, rust)) in globs.map(|(glob, globs)| (glob, matched(globs))) {
            if python.is_empty() && rust.is_empty() {
                out.push(format!(
                    "The `[layers]` rule `{}` names `{glob}`, which matches no Python or Rust file the gate judges, \
                     so the rule forbids nothing there. Correct the glob, or remove it.",
                    self.written
                ));
            }
        }
        let (from_python, from_rust) = matched(&self.importers.1);
        for (glob, globs) in &self.forbidden {
            let (to_python, to_rust) = matched(globs);
            let some_file = |python: &Vec<&OsStr>, rust: &Vec<&OsStr>| !(python.is_empty() && rust.is_empty());
            let python_pair = !(from_python.is_empty() || to_python.is_empty());
            let rust_pair = from_rust.iter().any(|&f| to_rust.iter().any(|&t| (files.rust_could_import)(f, t)));
            if !some_file(&from_python, &from_rust) || !some_file(&to_python, &to_rust) || python_pair || rust_pair {
                continue;
            }
            out.push(format!(
                "The `[layers]` rule `{}` forbids imports of `{glob}` from `{}`, which no import the gate reads can \
                 join: the two do not each match a Python file, and no Rust file of the first could import one of the \
                 second. The gate reads no Rust import between two crates, which their Cargo.toml dependencies allow \
                 or forbid, between a module and one it holds, or in test code. Remove the pair from the rule.",
                self.written, self.importers.0
            ));
        }
        out
    }
}

/// `text` as a TOML basic string, in double quotes (<https://toml.io/en/v1.0.0#string>).
fn toml_string(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            c if c.is_control() => out.push_str(&format!("\\u{:04X}", u32::from(c))),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// A front end's reading of a tree's files into the imports between them, as lang_python::imports.
type ReadImports = fn(&[(OsString, Vec<u8>)]) -> ImportGraph;

/// The duplicated-blocks check's findings on `sources`, by path and line, on each of Python, Rust and Go where the
/// change adds a line to a file the check judges: each language's tokens read (lang_python::code_tokens,
/// lang_rust::code_tokens, lang_go::code_tokens) over the working tree's judged files outside mutmut's state that
/// hold the language as the other parser checks tell it, by name or first line and in one of its projects, and are
/// not generated (Language::generated). The files gate.toml's
/// `duplicated-blocks.exempt` names are neither judged nor matched. With the findings, the lines they cover
/// (duplicates::Copied::lines), over the three languages. Errs when one of the working tree's files cannot be read.
pub fn duplicated_blocks(sources: &Sources) -> Result<Copied, Unjudged> {
    let change = sources.change;
    let languages: [(&Language, ReadTokens); 3] =
        [(&PYTHON, lang_python::code_tokens), (&RUST, lang_rust::code_tokens), (&GO, lang_go::code_tokens)];
    let mut out = Copied::default();
    for (language, code_tokens) in languages {
        let wanted = |path: &OsStr| !change.settings.duplicates_exempt.matches(path);
        // Every window the check reports lies on added lines, so without one in a judged file the tree is not read.
        let judged = |path: &OsStr| wanted(path) && sources.holds_source(path, language);
        if !change.changed.iter().any(|(path, lines)| !lines.is_empty() && judged(path)) {
            continue;
        }
        let files: Vec<(OsString, Vec<CodeToken>)> = (sources.tree_sources(language, wanted)?.into_iter())
            .filter(|(_, bytes)| !language.generated(bytes))
            .map(|(path, bytes)| (path, code_tokens(&bytes)))
            .collect();
        let copied = duplicates::copied_blocks(&files, &change.changed, change.settings.duplicates_min_tokens);
        out.findings.extend(copied.findings);
        out.lines += copied.lines;
    }
    out.findings = by_path_and_line(out.findings);
    Ok(out)
}

/// A front end's reading of a file's bytes into its code's tokens, as lang_python::code_tokens.
type ReadTokens = fn(&[u8]) -> Vec<CodeToken>;

/// `findings` by path and line, a lineless one first, those of one place in the order given.
fn by_path_and_line(mut findings: Vec<Finding>) -> Vec<Finding> {
    findings.sort_by(|a, b| (&a.path, a.line.unwrap_or(0)).cmp(&(&b.path, b.line.unwrap_or(0))));
    findings
}

/// A test-integrity expected-value-changed finding, on the whole file, for each golden file (Settings::golden) that
/// `change` edits or deletes, by path, which the gate weighs as it does a changed literal in an assertion.
///
/// [`weakened_tests`] lists them only when the change also edits code outside its tests, which only a language can
/// tell: a golden file is then an expected value outside any assertion, which `UPDATE_GOLDEN=1` rewrites to whatever
/// the code now writes. A golden file the change adds, or renames without editing, has no old value to lose.
fn changed_golden_files(change: &Change) -> Vec<Finding> {
    let finding = |path: &OsString, what: &str| Finding {
        path: Some(path.clone()),
        line: None,
        severity: "warning".into(),
        rule: "test-integrity expected-value-changed".into(),
        message: format!("a golden file, the expected output of a test, {what}"),
    };
    let mut out = vec![];
    for file in &change.files {
        let Some(before) = file.before.as_ref().filter(|p| change.settings.golden.matches(p)) else { continue };
        match &file.after {
            None => out.push(finding(
                before,
                "deleted in a change that also edits the code under test; check that no test still needs it.",
            )),
            Some(after)
                if change.changed.get(after).is_some_and(|l| !l.is_empty())
                    || change.removal_points.get(after).is_some_and(|l| !l.is_empty()) =>
            {
                out.push(finding(
                    after,
                    "changed in a change that also edits the code under test; check that its diff is what the \
                     change means the output to become.",
                ))
            }
            Some(_) => {}
        }
    }
    out.sort_by(|a, b| a.path.cmp(&b.path));
    out
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::settings::Settings;

    #[test]
    fn a_glob_is_quoted_as_toml_reads_it_back() {
        for text in ["a/**", "a \"b\"\\c", "tab\there\nnew\u{7}bell"] {
            let quoted = toml_string(text);
            let read: toml::Value = toml::from_str(&format!("k = {quoted}")).unwrap();
            assert_eq!(read["k"].as_str(), Some(text), "{quoted}");
        }
    }
    #[test]
    fn golden_files_edited_or_deleted_are_found_but_not_added_or_renamed_ones() {
        let file = |before: Option<&str>, after: Option<&str>| crate::diff::ChangedFile {
            before: before.map(OsString::from),
            after: after.map(OsString::from),
        };
        let golden = |name: &str| format!("tests/golden/{name}");
        let change = Change {
            root: PathBuf::from("/"),
            base: "b".into(),
            // Removes the one line of `cut`; `edited` gains one.
            diff: b"diff --git a/tests/golden/cut b/tests/golden/cut\n--- a/tests/golden/cut\n\
                    +++ b/tests/golden/cut\n@@ -1 +0,0 @@\n-x\n"
                .to_vec(),
            removal_points: [(golden("cut").into(), [0].into())].into(),
            changed: [(golden("edited").into(), [1].into()), (golden("cut").into(), [].into())].into(),
            files: vec![
                file(Some(&golden("gone")), None),
                file(Some(&golden("edited")), Some(&golden("edited"))),
                file(Some(&golden("cut")), Some(&golden("cut"))),
                file(None, Some(&golden("new"))),
                file(Some(&golden("old")), Some(&golden("moved"))),
                file(Some("src/edited"), Some("src/edited")),
            ],
            mutmut_state: vec![],
            judged: vec![],
            settings: Settings::default(),
            python: PathBuf::from("python3"),
        };
        let found: Vec<(String, String)> = changed_golden_files(&change)
            .into_iter()
            .map(|f| {
                (
                    crate::text::shown_path(f.path.as_deref().unwrap()),
                    f.message.split(" in a change").next().unwrap().into(),
                )
            })
            .collect();
        let expected =
            |name: &str, what: &str| (golden(name), format!("a golden file, the expected output of a test, {what}"));
        assert_eq!(found, vec![expected("cut", "changed"), expected("edited", "changed"), expected("gone", "deleted")]);
    }
}
