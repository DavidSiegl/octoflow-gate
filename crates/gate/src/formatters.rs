//! The formatters the gate runs as linters (linters::LINTERS): rustfmt, ruff's formatter and gofmt, each asked what it
//! would rewrite in the files it is given, as the working tree holds them. A file's lines that a formatter would
//! rewrite are one finding per hunk of its rewrite, so that a line the change added fails the gate where the
//! formatter would change it, and an older one is only counted.
//!
//! rustfmt takes its rules from the `.rustfmt.toml` or `rustfmt.toml` nearest the file within the tree, and the edition
//! from the file's package, as `cargo fmt` would, but never a configuration outside the tree, as the user's own in
//! `~/.config/rustfmt`, which no change shows, and a module's own even where `cargo fmt` would take its crate root's,
//! so that each file has one form that passes; ruff's formatter from the pyproject.toml whose rules decide, as ruff's
//! linter; gofmt has none, and reads no file the go tool leaves out of a module's packages.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use crate::diff::ChangedLines;
use crate::report::Finding;
use crate::tool::{tool_process, JudgedFiles};

/// Which formatter a linter is.
#[derive(Clone, Copy)]
pub enum Formatter {
    /// `rustfmt --check`, over `.rs` files.
    Rustfmt,
    /// `ruff format --check --diff`, over `.py` files.
    RuffFormat,
    /// `gofmt -d`, over `.go` files.
    Gofmt,
}

/// The runs of a formatter, each its options and the files it is given.
type Runs<'a> = Vec<(Vec<OsString>, Vec<&'a OsString>)>;

/// One rewrite a formatter would make, a hunk of its diff or the line ends of a file, or a line it says it cannot
/// format.
struct Hunk {
    /// The file, as the formatter printed it: absolute from rustfmt, as it was given from ruff and gofmt.
    path: Vec<u8>,
    /// From 1: the lines of the working tree's file the hunk would rewrite or remove, and the two either side of a
    /// line it would insert; those whose line ends it would change; the one line it cannot format.
    lines: BTreeSet<u32>,
    what: What,
}

/// What a formatter says of a [`Hunk`]'s lines.
#[derive(Debug, PartialEq, Eq)]
enum What {
    /// It would rewrite them.
    Rewrite,
    /// It would change only how they end, between `\n` and `\r\n`.
    LineEnds,
    /// It cannot format the line, for the reason held, as it said it.
    Cannot(String),
}

/// The findings of `formatter`, the linter `name`, over `files`, the judged files it reads ([`Formatter::reads`]
/// among them), in the tree whose top level is `root`, and the failed conditions it caused, as linters::Linter::run
/// says. Each hunk of what it would rewrite in one of `files` is one `error` named `name`, at the first of the hunk's
/// lines that `changed`, the lines the change added, holds, else at the hunk's first line, so that the finding is only
/// counted, and so is each line rustfmt says it cannot format (an `error[internal]`, as trailing whitespace it leaves
/// behind), and each file whose line ends alone rustfmt would change, by its `newline_style`; a Rust file is judged
/// by its own edition and configuration alone, never by those of a file that declares it as a module. `rules` is the
/// pyproject.toml whose rules decide, for ruff's formatter; with None it runs on its defaults. A formatter that is
/// missing, does not finish, says it could not read a file, as one that does not parse, or says it would rewrite
/// something and prints nothing the gate can read, is a failed condition quoting what it said. So is each of `files`
/// that [`Formatter::refusal`] refuses, and each `rustfmt.toml` or `Cargo.toml` that may decide a Rust file's settings
/// and cannot be stat'ed ([`rustfmt_config`], [`edition`]), naming it and the error; the formatter is then not run at
/// all.
pub fn run(
    formatter: Formatter,
    name: &str,
    root: &Path,
    rules: Option<&Path>,
    files: &[OsString],
    judged: &JudgedFiles,
    changed: &ChangedLines,
) -> (Vec<Finding>, Vec<String>) {
    let broken: Vec<String> = files
        .iter()
        .filter_map(|f| Some((crate::text::shown_path(f), formatter.refusal(f, judged, root)?)))
        .map(|(f, why)| format!("`{name}` cannot be given `{f}`: {why}"))
        .collect();
    if !broken.is_empty() {
        return (vec![], broken);
    }
    let runs = match formatter.runs(root, rules, files) {
        Ok(runs) => runs,
        Err(unstatable) => {
            let said = format!("`{name}` cannot be run, since its settings may depend on a file it cannot stat");
            return (vec![], unstatable.into_iter().map(|e| format!("{said}: {e}")).collect());
        }
    };
    let mut found = vec![];
    for (options, given) in runs {
        let hunks = match formatter.hunks(name, root, &options, &given) {
            Ok(hunks) => hunks,
            Err(problem) => return (vec![], vec![problem]),
        };
        for hunk in hunks {
            // rustfmt also formats the modules a file declares, by that file's settings; a module among `files` is
            // judged by the run it is given to, with its own.
            let Some(path) = judged.name_of(&hunk.path, root).filter(|p| given.contains(&p)) else { continue };
            found.push(finding(name, path, &hunk, changed));
        }
    }
    // rustfmt reports a module once for each file of its run that declares it, and once as itself.
    found.sort_by(|a, b| (&a.path, a.line).cmp(&(&b.path, b.line)));
    found.dedup_by(|a, b| (&a.path, a.line) == (&b.path, b.line));
    (found, vec![])
}

