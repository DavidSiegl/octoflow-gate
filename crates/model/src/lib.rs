//! What the gate's parser checks (crates/checks) know of one source file, whatever its language: its functions and
//! the flow of their bodies, its tests and their assertions, the skips and swallowed errors in it, the names it
//! binds and the constants its tests name; and, read across a whole tree, the imports between its files
//! ([`Import`]). A language's front end, such as crates/lang-rust, reads a file into a [`SourceFile`]; the checks
//! compare the two sides of a change through these types alone, so that nothing in them is one language's.
//!
//! Lines are numbered from 1, as git and the quality file number them.

use std::ops::Range;

pub use module_names::{follow_takes, ModuleNames, NameParts, Take, TakenAs};
pub use platform::{Platform, Platforms, GOARCHES, GOOSES};

mod module_names;
mod platform;

/// One source file, on one side of a change, as its language's front end reads it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SourceFile {
    /// The functions the cognitive-complexity check judges as one, in the order they start: each function with a
    /// body that no other function holds, whatever modules, classes or impls hold it. A function nested in another is
    /// part of that one's flow ([`Flow::Nesting`]).
    pub functions: Vec<Function>,
    /// The tests, in the order they start; see [`Test`].
    pub tests: Vec<Test>,
    /// The items that can hold tests, such as Rust's inline modules or Python's test classes, in the order they
    /// start, nested ones after the one holding them. A test lies in each group whose lines hold its line.
    pub test_groups: Vec<TestGroup>,
    /// The lines that are test code rather than the code under test, such as a Rust `#[cfg(test)]` module's: the
    /// whole file when the project's settings place it among the tests. An edit outside them is an edit of the code.
    pub test_lines: Vec<Lines>,
    /// The lines, from 1, that hold code: each line some token of the file spans, but for comments and, in Python,
    /// docstrings. An edit that adds or removes none of them, as one to comments or blank lines alone, edits no code.
    pub code_lines: std::collections::BTreeSet<u32>,
    /// What weakens a test wherever it stands in the file: skips, platform-only cfgs, swallowed errors and assertions
    /// that cannot fail. The test-integrity check reports those the change made: on lines it added, or on kept lines
    /// that held none at the base.
    pub weakenings: Vec<Weakening>,
    /// Every call that waits a fixed time, in test code or not, in the order they start: what a front end takes for
    /// one, its `read` says. The test-sleeps check reports those a change added in test code.
    pub sleeps: Vec<Sleep>,
    /// Every name the file binds, in the order they are written.
    pub bindings: Vec<Binding>,
    /// The constants whose values the file spells out, which a test's assertions can name ([`Assertion::reads`]), in
    /// the order they are written; none in a language whose front end follows none.
    pub constants: Vec<Constant>,
    /// Each item at the file's top level, in the order they start; see [`Item`].
    pub items: Vec<Item>,
}

/// A file the front end could not read as its language, with where and why.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unreadable {
    /// The line the trouble starts on; None when it is about the whole file, as for one that is not UTF-8.
    pub line: Option<u32>,
    /// Why, as a clause a finding can open with: "does not parse as Rust (...)".
    pub why: String,
}

/// A run of lines, both ends included.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Lines {
    /// The first line of the run.
    pub first: u32,
    /// The last line of the run.
    pub last: u32,
}

impl Lines {
    /// Whether `line` is one of these.
    pub fn holds(&self, line: u32) -> bool {
        self.first <= line && line <= self.last
    }
}

/// What a file holds at its top level, outside any other item: a declaration, a statement, or a `package` clause or
/// import. Each language's front end says which nodes are items; comments are none, and the attributes, decorators
/// and doc comments before an item are part of it. A change that splits a file moves its items whole.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    /// Its lines, from its first doc comment, decorator or attribute to its end.
    pub lines: Lines,
    /// A digest of its code, its name, attributes and decorators included but not its comments, Python docstrings or
    /// layout: equal for an item moved unchanged and its old self, and changed by an edit to any of its code.
    pub digest: String,
    /// Whether it says only which package the file's code belongs to or which other code it uses: a Go `package`
    /// clause or `import`, a Python `import` or `from ... import`, a Rust `use`, `extern crate` or `mod` without a
    /// body. Such an item goes with the code of its file rather than doing anything of its own.
    pub preamble: bool,
}