/// The finding of `name` for `hunk`, of the file `path`: at the first of its lines `changed` holds, else at the first.
fn finding(name: &str, path: OsString, hunk: &Hunk, changed: &ChangedLines) -> Finding {
    let lines = &hunk.lines;
    let (first, last) = (*lines.first().expect("a hunk rewrites a line"), *lines.last().expect("as above"));
    let added = changed.get(&path).and_then(|added| lines.iter().find(|n| added.contains(n)));
    let message = match &hunk.what {
        What::Cannot(why) => format!("cannot format line {first}: {why}"),
        What::LineEnds => "would change the file's line ends".into(),
        What::Rewrite if first == last => format!("would reformat line {first}"),
        What::Rewrite => format!("would reformat lines {first} to {last}"),
    };
    Finding {
        path: Some(path),
        line: Some(*added.unwrap_or(&first)),
        severity: "error".into(),
        rule: name.to_string(),
        message,
    }
}

impl Formatter {
    /// Whether the formatter reads the file at `path`, from the tree's top: gofmt not one the go tool leaves out of a
    /// module's packages, in a `testdata` or `vendor` directory or with a name, its own or a directory's, that starts
    /// with `.` or `_` (https://pkg.go.dev/cmd/go#hdr-Package_lists_and_patterns), where a project keeps Go that need
    /// not parse; the others every file.
    pub fn reads(self, path: &Path) -> bool {
        let file = path.file_name().map(OsStr::as_encoded_bytes).unwrap_or_default();
        let dirs = path.parent().into_iter().flat_map(Path::components).map(|dir| dir.as_os_str().as_encoded_bytes());
        let hidden = |name: &[u8]| name.starts_with(b".") || name.starts_with(b"_");
        let left_out = |dir: &[u8]| dir == b"testdata" || dir == b"vendor" || hidden(dir);
        !matches!(self, Formatter::Gofmt) || !(hidden(file) || dirs.into_iter().any(left_out))
    }

    /// Why the formatter is not given `file`, a judged file by path from `root`, the tree's top level; None when it
    /// may be. A name the formatter's output may not give back as that file's could read as another file's location
    /// there, so that what it would rewrite in one file lands in another: one that holds a line break, the output
    /// being read a line at a time; or a tab, at which [`unified_hunks`] ends a name; or one that prints as another
    /// judged file's, as ruff's formatter prints a name that is not UTF-8 with U+FFFD, `a\xff.py` as `a\u{FFFD}.py`
    /// (gofmt prints it as it is). rustfmt is given no name that is not UTF-8, on which it panics.
    fn refusal(self, file: &OsStr, judged: &JudgedFiles, root: &Path) -> Option<&'static str> {
        let printed = match (self, file.to_str()) {
            (Formatter::Rustfmt, None) => return Some("its name is not UTF-8, which it panics on"),
            (Formatter::RuffFormat, None) => String::from_utf8_lossy(file.as_bytes()).into_owned().into_bytes(),
            _ => file.as_bytes().to_vec(),
        };
        let given_back = !printed.contains(&b'\n')
            && !printed.contains(&b'\t')
            && judged.name_of(&printed, root).is_some_and(|named| named == file);
        (!given_back).then_some("its name, as it prints it, could name another file")
    }

    /// What the formatter, the linter `name`, would rewrite in `given`, run in `root` with `options`, as the hunks it
    /// printed; Err with the failed condition when it is missing, does not finish, fails, or says it would rewrite
    /// something and prints nothing the gate can read.
    fn hunks(self, name: &str, root: &Path, options: &[OsString], given: &[&OsString]) -> Result<Vec<Hunk>, String> {
        // `--` ends the options, for the reason the linters' `argv` (linters.rs) gives.
        let end = OsString::from("--");
        let argv: Vec<&OsStr> =
            options.iter().chain([&end]).chain(given.iter().copied()).map(OsString::as_os_str).collect();
        let done = tool_process(name, &argv, root)?;
        if self.failed(done.status, &done.stderr) {
            return Err(format!("`{name}` failed with exit status {}: {}", done.status, done.said()));
        }
        let hunks: Vec<Hunk> = match self {
            Formatter::Rustfmt => {
                let wants_crlf = options.last().is_some_and(|config| wants_crlf(Path::new(config)));
                let mut hunks = rustfmt_hunks(&done.stdout);
                hunks.extend(rustfmt_line_ends(&done.stdout, wants_crlf));
                hunks.extend(rustfmt_cannot(&done.stderr));
                hunks
            }
            Formatter::RuffFormat | Formatter::Gofmt => unified_hunks(&done.stdout),
        };
        if done.status == 1 && hunks.is_empty() {
            return Err(format!("`{name}` would reformat, but printed nothing the gate could read: {}", done.said()));
        }
        Ok(hunks)
    }

    /// The runs that ask the formatter what it would rewrite in `files`, run in `root`, each its options and the files
    /// it is given: rustfmt one for each pair of edition ([`edition`]) and configuration ([`rustfmt_config`]) among
    /// the files, the others one for all. Err with each file, once, that may decide a file's edition or configuration
    /// and cannot be stat'ed, as those functions say.
    fn runs<'a>(self, root: &Path, rules: Option<&Path>, files: &'a [OsString]) -> Result<Runs<'a>, BTreeSet<String>> {
        let words = |words: &[&str]| -> Vec<OsString> { words.iter().map(OsString::from).collect() };
        match self {
            Formatter::Rustfmt => {
                let mut by_settings: BTreeMap<(String, OsString), Vec<&OsString>> = BTreeMap::new();
                let mut unknown = BTreeSet::new();
                for f in files {
                    match (edition(root, Path::new(f)), rustfmt_config(root, Path::new(f))) {
                        (Ok(edition), Ok(config)) => by_settings.entry((edition, config)).or_default().push(f),
                        (edition, config) => unknown.extend(edition.err().into_iter().chain(config.err())),
                    }
                }
                if !unknown.is_empty() {
                    return Err(unknown);
                }
                let check = |(edition, config): (String, OsString)| {
                    let mut check = words(&["rustfmt", "--check", "--color", "never", "--edition", &edition]);
                    check.extend([OsString::from("--config-path"), config]);
                    check
                };
                Ok(by_settings.into_iter().map(|(settings, given)| (check(settings), given)).collect())
            }
            Formatter::RuffFormat => {
                let mut check = words(&["ruff", "format", "--check", "--diff", "--no-cache"]);
                match rules {
                    Some(rules) => check.extend([OsString::from("--config"), rules.as_os_str().to_owned()]),
                    None => check.push("--isolated".into()),
                }
                Ok(vec![(check, files.iter().collect())])
            }
            Formatter::Gofmt => Ok(vec![(words(&["gofmt", "-d"]), files.iter().collect())]),
        }
    }

    /// Whether a run that exited with `exit_code`, having written `stderr`, failed rather than said what it would
    /// rewrite. Each exits 1 when it would rewrite something. ruff's formatter exits 2 when it fails, and writes a
    /// count of the files it would rewrite to standard error; rustfmt also exits 1 when it fails, and writes an
    /// `error` there then, beside warnings, as for an option of its configuration only nightly takes, but for an
    /// `error[internal]`, a line it cannot format ([`rustfmt_cannot`]); gofmt writes there only why it failed.
    fn failed(self, exit_code: i32, stderr: &[u8]) -> bool {
        let stderr = String::from_utf8_lossy(stderr);
        let found_or_none = matches!(exit_code, 0 | 1);
        match self {
            Formatter::RuffFormat => !found_or_none,
            Formatter::Rustfmt => {
                let error = |l: &str| {
                    let l = l.trim_start().to_ascii_lowercase();
                    l.starts_with("error") && !l.starts_with(RUSTFMT_CANNOT)
                };
                !found_or_none || stderr.lines().any(error)
            }
            Formatter::Gofmt => !found_or_none || !crate::text::py_strip(&stderr).is_empty(),
        }
    }
}