/// A function the cognitive-complexity check judges as one ([`SourceFile::functions`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Function {
    /// Its name, qualified by what holds it as its language writes such a path: `C.f` in Python,
    /// `tests::<Fixture as Drop>::drop` in Rust. Two functions of one file may share it.
    pub name: String,
    /// The line of its `def` or `fn`, where a finding on it points.
    pub line: u32,
    /// Its lines, from its first decorator or attribute to its end.
    pub lines: Lines,
    /// What its body does, without its name, where it is, its comments or its layout: equal for two functions whose
    /// bodies are the same code, so that one moved or renamed unchanged matches its old self.
    pub body: String,
    /// What it is, as [`Function::body`] says what its body does, but taking in its decorators or attributes and its
    /// signature as well: equal for two functions that differ at most in their names, comments and layout, so that an
    /// edit to any of its code, a parameter's default, an `async` or a result type included, tells it from its old self.
    pub declaration: String,
    /// Whether it is test code ([`SourceFile::test_lines`]), which the check never judges, though it still pairs
    /// with its base so that a function moved unchanged among the tests keeps its own base.
    pub exempt: bool,
    /// The indexes in [`SourceFile::functions`] of the functions a call in its body may reach, those the functions and
    /// closures it holds make included, as its language resolves a call by name; a call it cannot resolve is left out.
    pub calls: Vec<usize>,
    /// The flow of its body, which [`Flow`] says how the check scores.
    pub flow: Vec<Flow>,
}

/// What breaks the linear flow of a function's body, in G. Ann Campbell's "Cognitive Complexity" (SonarSource, 2017,
/// version 1.7, <https://www.sonarsource.com/docs/CognitiveComplexity.pdf>). Each part holds the flow inside it, in
/// the order it is written; anything that breaks no flow, such as a block or a plain call, is left out and its
/// contents stand in its place.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Flow {
    /// One point: an `if`, a loop, a `match`, an `except`, a ternary; or, without `nesting`, an `else`, an `elif`
    /// or `else if`, or a `break` or `continue` to a label.
    Increment {
        /// Whether it also scores the nesting level it sits at, as an `if` does and an `else` does not.
        nesting: bool,
        /// What it holds at its own level, such as an `if`'s condition or a loop's iterator.
        level: Vec<Flow>,
        /// What it holds one level deeper, such as an `if`'s block or a `match`'s arms.
        nested: Vec<Flow>,
    },
    /// No point, but one level deeper for its body: a closure, a lambda, or a function nested in the judged one.
    Nesting {
        /// Whether it calls itself, which scores a point.
        recursive: bool,
        /// What its body holds, one level deeper than the closure, lambda or function itself.
        body: Vec<Flow>,
    },
    /// A run of `and` and `or` operators read as written, which scores one point for its first operator and one for
    /// each that differs from the one before it.
    Booleans {
        /// The operators, in the order they are written: true for `and`, false for `or`.
        ands: Vec<bool>,
        /// What they join, at the run's level.
        operands: Vec<Flow>,
    },
}

/// A test: a function its language's test runner runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Test {
    /// Its name, qualified as [`Function::name`] is; a test is matched with its old self by it. A subtest, as one Go's
    /// `t.Run` starts, is named after the test holding it, then `/` and its own name: `TestAdd/small`. That own name
    /// may hold a `/` too, so a name alone does not tell a subtest from a sibling named `small/big`.
    pub name: String,
    /// The line of its `def` or `fn`.
    pub line: u32,
    /// Its lines, from its first decorator or attribute to its end.
    pub lines: Lines,
    /// What its body does, as [`Function::body`] says: a test renamed or moved matches its old self by it.
    pub body: String,
    /// Its assertions, in the order they are written.
    pub assertions: Vec<Assertion>,
    /// Whether it is a benchmark, run to measure the code rather than to check it, so that it asserts nothing by
    /// design, as Go's `BenchmarkX`.
    pub is_benchmark: bool,
    /// Where a macro may write it as tests named below its own name, one per parameter set, as rstest does
    /// `adds::case_1` for `adds`: the bytes of its file from its first attribute to its end. A test so named is then
    /// its own, unless a module of its name holds it. None where no macro may, and always in a language whose runner
    /// names parameter sets otherwise, as pytest's `test_add[1]`.
    pub sets_at: Option<Range<usize>>,
}