/// The configuration rustfmt takes for the Rust file at `file`, a path relative to `root`: the `.rustfmt.toml` or
/// `rustfmt.toml` nearest above it within the tree, as rustfmt looks for one, the first where a directory holds both;
/// `/dev/null`, none at all, when the tree holds neither there, so that one outside the tree is not read. Err as
/// [`file_at`] says for the first of those names, nearest first, whose stat fails other than for not being there.
fn rustfmt_config(root: &Path, file: &Path) -> Result<OsString, String> {
    for dir in file.ancestors().skip(1) {
        for name in [".rustfmt.toml", "rustfmt.toml"] {
            if file_at(root, &dir.join(name))? {
                return Ok(root.join(dir).join(name).into_os_string());
            }
        }
    }
    Ok("/dev/null".into())
}

/// The edition of the Rust file at `file`, a path relative to `root`: that of the package of the nearest Cargo.toml
/// above it within the tree that has a `[package]` table, read from its workspace's `[workspace.package]` when it says
/// `edition.workspace = true`; "2015", Cargo's own default, when there is none, or when the nearest Cargo.toml cannot
/// be read, which clippy then reports. Err as [`file_at`] says for a Cargo.toml it looks for whose stat fails other
/// than for not being there.
fn edition(root: &Path, file: &Path) -> Result<String, String> {
    // Ok(None) for a directory with no file named Cargo.toml (a dangling link or a directory by that name counting as
    // none), Ok(Some(None)) for one whose Cargo.toml cannot be read or parsed, Err for one whose stat fails otherwise.
    let manifest = |dir: &Path| -> Result<Option<Option<toml::Table>>, String> {
        let at = file_at(root, &dir.join("Cargo.toml"))?;
        Ok(at.then(|| std::fs::read_to_string(root.join(dir).join("Cargo.toml")).ok()?.parse().ok()))
    };
    let mut package = None;
    for dir in file.ancestors().skip(1) {
        match manifest(dir)? {
            None => continue,
            Some(None) => return Ok("2015".into()),
            Some(Some(m)) if m.contains_key("package") => {
                package = Some((dir, m));
                break;
            }
            Some(Some(_)) => continue,
        }
    }
    let Some((dir, package)) = package else { return Ok("2015".into()) };
    let edition = &package["package"].get("edition");
    if let Some(toml::Value::String(e)) = edition {
        return Ok(e.clone());
    }
    let inherited = edition.and_then(|e| e.get("workspace")).and_then(toml::Value::as_bool) == Some(true);
    if !inherited {
        return Ok("2015".into());
    }
    let declared = |m: toml::Table| m.get("workspace")?.get("package")?.get("edition")?.as_str().map(String::from);
    for d in dir.ancestors() {
        if let Some(e) = manifest(d)?.flatten().and_then(declared) {
            return Ok(e);
        }
    }
    Ok("2015".into())
}

/// Whether a file is at `path`, relative to `root`, following symbolic links: false when nothing is there, a dangling
/// link included, or something other than a file is. Err "`path`: error", the path as the report shows it, when its
/// stat fails otherwise, as for a loop of links (ELOOP), an I/O error, or a directory above it without search
/// permission.
fn file_at(root: &Path, path: &Path) -> Result<bool, String> {
    match std::fs::metadata(root.join(path)) {
        Ok(found) => Ok(found.is_file()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(format!("`{}`: {e}", crate::text::shown_path(path.as_os_str()))),
    }
}

/// The hunks of a unified diff, as `ruff format --diff` and `gofmt -d` print one: each file's opens with `--- old` and
/// `+++ new`, the new name being the file's, and each hunk with `@@ -old[,count] +new[,count] @@`, whose counts say
/// where it ends, so that a removed line that reads like a header stays a line.
fn unified_hunks(output: &[u8]) -> Vec<Hunk> {
    let mut out: Vec<Hunk> = vec![];
    let mut path: Option<Vec<u8>> = None;
    let mut lines = output.split(|&b| b == b'\n');
    while let Some(line) = lines.next() {
        if let Some(name) = line.strip_prefix(b"+++ ") {
            // gofmt and ruff name the file as they were given it; a tab would start a timestamp.
            path = Some(name.split(|&b| b == b'\t').next().unwrap_or_default().to_vec());
            continue;
        }
        let (Some(path), Some(header)) = (&path, line.strip_prefix(b"@@ -")) else { continue };
        let Some(header) = hunk_header(header) else { continue };
        let rewritten = hunk_lines(&mut lines, header);
        if !rewritten.is_empty() {
            out.push(Hunk { path: path.clone(), lines: rewritten, what: What::Rewrite });
        }
    }
    out
}

/// The old file's lines that the hunk whose header gave `(old start, old count, new count)` rewrites, as [`Walk`]
/// keeps them, taking its lines from `lines` up to its last, which the counts say.
fn hunk_lines<'a>(
    lines: &mut impl Iterator<Item = &'a [u8]>,
    (old_start, old_count, new_count): (u32, u32, u32),
) -> BTreeSet<u32> {
    let (mut old_left, mut new_left) = (old_count, new_count);
    let mut walk = Walk::at(old_start);
    while old_left + new_left > 0 {
        let Some(line) = lines.next() else { break };
        match line.first() {
            Some(b'-') => old_left = old_left.saturating_sub(1),
            Some(b'+') => new_left = new_left.saturating_sub(1),
            // "\ No newline at end of file" belongs to neither side.
            Some(b'\\') => continue,
            _ => (old_left, new_left) = (old_left.saturating_sub(1), new_left.saturating_sub(1)),
        }
        walk.step(line.first().copied());
    }
    walk.lines
}

/// The old start and count, and the new count, of a hunk header after its `@@ -`: `a[,b] +c[,d] @@…`, a count left
/// out being 1.
fn hunk_header(header: &[u8]) -> Option<(u32, u32, u32)> {
    let text = std::str::from_utf8(header).ok()?;
    let (old, rest) = text.split_once(" +")?;
    let new = rest.split_once(" @@")?.0;
    let range = |r: &str| -> Option<(u32, u32)> {
        match r.split_once(',') {
            Some((start, count)) => Some((start.parse().ok()?, count.parse().ok()?)),
            None => Some((r.parse().ok()?, 1)),
        }
    };
    let ((old_start, old_count), (_, new_count)) = (range(old)?, range(new)?);
    Some((old_start, old_count, new_count))
}

/// The hunks of what `rustfmt --check` prints: each opens with `Diff in <path>:<line>:`, `<line>` the first of the
/// file's lines that it shows, and holds lines that open with `-`, `+` or a space, as a unified diff's do.
fn rustfmt_hunks(output: &[u8]) -> Vec<Hunk> {
    let mut out: Vec<Hunk> = vec![];
    let mut open: Option<(Vec<u8>, Walk)> = None;
    let mut close = |open: Option<(Vec<u8>, Walk)>| {
        if let Some((path, walk)) = open.filter(|(_, w)| !w.lines.is_empty()) {
            out.push(Hunk { path, lines: walk.lines, what: What::Rewrite });
        }
    };
    for line in output.split(|&b| b == b'\n') {
        if let Some((path, start)) = rustfmt_header(line) {
            close(open.take());
            open = Some((path, Walk::at(start)));
        } else if let Some((_, walk)) = open.as_mut() {
            walk.step(line.first().copied());
        }
    }
    close(open);
    out
}

/// The files `rustfmt --check` prints that it would change only the line ends of, `Incorrect newline style in <path>`,
/// each a hunk of the lines that end otherwise than in `\r\n` when `wants_crlf`, else in `\n` alone, as the working
/// tree holds them; of line 1 for a file that cannot be read.
fn rustfmt_line_ends(output: &[u8], wants_crlf: bool) -> Vec<Hunk> {
    let mut out = vec![];
    for path in output.split(|&b| b == b'\n').filter_map(|line| line.strip_prefix(b"Incorrect newline style in ")) {
        let source = std::fs::read(OsStr::from_bytes(path)).unwrap_or_default();
        let ended = source.split_inclusive(|&b| b == b'\n').filter(|line| line.ends_with(b"\n"));
        let wrong = (1..).zip(ended).filter(|(_, line)| line.ends_with(b"\r\n") != wants_crlf).map(|(n, _)| n);
        let mut lines: BTreeSet<u32> = wrong.collect();
        if lines.is_empty() {
            lines.insert(1);
        }
        out.push(Hunk { path: path.to_vec(), lines, what: What::LineEnds });
    }
    out
}