/// One assertion of a test, or a case of a table of cases its body holds where the front end reads such a case as
/// holding expected values, as lang-go does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Assertion {
    /// The line it starts on.
    pub line: u32,
    /// The assertion as written, every line of it; a finding quotes its [`first_line`].
    pub text: String,
    /// The assertion with every literal blanked, its macro's or method's name included: equal for two assertions that
    /// differ only in their literals.
    pub shape: String,
    /// Its literals, as written, in order; none for one its front end reads as checking no expected value, as a Rust
    /// `?`, whose literals are inputs.
    pub literals: Vec<String>,
    /// The names it reads that the file's top level may bind, each once, in the order they are written: those that
    /// name one of [`SourceFile::constants`] when the file has such a constant. A name the test itself binds anywhere
    /// is not among them. None in a language whose front end follows no constants.
    pub reads: Vec<String>,
}

/// A constant of a file ([`SourceFile::constants`]): a name its top level binds once, to an expression that calls
/// nothing, so that the file itself says what it holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Constant {
    /// The name the file's top level binds, as written.
    pub name: String,
    /// The line its assignment starts on.
    pub line: u32,
    /// The expression assigned to it, without its comments or its layout: equal for two expressions that are the same
    /// code.
    pub expression: String,
}

/// An item that can hold tests ([`SourceFile::test_groups`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TestGroup {
    /// Its own name, as a finding on it names it.
    pub name: String,
    /// The line of its keyword, `mod` or `class`, or its visibility before that.
    pub line: u32,
    /// Its lines, its attributes or decorators included.
    pub lines: Lines,
}

/// Something written in a file that weakens a test ([`SourceFile::weakenings`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Weakening {
    /// The lines its code spans, as [`Weakening::code`] takes it; a finding on it points at the first of them the
    /// change added, or at the first where the change added none but made it all the same, by an edit outside them
    /// that decides it, as one emptying the block of a Go `if err != nil`.
    pub lines: Lines,
    /// Its kind, as [`WeakeningKind`] describes it.
    pub kind: WeakeningKind,
    /// The code that weakens, whole, in a form that only that code has: the attribute or decorator with its
    /// arguments, the call, the clause or the comment. Two writings of the same code that differ only in whitespace
    /// have the same one; a front end may leave out more that does not change what the code does, as lang-go leaves
    /// out comments and lang-python comments, a string's quotes and a list's closing comma, as in [`Test::body`].
    /// test-integrity tells a test's old weakening from a new one by it.
    pub code: String,
    /// The finding's message: what was added and what it does, as "`#[ignore]` added: it skips a test or turns it
    /// off." One that a change can make by an edit outside its lines, as a Go `if err != nil` block emptied, says where
    /// it is in place of that it was added: "`if err != nil {` in `TestOpen`: ...".
    pub message: String,
}