/// Whether the rustfmt configuration at `config` has a file's lines end in `\r\n`: its `newline_style` is `Windows`,
/// which rustfmt takes in any case; its other styles that change line
/// ends want `\n` on the platforms the gate runs on.
fn wants_crlf(config: &Path) -> bool {
    let read = std::fs::read_to_string(config).ok().and_then(|source| source.parse::<toml::Table>().ok());
    read.is_some_and(|table| {
        table
            .get("newline_style")
            .and_then(toml::Value::as_str)
            .is_some_and(|style| style.eq_ignore_ascii_case("Windows"))
    })
}

/// How rustfmt begins what it says of a line it cannot format: `error[internal]: <why>`, then ` --> <path>:<line>:…`.
const RUSTFMT_CANNOT: &str = "error[internal]: ";

/// The lines rustfmt says on standard error, `stderr`, that it cannot format, each a hunk of one line.
fn rustfmt_cannot(stderr: &[u8]) -> Vec<Hunk> {
    let mut out = vec![];
    let mut why: Option<String> = None;
    for line in stderr.split(|&b| b == b'\n') {
        if let Some(said) = line.strip_prefix(RUSTFMT_CANNOT.as_bytes()) {
            why = Some(String::from_utf8_lossy(said).into_owned());
        } else if let Some(why) = why.take() {
            out.extend(rustfmt_location(line).map(|(path, n)| Hunk {
                path,
                lines: [n].into(),
                what: What::Cannot(why),
            }));
        }
    }
    out
}

/// The path and line of a ` --> <path>:<line>:<line>:<column>` line, as rustfmt 1.8 writes it, or ` --> <path>:<line>:
/// <column>`; None for any other.
fn rustfmt_location(line: &[u8]) -> Option<(Vec<u8>, u32)> {
    let mut rest = line.trim_ascii_start().strip_prefix(b"--> ")?;
    let mut numbers = vec![];
    while let Some(colon) = rest.iter().rposition(|&b| b == b':') {
        let Some(n) = std::str::from_utf8(&rest[colon + 1..]).ok().and_then(|n| n.parse::<u32>().ok()) else { break };
        numbers.push(n);
        rest = &rest[..colon];
    }
    (numbers.len() >= 2).then(|| (rest.to_vec(), *numbers.last().expect("two numbers")))
}

/// The path and first line of a `Diff in <path>:<line>:` line; None for any other.
fn rustfmt_header(line: &[u8]) -> Option<(Vec<u8>, u32)> {
    let rest = line.strip_prefix(b"Diff in ")?.strip_suffix(b":")?;
    let colon = rest.iter().rposition(|&b| b == b':')?;
    let start = std::str::from_utf8(&rest[colon + 1..]).ok()?.parse().ok()?;
    Some((rest[..colon].to_vec(), start))
}

/// A walk through a hunk's lines, keeping which of the old file's lines it rewrites.
struct Walk {
    /// From 1: the old file's line the next removed or unchanged line of the hunk is.
    next: u32,
    /// True when the hunk's last line removed one: a `+` line after it replaces what was removed.
    replacing: bool,
    /// From 1: the old file's lines found rewritten so far.
    lines: BTreeSet<u32>,
}

impl Walk {
    /// A walk of a hunk whose first old line is `start`.
    fn at(start: u32) -> Walk {
        Walk { next: start.max(1), replacing: false, lines: BTreeSet::new() }
    }

    /// Takes the hunk's next line, by its first byte: `-` removes the old line; `+` replaces the lines just removed,
    /// or else inserts one between the old line and the one before; anything else keeps the old line.
    fn step(&mut self, first: Option<u8>) {
        match first {
            Some(b'-') => {
                self.lines.insert(self.next);
                self.next += 1;
                self.replacing = true;
            }
            Some(b'+') if self.replacing => {}
            Some(b'+') => self.lines.extend([self.next.saturating_sub(1).max(1), self.next]),
            _ => {
                self.next += 1;
                self.replacing = false;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scratch::ScratchDir;
    use crate::tool::JudgedFiles;

    fn lines(hunk: &Hunk) -> Vec<u32> {
        hunk.lines.iter().copied().collect()
    }

    #[test]
    fn a_unified_hunk_rewrites_the_lines_it_replaces_and_the_two_beside_an_insertion() {
        let diff = b"--- a.py\n+++ a.py\n@@ -1,5 +1,8 @@\n import os\n-x=1\n+\n+x = 1\n y = 2\n\
            -def f( a ):\n-  return a\n+\n+\n+def f(a):\n+    return a\n@@ -9,2 +12,3 @@\n a\n+\n b\n";
        let found: Vec<_> = unified_hunks(diff).iter().map(|h| (h.path.clone(), lines(h))).collect();
        assert_eq!(found, [(b"a.py".to_vec(), vec![2, 4, 5]), (b"a.py".to_vec(), vec![9, 10])]);
    }

    #[test]
    fn a_removed_line_that_reads_like_a_header_stays_in_its_hunk() {
        let diff = b"--- a.go.orig\n+++ a.go\n@@ -3,2 +3,2 @@\n--- x\n+-- x\n y\n@@ -9 +9 @@\n-z\n+ z\n";
        let hunks = unified_hunks(diff);
        let found: Vec<_> = hunks.iter().map(|h| (h.path.as_slice(), lines(h))).collect();
        assert_eq!(found, [(&b"a.go"[..], vec![3]), (&b"a.go"[..], vec![9])]);
    }

    #[test]
    fn a_rustfmt_hunk_starts_at_the_line_its_header_names_after_a_path_that_may_hold_a_colon() {
        let output =
            b"Diff in /r/a:b.rs:7:\n fn ok() {}\n-fn  bad( ) { }\n+fn bad() {}\n \nDiff in /r/c.rs:1:\n-x\n+y\n";
        let found: Vec<_> = rustfmt_hunks(output).iter().map(|h| (h.path.clone(), lines(h))).collect();
        assert_eq!(found, [(b"/r/a:b.rs".to_vec(), vec![8]), (b"/r/c.rs".to_vec(), vec![1])]);
    }

    #[test]
    fn a_line_rustfmt_cannot_format_is_read_from_the_location_after_its_error_after_a_path_that_may_hold_a_colon() {
        let stderr = b"error[internal]: left behind trailing whitespace\n --> /r/a:b.rs:7:7:32\n  |\n\
                       error[internal]: line formatted, but exceeded maximum width\n --> /r/c.rs:3:9\n\
                       warning: rustfmt has failed to format. See previous 2 errors.\n";
        let found: Vec<_> = rustfmt_cannot(stderr).into_iter().map(|h| (h.path.clone(), lines(&h), h.what)).collect();
        let why = |s: &str| What::Cannot(s.to_string());
        let left = why("left behind trailing whitespace");
        let exceeded = why("line formatted, but exceeded maximum width");
        assert_eq!(found, [(b"/r/a:b.rs".to_vec(), vec![7], left), (b"/r/c.rs".to_vec(), vec![3], exceeded)]);
    }

    #[test]
    fn a_finding_lies_at_the_first_added_line_of_its_hunk_else_at_its_first() {
        let hunk = Hunk { path: vec![], lines: [3, 4, 5].into(), what: What::Rewrite };
        let added: ChangedLines = [(OsString::from("a.rs"), [4, 5].into())].into();
        let at = |path: &str| finding("rustfmt", path.into(), &hunk, &added);
        assert_eq!((at("a.rs").line, at("a.rs").message.as_str()), (Some(4), "would reformat lines 3 to 5"));
        assert_eq!(at("b.rs").line, Some(3));
    }

    #[test]
    fn a_file_s_edition_is_its_package_s_or_its_workspace_s_else_2015() {
        let root = ScratchDir::new();
        let put = |path: &str, text: &str| {
            std::fs::create_dir_all(root.join(path).parent().unwrap()).unwrap();
            std::fs::write(root.join(path), text).unwrap();
        };
        put("Cargo.toml", "[workspace]\nmembers = [\"a\", \"b\"]\n\n[workspace.package]\nedition = \"2024\"\n");
        put("a/Cargo.toml", "[package]\nname = \"a\"\nedition = \"2021\"\n");
        put("b/Cargo.toml", "[package]\nname = \"b\"\nedition.workspace = true\n");
        let of = |file: &str| edition(&root, Path::new(file)).unwrap();
        assert_eq!(of("a/src/lib.rs"), "2021");
        assert_eq!(of("b/src/deep/m.rs"), "2024");
        assert_eq!(of("loose.rs"), "2015");
        put("a/inner/Cargo.toml", "[package\n");
        assert_eq!(of("a/inner/src/lib.rs"), "2015");
        std::fs::create_dir_all(root.join("a/gone")).unwrap();
        std::os::unix::fs::symlink("nowhere", root.join("a/gone/Cargo.toml")).unwrap();
        assert_eq!(of("a/gone/m.rs"), "2021");
    }

    #[test]
    fn rustfmt_s_configuration_is_the_nearest_in_the_tree_else_none() {
        let root = ScratchDir::new();
        std::fs::create_dir_all(root.join("a/b")).unwrap();
        std::fs::write(root.join("rustfmt.toml"), "").unwrap();
        std::fs::write(root.join("a/rustfmt.toml"), "").unwrap();
        std::fs::write(root.join("a/.rustfmt.toml"), "").unwrap();
        let config = |root: &Path, file: &str| rustfmt_config(root, Path::new(file)).unwrap();
        assert_eq!(config(&root, "a/b/c.rs"), root.join("a/.rustfmt.toml").into_os_string());
        assert_eq!(config(&root, "d.rs"), root.join("rustfmt.toml").into_os_string());
        let bare = ScratchDir::new();
        assert_eq!(config(&bare, "d.rs"), "/dev/null");
        std::os::unix::fs::symlink("nowhere", bare.join("rustfmt.toml")).unwrap();
        assert_eq!(config(&bare, "d.rs"), "/dev/null");
    }

    /// The conditions of rustfmt over `a/b.rs`, a file it would reformat, in a tree whose `[package]` is at the top and
    /// where `looped`, a path from the top, is a link to itself; and the error stat'ing `looped` gives, as this OS
    /// words it.
    fn rustfmt_with_a_loop_at(looped: &str) -> (Vec<Finding>, Vec<String>, String) {
        let root = ScratchDir::new();
        std::fs::create_dir_all(root.join("a")).unwrap();
        std::fs::write(root.join("Cargo.toml"), "[package]\nname = \"p\"\nedition = \"2021\"\n").unwrap();
        std::fs::write(root.join("a/b.rs"), "fn  main( ) { }\n").unwrap();
        std::os::unix::fs::symlink(Path::new(looped).file_name().unwrap(), root.join(looped)).unwrap();
        let files = [OsString::from("a/b.rs")];
        let judged = JudgedFiles::new(files.to_vec());
        let (found, failed) = run(Formatter::Rustfmt, "rustfmt", &root, None, &files, &judged, &ChangedLines::new());
        (found, failed, std::fs::metadata(root.join(looped)).unwrap_err().to_string())
    }

    #[test]
    fn a_rustfmt_toml_that_cannot_be_stat_ed_is_a_failed_condition_and_rustfmt_is_not_run() {
        let (found, failed, eloop) = rustfmt_with_a_loop_at("a/rustfmt.toml");
        assert!(found.is_empty());
        let said = "`rustfmt` cannot be run, since its settings may depend on a file it cannot stat";
        assert_eq!(failed, [format!("{said}: `a/rustfmt.toml`: {eloop}")]);
    }

    #[test]
    fn a_cargo_toml_that_cannot_be_stat_ed_is_a_failed_condition_and_rustfmt_is_not_run() {
        let (found, failed, eloop) = rustfmt_with_a_loop_at("a/Cargo.toml");
        assert!(found.is_empty());
        let said = "`rustfmt` cannot be run, since its settings may depend on a file it cannot stat";
        assert_eq!(failed, [format!("{said}: `a/Cargo.toml`: {eloop}")]);
    }

    #[test]
    fn a_rustfmt_warning_is_no_failure_and_an_error_is() {
        let warning = b"Warning: can't set `imports_granularity = Crate`, unstable features are only available in \
                        nightly channel.\n";
        assert!(!Formatter::Rustfmt.failed(0, warning));
        assert!(Formatter::Rustfmt.failed(1, b"error: this file contains an unclosed delimiter\n"));
        assert!(Formatter::Rustfmt.failed(1, b"Error: Decoding config file failed:\n"));
        assert!(!Formatter::RuffFormat.failed(1, b"1 file would be reformatted\n"));
        assert!(Formatter::RuffFormat.failed(2, b""));
        assert!(Formatter::Gofmt.failed(1, b"a.go:2:8: expected ')'\n"));
    }

    #[test]
    fn gofmt_leaves_out_what_the_go_tool_does_and_the_others_nothing() {
        let reads = |f: Formatter, path: &str| f.reads(Path::new(path));
        assert!(reads(Formatter::Gofmt, "a/b.go"));
        for left_out in ["a/testdata/b.go", "vendor/x/b.go", "a/.hidden/b.go", "_old/b.go", "_b.go", "a/.b.go"] {
            assert!(!reads(Formatter::Gofmt, left_out), "{left_out}");
        }
        assert!(reads(Formatter::Gofmt, "a/b_test.go"));
        assert!(reads(Formatter::Rustfmt, "a/testdata/b.rs"));
    }
}