/// What a [`Weakening`] does to a test, the rule of the test-integrity finding it makes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WeakeningKind {
    /// It skips a test or turns it off.
    Skip,
    /// It expects a test to fail, as pytest's `xfail` or unittest's `expectedFailure`: the test still runs, so
    /// never-ran does not take it for a skip. test-integrity names its finding as a [`WeakeningKind::Skip`]'s, so
    /// quality.json's rules are those of a front end that does not tell the two apart.
    ExpectedFailure,
    /// It turns a test off on the platforms whose code is not built, which a spec can ask for.
    PlatformOnly {
        /// The platforms it is sure to keep the test on, so that the test runs there: a Go constraint naming a
        /// toolchain or release tag keeps it on those where it holds for the go tool's default compiler, `gc`, with
        /// cgo and without and whatever its release. Empty where it holds on none that [`Platform`] can name, as a
        /// Rust `cfg(target_os = "none")`.
        kept_on: Platforms,
    },
    /// It throws away the failure that would fail the test.
    SwallowedError,
    /// An assertion that holds whatever the code under test does: its condition a literal that is true, or a
    /// comparison, by equality or an order that holds for equals, of two operands written with the same tokens, neither
    /// holding a call, whose results could differ. A value that is not equal to itself, as a float's NaN, or a type
    /// whose equality is its own code, is not told from one that is.
    Tautology,
}

impl WeakeningKind {
    /// The rule of the finding it makes, without the check's name.
    pub fn rule(self) -> &'static str {
        match self {
            WeakeningKind::Skip | WeakeningKind::ExpectedFailure => "skip",
            WeakeningKind::PlatformOnly { .. } => "platform-only",
            WeakeningKind::SwallowedError => "swallowed-error",
            WeakeningKind::Tautology => "tautology",
        }
    }
}

/// A call that waits a fixed time ([`SourceFile::sleeps`]), such as Python's `time.sleep(0.5)`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sleep {
    /// The lines the call spans, its arguments included.
    pub lines: Lines,
    /// The call as written, from its callee to its closing parenthesis.
    pub call: String,
}

/// A name the file binds: a variable, a parameter, a function, a type and the like.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Binding {
    /// The name bound, as written.
    pub name: String,
    /// The line the name is written on where it is bound.
    pub line: u32,
    /// The column, from 0, in bytes, which orders two bindings of one line.
    pub column: u32,
    /// Whether something else fixes the name, as a trait fixes the names of the fns implementing it, so that the
    /// file's author did not choose it.
    pub fixed: bool,
}

/// One file's import of another module of the same project, as its language's front end resolves it against the
/// whole tree: the edge from the importing file to the imported one in the dependency-cycles check's graph. An
/// import of what the tree does not hold, a third party's, is none.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Import {
    /// The imported module's file, from the tree's top level; never the importing file itself.
    pub module: std::ffi::OsString,
    /// The line of the import, where a finding on it points if the change added it: of the imported name, for a
    /// statement that spans lines.
    pub line: u32,
    /// The lines of the statement that writes the import, both ends included, `line` among them: a change to any of
    /// them, as to the module path of `from a import (` above the name, can change what it imports. Not among them are
    /// the lines that decide whether the import is read at all, as a `#[cfg(test)]` on it or an `if TYPE_CHECKING:`
    /// above it.
    pub statement: std::ops::RangeInclusive<u32>,
    /// Whether the import runs only when a function it sits in is called, as a Python `import` inside a `def`; the
    /// modules depend on each other all the same.
    pub deferred: bool,
}

/// Each source file of one language in a tree, by its path from the tree's top level, with its imports of the tree's
/// other files in the order they are written; a file that imports none of them maps to none.
pub type ImportGraph = std::collections::BTreeMap<std::ffi::OsString, Vec<Import>>;

/// A function, a method or a type a file defines, which a doc can name: what the doc-names check matches the names
/// in docs against. A front end's `definitions` lists those of a file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Definition {
    /// Its name qualified by its module and by the items holding it, one part each, outermost first, as a doc
    /// joins them with `::` or `.`: `["gate", "change", "Change", "new"]` for Rust's `Change::new` in
    /// crates/gate/src/change.rs, `["pkg", "report", "markdown"]` for Python's `markdown` in pkg/report.py. Which
    /// leading parts name the module is each front end's to say; a doc that names it by fewer of them, as
    /// `report.markdown`, names it all the same.
    pub name: Vec<String>,
    /// A digest of its code but its name, its doc comments or docstrings, other comments and layout: equal for a
    /// definition renamed unchanged, or with only those edited, and its old self.
    pub body: String,
}

/// A doc comment or docstring of a file, its text as Markdown reads it: without the comment's markers or the
/// string's quotes, and with the indentation its lines share removed. The front ends' `doc_comments` list a file's.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Doc {
    /// The line, from 1, of the text's first line; its n-th line after that is the file's `line + n`.
    pub line: u32,
    /// The doc's Markdown, its lines joined by `\n`.
    pub text: String,
}

/// `lines` with the whitespace they all open with removed, blank lines not counted, each line kept on its own.
pub fn dedented<'l>(lines: impl Iterator<Item = &'l str> + Clone) -> String {
    let indent = |line: &str| line.len() - line.trim_start().len();
    let shared = lines.clone().filter(|l| !l.trim().is_empty()).map(indent).min().unwrap_or(0);
    let cut: Vec<&str> = lines.map(|l| l.get(shared.min(indent(l))..).unwrap_or(l.trim_start())).collect();
    cut.join("\n")
}

/// `text` with every whitespace character left out: the same for two layouts of code, as for [`Weakening::code`].
pub fn without_whitespace(text: &str) -> String {
    text.chars().filter(|c| !c.is_whitespace()).collect()
}

/// Whether `literal`, a number literal as Python, Rust and Go write it, is zero: `0`, `0.0`, `0e5`, `0x0`, `0_0`; not a
/// suffixed or imaginary one, as `0u8` or `0j`.
pub fn zero(literal: &str) -> bool {
    let digits = literal.replace('_', "");
    let radix = ["0x", "0X", "0o", "0O", "0b", "0B"].iter().find_map(|p| digits.strip_prefix(p));
    match radix {
        Some(rest) => !rest.is_empty() && rest.bytes().all(|b| b == b'0'),
        None => digits.parse::<f64>() == Ok(0.0),
    }
}

/// `text`'s first line, clipped to 160 characters with an ellipsis, as a finding's message quotes code.
pub fn first_line(text: &str) -> String {
    let line = text.split('\n').next().unwrap_or_default();
    if line.chars().count() <= 160 {
        return line.into();
    }
    let mut out: String = line.chars().take(159).collect();
    out.push('…');
    out
}

/// `written`, code of one or more lines, on one line: each line break, with the spaces around it and a backslash
/// ending the line, Python's continuation, becomes one space, or nothing after an opening bracket or before a closing
/// one. A finding quotes a piece of code by its [`first_line`], which is then all of it. A line break inside a string
/// is joined as any other.
pub fn on_one_line(written: &str) -> String {
    let mut out = String::new();
    for line in written.split('\n').map(|line| line.trim().trim_end_matches('\\').trim_end()) {
        let opened = out.ends_with(['(', '[', '{']);
        if !(out.is_empty() || opened || line.starts_with([')', ']', '}'])) {
            out.push(' ');
        }
        out.push_str(line);
    }
    out
}

/// One token of a file's code as the duplicated-blocks check compares it, its language's front end having left out
/// comments and imports. Two runs of tokens with equal shapes are the same code but for the names and literals in
/// them: a name stands for what kind of name it is, a literal for what kind of literal, and every other token for
/// its own text.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct CodeToken {
    /// Equal for two tokens the check takes for the same, as a 64-bit hash: different shapes are different tokens,
    /// but for the rare collision.
    pub shape: u64,
    /// The line, from 1, the token starts on.
    pub line: u32,
}

/// The [`CodeToken::shape`] of a token written as `text` after normalising: 64-bit FNV-1a
/// (<http://www.isthe.com/chongo/tech/comp/fnv/>), so that each front end gives one text one shape.
pub fn token_shape(text: &str) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in text.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn code_of_several_lines_is_joined_with_no_space_inside_a_bracket() {
        let written = "self.assertEqual(\n    f(a),\n    [\n        1,\n        2\n    ],\n    'x' \\\n    'y'\n)";
        assert_eq!(on_one_line(written), "self.assertEqual(f(a), [1, 2], 'x' 'y')");
        assert_eq!(on_one_line("assert a"), "assert a");
    }
}
