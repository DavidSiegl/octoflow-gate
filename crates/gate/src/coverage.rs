//! Coverage of the lines a change added, from the coverage reports of the tree's tests: Cobertura, such as
//! pytest-cov's coverage.xml and cargo-llvm-cov's `--cobertura`, LCOV, such as cargo-llvm-cov's `--lcov`, and Go's
//! coverage profile, as `go test -coverprofile` writes it.

use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ffi::{OsStr, OsString};
use std::ops::Range;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use crate::languages::GO_MANIFEST;
use crate::paths::{real_path, rel_path};
use crate::sources::{go_module_path, project_dir};
use crate::text::{self, floor_tenth, series};
use crate::xml;
use crate::Unjudged;

/// Coverage below this percent fails the gate once a change has [`MIN_NEW_LINES`] or more new lines to cover; a
/// smaller change is not judged on coverage.
pub const MIN_COVERAGE: f64 = 80.0;
pub const MIN_NEW_LINES: usize = 20;

/// Coverage of the lines a change added: of those lines, how many are coverable and covered, and of the branch
/// outcomes on them, how many are taken.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct NewCoverage {
    /// Added lines any of the reports can cover.
    pub lines: usize,
    /// Of [`NewCoverage::lines`], those some report records as run.
    pub covered_lines: usize,
    /// Branch outcomes on those lines.
    pub conditions: usize,
    /// Of [`NewCoverage::conditions`], those some report records as taken.
    pub covered_conditions: usize,
    /// The changed Python files coverage.py cannot record, whose lines both counts leave out (unmeasured_files).
    pub unmeasured: Vec<OsString>,
}

impl NewCoverage {
    /// (covered conditions + covered lines) / (conditions + lines), in percent; 100 with nothing to cover.
    pub fn percent(&self) -> f64 {
        let total = self.lines + self.conditions;
        if total == 0 {
            return 100.0;
        }
        100.0 * (self.covered_lines + self.covered_conditions) as f64 / total as f64
    }

    /// The quality file's coverage section: how much of the new code is covered, then, by name, the files it could
    /// not measure.
    pub fn sentence(&self) -> String {
        let mut out = if self.lines == 0 {
            "No new lines to cover.".to_string()
        } else {
            let branches = match self.conditions {
                0 => String::new(),
                n => format!(", counting their {n} branch outcomes"),
            };
            format!(
                "{}% of {} new lines to cover{branches}; {} lines are not covered.",
                floor_tenth(self.percent()),
                self.lines,
                self.lines - self.covered_lines
            )
        };
        if !self.unmeasured.is_empty() {
            let named: Vec<String> =
                self.unmeasured.iter().map(|p| format!("`{}`", text::one_line(&text::shown_path(p)))).collect();
            out += &format!(
                "\n\nNot measured: {}; coverage.py records no data for a file whose name is not UTF-8.",
                series(&named, Some(5))
            );
        }
        out
    }

    /// The failed condition this coverage is, None when it does not fail the gate: below [`MIN_COVERAGE`] percent
    /// on [`MIN_NEW_LINES`] or more new lines to cover.
    pub fn condition(&self) -> Option<String> {
        (self.lines >= MIN_NEW_LINES && self.percent() < MIN_COVERAGE).then(|| {
            format!(
                "Coverage of new code is {}%; the gate wants at least {MIN_COVERAGE}% once a change has \
                 {MIN_NEW_LINES} or more new lines to cover.",
                floor_tenth(self.percent()),
            )
        })
    }
}

/// Coverage of the changed lines, `changed` the lines the change added by file as diff::changed_lines gives them,
/// from the coverage `reports`, merged by path and line: a line is coverable when any report lists it, and covered
/// when any report covers it; its branch outcomes are the most any report counts, and the most any report covers.
///
/// A report is Cobertura when it is XML, a Go coverage profile when it starts with its `mode:` line, LCOV otherwise,
/// as [`report_format`] tells them. A Cobertura report's paths are relative to its `<source>` directories, or to
/// `root`, the tree's top, when it lists none; an LCOV report's are as its `SF:` lines give them; a Go profile names a
/// file by its package's import path, which [`go_profile_names`] maps to the tree's paths. A relative path, or
/// source, is taken from the current directory; each is matched to the tree's paths through its real path, so
/// cargo-llvm-cov's report, whose source is its workspace's directory, maps to the tree's paths as long as the tree is
/// where the report was written. A changed line no report lists is not coverable, like a comment. Only the entries of
/// the files the change adds lines to are read.
///
/// Errs when a report cannot be read or parsed: when it is not XML, a Go profile or LCOV, as an empty or truncated
/// one is not; when a Cobertura line of a file the change adds lines to has a number, or on a changed line hits, that
/// is not a whole number; when a DA or BRDA entry of such a file in an LCOV report has a line number that is not a
/// whole number, or on a changed line other fields that cannot be read; when a Go profile has a line that is not a
/// block, or the go.mod of a Go file the change adds lines to cannot be read.
pub fn new_coverage(
    reports: &[PathBuf],
    root: &Path,
    changed: &BTreeMap<OsString, BTreeSet<u32>>,
) -> Result<NewCoverage, Unjudged> {
    // (path, line): (covered, covered outcomes, outcomes)
    let mut merged: HashMap<(OsString, u32), (bool, usize, usize)> = HashMap::new();
    let real_root = real_path(root);
    // Read once, for the first Go profile among the reports.
    let go_names = OnceCell::new();
    for report in reports {
        for entry in changed_line_coverage(report, root, &real_root, changed, &go_names)? {
            let was = merged.entry(entry.at).or_default();
            *was = (was.0 || entry.hit, was.1.max(entry.taken), was.2.max(entry.outcomes));
        }
    }
    Ok(NewCoverage {
        lines: merged.len(),
        covered_lines: merged.values().filter(|(hit, _, _)| *hit).count(),
        conditions: merged.values().map(|(_, _, outcomes)| outcomes).sum(),
        covered_conditions: merged.values().map(|(_, taken, _)| taken).sum(),
        unmeasured: unmeasured_files(changed),
    })
}

/// The lines of `lines` that the coverage report at `report` covers, a line any of its entries ran, by path: of each
/// path of `lines` the report lists a line of, those of its lines the report covers, none perhaps; a path the report
/// lists none of, as one it did not measure, is left out. `root` is the tree the report was written in, and `lines`
/// are by their paths from its top. The report is read as [`new_coverage`] reads one.
///
/// Errs with why, naming the report, as [`new_coverage`] errs on it.
pub fn covered_lines(
    report: &Path,
    root: &Path,
    lines: &BTreeMap<OsString, BTreeSet<u32>>,
) -> Result<BTreeMap<OsString, BTreeSet<u32>>, String> {
    let entries = changed_line_coverage(report, root, &real_path(root), lines, &OnceCell::new()).map_err(|e| e.0)?;
    let mut out: BTreeMap<OsString, BTreeSet<u32>> = BTreeMap::new();
    for entry in entries {
        let covered = out.entry(entry.at.0).or_default();
        if entry.hit {
            covered.insert(entry.at.1);
        }
    }
    Ok(out)
}

/// A changed line as one report covers it or not.
struct LineCoverage {
    /// The path, a key of the change's added lines, and the line.
    at: (OsString, u32),
    hit: bool,
    /// Branch outcomes on the line that were taken, of those there are; 0 of 0 for a line with no branch data.
    taken: usize,
    outcomes: usize,
}

/// Each changed line the report at `report` lists, as [`new_coverage`] reads it and errs. `go_names` holds
/// [`go_profile_names`]' once a Go profile has needed them.
fn changed_line_coverage(
    report: &Path,
    root: &Path,
    real_root: &Path,
    changed: &BTreeMap<OsString, BTreeSet<u32>>,
    go_names: &OnceCell<HashMap<Vec<u8>, OsString>>,
) -> Result<Vec<LineCoverage>, Unjudged> {
    let cannot = |why: String| Unjudged(format!("cannot read the coverage report {}: {why}", report.display()));
    let bytes = std::fs::read(report).map_err(|e| cannot(e.to_string()))?;
    match report_format(&bytes).map_err(cannot)? {
        Report::Xml(text) => {
            let doc = xml::parse(&text).map_err(cannot)?;
            cobertura_lines(&doc, root, real_root, changed).map_err(|e| {
                Unjudged(format!("the coverage report {} has a line it cannot read: {e}", report.display()))
            })
        }
        Report::Lcov(lcov) => lcov_lines(lcov, real_root, changed).map_err(cannot),
        Report::GoProfile(profile) => {
            let names = match go_names.get() {
                Some(names) => names,
                None => {
                    let names = go_profile_names(root, changed).map_err(cannot)?;
                    go_names.get_or_init(|| names)
                }
            };
            go_profile_lines(profile, names, real_root, changed).map_err(cannot)
        }
    }
}

/// A coverage report's content, by its format.
enum Report<'a> {
    /// A Cobertura document's text.
    Xml(String),
    /// An LCOV report's bytes, past any byte-order mark.
    Lcov(&'a [u8]),
    /// A Go coverage profile's bytes, from its `mode:` line.
    GoProfile(&'a [u8]),
}

/// What `bytes`, a coverage report, holds: an XML document when, past a byte-order mark and any whitespace, it
/// starts with `<`, decoded as the mark says, UTF-8 or UTF-16 in either byte order, as XML lets a document say
/// (https://www.w3.org/TR/xml/#sec-guessing), and as UTF-8 without one; a Go coverage profile when, past a UTF-8
/// byte-order mark, it starts with `mode: `, which no LCOV entry does; LCOV otherwise. Errs, with why, on XML that
/// does not decode, or on UTF-16 that is not XML, as LCOV never is.
fn report_format(bytes: &[u8]) -> Result<Report<'_>, String> {
    let utf16 = |rest: &[u8], unit: fn([u8; 2]) -> u16| {
        let (pairs, odd) = rest.as_chunks::<2>();
        if !odd.is_empty() {
            return Err("its UTF-16 has an odd number of bytes".to_string());
        }
        let units: Vec<u16> = pairs.iter().map(|&pair| unit(pair)).collect();
        let text = String::from_utf16(&units).map_err(|e| e.to_string())?;
        match text.trim_start().starts_with('<') {
            true => Ok(Report::Xml(text)),
            false => Err("it is UTF-16, but not XML".to_string()),
        }
    };
    match bytes {
        [0xff, 0xfe, rest @ ..] => utf16(rest, u16::from_le_bytes),
        [0xfe, 0xff, rest @ ..] => utf16(rest, u16::from_be_bytes),
        _ => {
            let rest = bytes.strip_prefix("\u{feff}".as_bytes()).unwrap_or(bytes);
            if rest.starts_with(GO_PROFILE_MODE) {
                return Ok(Report::GoProfile(rest));
            }
            if !rest.trim_ascii_start().starts_with(b"<") {
                return Ok(Report::Lcov(rest));
            }
            Ok(Report::Xml(String::from_utf8(rest.to_vec()).map_err(|e| format!("not UTF-8: {e}"))?))
        }
    }
}

/// The changed lines a Cobertura document lists: each `<line>` of the `<lines>` of each `<class>` whose file, taken
/// from each of the document's sources in turn, or `root` when it lists none, the change adds lines to. Errs, with
/// why, on such a line whose number, or on a changed line hits, is not a whole number.
fn cobertura_lines(
    doc: &xml::Element,
    root: &Path,
    real_root: &Path,
    changed: &BTreeMap<OsString, BTreeSet<u32>>,
) -> Result<Vec<LineCoverage>, String> {
    let mut sources: Vec<PathBuf> = (doc.children_named("sources"))
        .flat_map(|s| s.children_named("source"))
        .map(|s| s.text.trim())
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .collect();
    if sources.is_empty() {
        sources.push(root.to_path_buf());
    }
    let mut out = Vec::new();
    for class in doc.descendants("class") {
        let file = OsStr::new(class.get("filename").unwrap_or(""));
        let Some((path, added)) = changed_file(file, &sources, real_root, changed) else { continue };
        for line in class.children_named("lines").flat_map(|l| l.children_named("line")) {
            let Some(number) = changed_line(line.get("number").unwrap_or(""), added)? else { continue };
            let (taken, outcomes) = match line.get("branch") {
                Some("true") => branch_counts(line.get("condition-coverage").unwrap_or("")),
                _ => (0, 0),
            };
            let hit = py_int(line.get("hits").unwrap_or("0"))? > 0;
            out.push(LineCoverage { at: (path.clone(), number), hit, taken, outcomes });
        }
    }
    Ok(out)
}

/// The tree's path, a key of `changed`, that `file` names from the first of `sources` that names one, and the lines
/// the change adds to it; None when it names none.
fn changed_file<'a>(
    file: &OsStr,
    sources: &[PathBuf],
    real_root: &Path,
    changed: &'a BTreeMap<OsString, BTreeSet<u32>>,
) -> Option<(OsString, &'a BTreeSet<u32>)> {
    sources.iter().find_map(|source| {
        let candidate = rel_path(&real_path(&source.join(file)), real_root).into_os_string();
        changed.get_key_value(&candidate).map(|(path, added)| (path.clone(), added))
    })
}

/// The line numbered `number` when it is among `added`, None when it is not; errs when `number` is not a whole number.
fn changed_line(number: &str, added: &BTreeSet<u32>) -> Result<Option<u32>, String> {
    Ok(u32::try_from(py_int(number)?).ok().filter(|n| added.contains(n)))
}

/// The (taken, outcomes) of a Cobertura `condition-coverage` such as `50% (1/2)`; 0 of 0 when it has none.
fn branch_counts(text: &str) -> (usize, usize) {
    let counts = text.split_once('(').and_then(|(_, rest)| rest.split_once(')')).and_then(|(inside, _)| {
        let (taken, outcomes) = inside.split_once('/')?;
        Some((taken.parse().ok()?, outcomes.parse().ok()?))
    });
    counts.unwrap_or((0, 0))
}

/// `text` as Python's `int()` reads a whole number: surrounding whitespace, a sign, and single underscores between
/// digits allowed. Errs, with why, on anything else, or on a number beyond an i128, which no coverage tool counts to.
fn py_int(text: &str) -> Result<i128, String> {
    let trimmed = text.trim();
    let digits = trimmed.strip_prefix(['+', '-']).unwrap_or(trimmed);
    let groups_ok = digits.split('_').all(|g| !g.is_empty() && g.bytes().all(|b| b.is_ascii_digit()));
    let n = if groups_ok { trimmed.replace('_', "").parse().ok() } else { None };
    n.ok_or_else(|| format!("{text:?} is not a whole number"))
}

/// The changed lines an LCOV report (https://manpages.debian.org/lcov/geninfo.1.en.html, "TRACEFILE FORMAT") lists:
/// each `DA:<line>,<hits>` of each `SF:` record whose file, taken from the current directory, the change adds lines
/// to, with the `BRDA:<line>,<block>,<branch>,<taken>` entries of its line as its branch outcomes, a taken of `-` or
/// 0 one not taken. Errs, with why, when the report holds no record, when an entry is outside a record or a record
/// has no `end_of_record`, as in a truncated report, or on a DA or BRDA entry whose line number it cannot read, or,
/// on a changed line, the rest of whose fields it cannot read.
fn lcov_lines(
    report: &[u8],
    real_root: &Path,
    changed: &BTreeMap<OsString, BTreeSet<u32>>,
) -> Result<Vec<LineCoverage>, String> {
    let here = [PathBuf::from(".")];
    let mut out = Vec::new();
    let mut records = 0;
    // The record being read, from its SF: entry to its end_of_record; None between records.
    let mut record: Option<LcovRecord> = None;
    for raw in report.split(|&b| b == b'\n') {
        let line = raw.strip_suffix(b"\r").unwrap_or(raw);
        let entry = || String::from_utf8_lossy(line).into_owned();
        if let Some(path) = line.strip_prefix(b"SF:") {
            if record.is_some() {
                return Err(format!("a record has no end_of_record before `{}`", entry()));
            }
            records += 1;
            let file = changed_file(OsStr::from_bytes(path), &here, real_root, changed);
            record = Some(LcovRecord { file, ..Default::default() });
        } else if line == b"end_of_record" {
            out.extend(record.take().ok_or("an end_of_record ends no record")?.lines());
        } else if let Some(record) = &mut record {
            record.read(line).map_err(|why| format!("`{}`: {why}", entry()))?;
        } else if !line.trim_ascii().is_empty() && !line.starts_with(b"TN:") {
            return Err(format!("`{}` is outside a record, so this is not LCOV", entry()));
        }
    }
    if record.is_some() {
        return Err("its last record has no end_of_record".into());
    }
    if records == 0 {
        return Err("it holds no LCOV record".into());
    }
    Ok(out)
}

/// What [`lcov_lines`] has read of one LCOV record so far.
#[derive(Default)]
struct LcovRecord<'a> {
    /// The record's file and the lines the change adds to it; None when the change adds no lines to it, so that its
    /// entries are not read.
    file: Option<(OsString, &'a BTreeSet<u32>)>,
    /// Of each added line the record has a DA entry for, whether any of them counts a hit.
    hits: BTreeMap<u32, bool>,
    /// Of each added line the record has BRDA entries for, how many of its branch outcomes were taken, and how many
    /// there are.
    branches: HashMap<u32, (usize, usize)>,
}

impl LcovRecord<'_> {
    /// Adds `line`, an entry of the record, when it is a DA or BRDA entry of an added line; errs, with why, on a DA
    /// or BRDA entry whose line number cannot be read, or, on an added line, the rest of whose fields cannot be.
    fn read(&mut self, line: &[u8]) -> Result<(), String> {
        let Some((_, added)) = self.file else { return Ok(()) };
        // The line's number comes first, and is all that is read of an entry of a line the change did not add.
        if let Some(entry) = line.strip_prefix(b"DA:") {
            let fields: Vec<&[u8]> = entry.split(|&b| b == b',').collect();
            let Some(number) = changed_line(utf8(fields[0])?, added)? else { return Ok(()) };
            let count = utf8(fields.get(1).ok_or("no hit count")?)?;
            *self.hits.entry(number).or_default() |= py_int(count)? > 0;
        } else if let Some(entry) = line.strip_prefix(b"BRDA:") {
            let fields: Vec<&[u8]> = entry.split(|&b| b == b',').collect();
            let Some(number) = changed_line(utf8(fields[0])?, added)? else { return Ok(()) };
            let [_, _, _, taken] = fields[..] else { return Err("not 4 fields".into()) };
            let was = self.branches.entry(number).or_default();
            was.1 += 1;
            was.0 += usize::from(!matches!(utf8(taken)?.trim(), "-" | "0"));
        }
        Ok(())
    }

    /// The coverage of the added lines the record has DA entries for, in line order; none when the change adds no
    /// lines to its file.
    fn lines(self) -> Vec<LineCoverage> {
        let Some((path, _)) = self.file else { return vec![] };
        (self.hits.iter())
            .map(|(&number, &hit)| {
                let (taken, outcomes) = self.branches.get(&number).copied().unwrap_or_default();
                LineCoverage { at: (path.clone(), number), hit, taken, outcomes }
            })
            .collect()
    }
}

/// How a Go coverage profile starts: its first line is `mode: set`, `count` or `atomic`.
const GO_PROFILE_MODE: &[u8] = b"mode: ";

/// The changed lines a Go coverage profile (`go test -coverprofile`, <https://go.dev/blog/cover>) lists, `profile`
/// being its bytes from its `mode:` line, `names` [`go_profile_names`]' of the change. Each later line but another
/// `mode:` line, as profiles joined end to end have, is a block of statements: `<file>:<start>,<end> <statements>
/// <count>`, each place a `<line>.<column>`, the end exclusive. `<file>` is the file's package import path and its
/// name, as [`go_profile_names`] reads it, else a path, absolute or from the current directory, as an LCOV `SF:` line
/// gives one. A line is covered when a block that covers it ([`GoBlock::lines`]) ran (a count above 0). Go counts no
/// branches.
///
/// Errs, with why, when a line after the first is not a block, as in a truncated profile.
fn go_profile_lines(
    profile: &[u8],
    names: &HashMap<Vec<u8>, OsString>,
    real_root: &Path,
    changed: &BTreeMap<OsString, BTreeSet<u32>>,
) -> Result<Vec<LineCoverage>, String> {
    let here = [PathBuf::from(".")];
    // Each file the profile names, as the tree's path and the lines the change adds to it, looked up once.
    let mut files: HashMap<&[u8], Option<(OsString, &BTreeSet<u32>)>> = HashMap::new();
    let mut hits: BTreeMap<(OsString, u32), bool> = BTreeMap::new();
    for (k, raw) in profile.split(|&b| b == b'\n').enumerate().skip(1) {
        let line = raw.strip_suffix(b"\r").unwrap_or(raw);
        if line.is_empty() || line.starts_with(GO_PROFILE_MODE) {
            continue;
        }
        let block = GoBlock::parse(line).ok_or_else(|| {
            format!("its line {} is not a block of a Go coverage profile: `{}`", k + 1, String::from_utf8_lossy(line))
        })?;
        let file = files.entry(block.file).or_insert_with(|| match names.get(block.file) {
            Some(path) => changed.get_key_value(path).map(|(path, added)| (path.clone(), added)),
            None => changed_file(OsStr::from_bytes(block.file), &here, real_root, changed),
        });
        let Some((path, added)) = file else { continue };
        for n in added.range(block.lines()) {
            *hits.entry((path.clone(), *n)).or_default() |= block.count > 0;
        }
    }
    Ok(hits.into_iter().map(|(at, hit)| LineCoverage { at, hit, taken: 0, outcomes: 0 }).collect())
}

/// One block of statements of a Go coverage profile, as [`go_profile_lines`] reads it.
struct GoBlock<'a> {
    /// The file, as the profile names it.
    file: &'a [u8],
    /// (line, column) where the block starts, and where it ends, exclusive.
    start: (u32, u32),
    end: (u32, u32),
    /// How many statements the block holds, as the profile counts them; none in an empty function's.
    statements: u64,
    /// How many times the block ran; 1 for any number of times in a profile of mode `set`.
    count: u64,
}

impl GoBlock<'_> {
    /// The lines it covers: from its start up to its end, its end's line only when it holds some of it (an end column
    /// past 1). Empty, never backwards, for a block of no statements and for one that ends before it starts, which Go
    /// before 1.27 writes for source with `//line` directives, as goyacc's output.
    fn lines(&self) -> Range<u32> {
        let (first, (last, end_column)) = (self.start.0, self.end);
        if self.statements == 0 || self.end < self.start {
            return first..first;
        }
        first..if end_column > 1 { last.saturating_add(1) } else { last }
    }

    /// The block `line` writes, None when it writes none.
    fn parse(line: &[u8]) -> Option<GoBlock<'_>> {
        let number = |field: &[u8]| std::str::from_utf8(field).ok()?.parse::<u64>().ok();
        let position = |field: &[u8]| {
            let (line, column) = field.split_at(field.iter().position(|&b| b == b'.')?);
            Some((u32::try_from(number(line)?).ok()?, u32::try_from(number(&column[1..])?).ok()?))
        };
        // The fields are read from the end, as a file's name may hold a space or a colon.
        let mut fields = line.rsplitn(3, |&b| b == b' ');
        let count = number(fields.next()?)?;
        let statements = number(fields.next()?)?;
        let place = fields.next()?;
        let colon = place.iter().rposition(|&b| b == b':')?;
        let (start, end) = place[colon + 1..].split_at(place[colon + 1..].iter().position(|&b| b == b',')?);
        Some(GoBlock { file: &place[..colon], start: position(start)?, end: position(&end[1..])?, statements, count })
    }
}

/// Each Go file `changed` adds lines to, by the name a Go coverage profile gives it: the module path of the go.mod
/// nearest above it in the working tree at `root`, as its `module` line gives it, then the file's path from the
/// go.mod's directory, as `example.com/calc/sub/sub.go` for `sub/sub.go` of the module `example.com/calc` at the top. A
/// file under no go.mod, or one whose go.mod names no module or cannot be stat'ed, has no such name. Errs, with why,
/// when such a go.mod cannot be read.
fn go_profile_names(
    root: &Path,
    changed: &BTreeMap<OsString, BTreeSet<u32>>,
) -> Result<HashMap<Vec<u8>, OsString>, String> {
    let mut modules: HashMap<PathBuf, Option<Vec<u8>>> = HashMap::new();
    let mut out = HashMap::new();
    for (path, _) in changed.iter().filter(|(p, added)| !added.is_empty() && p.as_bytes().ends_with(b".go")) {
        // One whose go.mod cannot be stat'ed is left without a name, not an error, which would stop the gate before it
        // reports the failed condition that names the go.mod (Sources::unstatable_manifests).
        let Ok(Some(dir)) = project_dir(root, path, GO_MANIFEST) else { continue };
        let module = match modules.get(dir) {
            Some(module) => module.clone(),
            None => {
                let manifest = root.join(dir).join(GO_MANIFEST);
                let read = std::fs::read(&manifest).map_err(|e| format!("cannot read {}: {e}", manifest.display()))?;
                let module = go_module_path(&read);
                modules.insert(dir.to_path_buf(), module.clone());
                module
            }
        };
        let Some(module) = module else { continue };
        let within = rel_path(Path::new(path), dir);
        out.insert([&module[..], b"/", within.as_os_str().as_bytes()].concat(), path.clone());
    }
    Ok(out)
}

/// `field`, a field of an LCOV entry, as text; errs, with why, when it is not UTF-8.
fn utf8(field: &[u8]) -> Result<&str, String> {
    std::str::from_utf8(field).map_err(|e| format!("not UTF-8: {e}"))
}

/// The Python files `changed` adds lines to whose names are not UTF-8, in order: coverage.py collects no data for
/// such a file, so the coverage section names them.
fn unmeasured_files(changed: &BTreeMap<OsString, BTreeSet<u32>>) -> Vec<OsString> {
    (changed.iter())
        .filter(|(path, added)| {
            !added.is_empty() && path.as_bytes().ends_with(b".py") && std::str::from_utf8(path.as_bytes()).is_err()
        })
        .map(|(path, _)| path.clone())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scratch::ScratchDir;

    fn changed(entries: &[(&str, &[u32])]) -> BTreeMap<OsString, BTreeSet<u32>> {
        entries.iter().map(|(p, lines)| (OsString::from(p), lines.iter().copied().collect())).collect()
    }

    /// Writes `text` to the report `name` in `dir`, and returns its path.
    fn write_report(dir: &Path, name: &str, text: impl AsRef<[u8]>) -> PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, text).unwrap();
        path
    }

    #[test]
    fn merges_cobertura_and_lcov_by_path_and_line() {
        let reports = ScratchDir::new();
        let root = ScratchDir::new();
        let cobertura = write_report(
            &reports,
            "c.xml",
            format!(
                "<coverage><sources><source>{}</source></sources><packages><package><classes>\
                 <class filename='a.py'><lines><line number='1' hits='0'/>\
                 <line number='2' hits='1' branch='true' condition-coverage='50% (1/2)'/>\
                 <line number='9' hits='1'/></lines></class></classes></package></packages></coverage>",
                root.display()
            ),
        );
        let lcov = write_report(
            &reports,
            "l.info",
            format!(
                "SF:{}\nDA:1,3\nDA:2,1\nBRDA:2,0,0,1\nBRDA:2,0,1,1\nBRDA:2,0,2,-\nend_of_record\n",
                root.join("a.py").display()
            ),
        );
        let got = new_coverage(&[cobertura, lcov], &root, &changed(&[("a.py", &[1, 2, 3])])).unwrap();
        assert_eq!(
            got,
            NewCoverage { lines: 2, covered_lines: 2, conditions: 3, covered_conditions: 2, unmeasured: vec![] }
        );
    }

    #[test]
    fn cobertura_counts_hits_and_the_branches_of_lines_it_marks_as_branches() {
        let reports = ScratchDir::new();
        let root = ScratchDir::new();
        let report = write_report(
            &reports,
            "cobertura.xml",
            format!(
                "<coverage><sources><source> </source><source>{}</source></sources><packages><package><classes>\
                 <class filename='a.py'><lines><line number='1' hits='0'/>\
                 <line number='2' hits='1' branch='true' condition-coverage='50% (1/2)'/>\
                 <line number='3' hits='1' branch='false' condition-coverage='0% (0/2)'/>\
                 </lines></class></classes></package></packages></coverage>",
                root.display()
            ),
        );
        let got = new_coverage(&[report], &root, &changed(&[("a.py", &[1, 2, 3])])).unwrap();
        assert_eq!(
            got,
            NewCoverage { lines: 3, covered_lines: 2, conditions: 2, covered_conditions: 1, unmeasured: vec![] }
        );
    }

    #[test]
    fn a_cobertura_report_may_start_with_a_byte_order_mark() {
        let reports = ScratchDir::new();
        let root = ScratchDir::new();
        let report = write_report(
            &reports,
            "bom.xml",
            format!(
                "\u{feff}<?xml version='1.0'?><coverage><sources><source>{}</source></sources><packages><package>\
                 <classes><class filename='a.py'><lines><line number='1' hits='1'/></lines></class></classes>\
                 </package></packages></coverage>",
                root.display()
            ),
        );
        let a = changed(&[("a.py", &[1])]);
        let got = new_coverage(std::slice::from_ref(&report), &root, &a).unwrap();
        assert_eq!((got.lines, got.covered_lines), (1, 1));
        // The same document in UTF-16, its byte-order mark first, little-endian and big-endian.
        let text = std::fs::read_to_string(&report).unwrap();
        let text = text.replace("version='1.0'", "version='1.0' encoding='UTF-16'");
        let little: Vec<u8> = text.encode_utf16().flat_map(u16::to_le_bytes).collect();
        let big: Vec<u8> = text.encode_utf16().flat_map(u16::to_be_bytes).collect();
        for (name, utf16) in [("le.xml", little), ("be.xml", big)] {
            let got = new_coverage(&[write_report(&reports, name, utf16)], &root, &a).unwrap();
            assert_eq!((got.lines, got.covered_lines), (1, 1), "{name}");
        }
    }

    #[test]
    fn a_report_that_is_neither_cobertura_nor_whole_lcov_is_an_error() {
        let reports = ScratchDir::new();
        let root = std::env::temp_dir();
        let a = changed(&[("a.py", &[1])]);
        for (name, text) in [
            ("empty", ""),
            ("blank", "\n\n"),
            ("json", "{\"files\": {}}"),
            ("truncated", "SF:a.py\nDA:1,1\n"),
            ("unended", "SF:a.py\nDA:1,1\nSF:b.py\nend_of_record\n"),
            ("stray-end", "end_of_record\n"),
        ] {
            let report = write_report(&reports, name, text);
            assert!(new_coverage(&[report], &root, &a).is_err(), "{name}");
        }
        let report = write_report(&reports, "tn-only-record", "TN:\nSF:x.py\nDA:1,1\nend_of_record\n");
        assert_eq!(new_coverage(&[report], &root, &a).unwrap().lines, 0);
    }

    #[test]
    fn only_the_changed_lines_of_changed_files_are_read() {
        let reports = ScratchDir::new();
        let root = ScratchDir::new();
        let cobertura = write_report(
            &reports,
            "only-changed.xml",
            "<coverage><class filename='other.py'><lines><line number='x' hits='y'/></lines></class>\
             <class filename='a.py'><lines><line number='1' hits='5000000000'/><line number='2' hits='y'/>\
             </lines></class></coverage>",
        );
        let lcov = write_report(
            &reports,
            "only-changed.info",
            format!(
                "SF:{}\nDA:x,y\nBRDA:x\nend_of_record\nSF:{}\nDA:2,y\nDA:3,9000000000\nend_of_record\n",
                root.join("other.py").display(),
                root.join("a.py").display()
            ),
        );
        let a = changed(&[("a.py", &[1, 3])]);
        let got = new_coverage(&[cobertura, lcov], &root, &a).unwrap();
        assert_eq!((got.lines, got.covered_lines), (2, 2));
    }

    #[test]
    fn a_go_profile_names_files_by_their_module_and_covers_the_lines_of_its_blocks() {
        let reports = ScratchDir::new();
        let root = ScratchDir::new();
        std::fs::create_dir_all(root.join("tools/sub")).unwrap();
        std::fs::write(root.join("go.mod"), "// The calculator.\nmodule example.com/calc // a comment\n\ngo 1.22\n")
            .unwrap();
        std::fs::write(root.join("tools/go.mod"), "module \"example.com/tools\"\n").unwrap();
        // Lines 4 to 6 are `if x > 0 {`, its body and its `}`, which the body's block, ending at 6.1, does not hold;
        // 15 is an empty function's, whose block holds no statement. tools/sub/s.go is of the module in tools.
        let profile = "mode: count\n\
                       example.com/calc/t.go:4.2,4.11 1 3\n\
                       example.com/calc/t.go:5.3,6.1 1 0\n\
                       example.com/calc/t.go:9.2,10.12 2 1\n\
                       example.com/calc/t.go:15.11,15.11 0 0\n\
                       example.com/calc/other.go:1.1,9.2 1 0\n\
                       mode: count\n\
                       example.com/tools/sub/s.go:2.2,3.10 1 0\n";
        let report = write_report(&reports, "go.out", profile);
        let changed = changed(&[("t.go", &[4, 5, 6, 7, 10, 15]), ("tools/sub/s.go", &[3])]);
        let got = new_coverage(&[report], &root, &changed).unwrap();
        assert_eq!(
            got,
            NewCoverage { lines: 4, covered_lines: 2, conditions: 0, covered_conditions: 0, unmeasured: vec![] }
        );
    }

    #[test]
    fn a_file_whose_go_mod_cannot_be_stat_ed_has_no_name_in_a_go_profile_and_is_no_error() {
        let root = ScratchDir::new();
        std::fs::create_dir_all(root.join("m")).unwrap();
        std::fs::write(root.join("go.mod"), "module example.com/calc\n").unwrap();
        std::os::unix::fs::symlink("go.mod", root.join("m/go.mod")).unwrap();
        let names = go_profile_names(&root, &changed(&[("m/a.go", &[1]), ("b.go", &[1])])).unwrap();
        // Not example.com/calc/m/a.go, by the go.mod above.
        assert_eq!(names, HashMap::from([(b"example.com/calc/b.go".to_vec(), OsString::from("b.go"))]));
    }

    #[test]
    fn a_go_profile_names_a_file_outside_a_module_by_its_path() {
        let reports = ScratchDir::new();
        let root = ScratchDir::new();
        let profile = format!("mode: set\n{}:1.1,2.5 1 1\n", root.join("a b.go").display());
        let report = write_report(&reports, "go-path.out", profile);
        let got = new_coverage(&[report], &root, &changed(&[("a b.go", &[2])])).unwrap();
        assert_eq!((got.lines, got.covered_lines), (1, 1));
    }

    #[test]
    fn a_go_block_that_ends_before_it_starts_covers_no_line() {
        let reports = ScratchDir::new();
        let root = ScratchDir::new();
        std::fs::write(root.join("go.mod"), "module example.com/a\n").unwrap();
        let profile = "mode: set\nexample.com/a/a.go:9.1,7.2 1 1\nexample.com/a/a.go:9.29,9.4 1 0\n\
                       example.com/a/a.go:8.1,8.5 1 1\n";
        let report = write_report(&reports, "go-back.out", profile);
        let got = new_coverage(&[report], &root, &changed(&[("a.go", &[7, 8, 9])])).unwrap();
        assert_eq!((got.lines, got.covered_lines), (1, 1));
    }

    #[test]
    fn a_go_profile_with_a_line_that_is_no_block_is_an_error() {
        let reports = ScratchDir::new();
        let root = std::env::temp_dir();
        let a = changed(&[("a.go", &[1])]);
        for (name, text) in [
            ("go-cut.out", "mode: set\nexample.com/a/a.go:1.1,2\n"),
            ("go-words.out", "mode: set\nexample.com/a/a.go:1.1,2.1 one 1\n"),
            ("go-place.out", "mode: set\na.go 1 1\n"),
        ] {
            let problem = new_coverage(&[write_report(&reports, name, text)], &root, &a).unwrap_err().0;
            assert!(problem.contains("its line 2 is not a block of a Go coverage profile"), "{name}: {problem}");
        }
    }

    #[test]
    fn whole_numbers_are_python_s() {
        assert_eq!(py_int(" +1_000 "), Ok(1000));
        assert_eq!(py_int("-3"), Ok(-3));
        assert_eq!(py_int("18446744073709551616"), Ok(1 << 64));
        for bad in ["", "_1", "1_", "1__0", "1.0", "x", "+"] {
            assert!(py_int(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn lcov_entries_of_unchanged_lines_are_not_read_past_their_number() {
        let reports = ScratchDir::new();
        let root = ScratchDir::new();
        let file = root.join("a.py");
        let a = changed(&[("a.py", &[1])]);
        let text = format!("SF:{}\nDA:7\nBRDA:7,0,a,b,1\nDA:1,1\nend_of_record\n", file.display());
        let got = new_coverage(&[write_report(&reports, "unchanged.info", &text)], &root, &a).unwrap();
        assert_eq!((got.lines, got.covered_lines), (1, 1));
        let text = format!("SF:{}\nDA:1\nend_of_record\n", file.display());
        assert!(new_coverage(&[write_report(&reports, "changed.info", &text)], &root, &a).is_err());
        let mut text = format!("\u{feff}SF:{}\nDA:7,1,", file.display()).into_bytes();
        text.extend(b"\xff\nBRDA:7,0,\xff,1\nDA:1,1\nend_of_record\n");
        let got = new_coverage(&[write_report(&reports, "not-utf8.info", text)], &root, &a).unwrap();
        assert_eq!((got.lines, got.covered_lines), (1, 1));
    }

    #[test]
    fn an_unreadable_line_is_an_error() {
        let reports = ScratchDir::new();
        let xml = "<coverage><class filename='a.py'><lines><line number='x'/></lines></class></coverage>";
        let report = write_report(&reports, "bad.xml", xml);
        let root = std::env::temp_dir();
        assert!(new_coverage(&[report], &root, &changed(&[("a.py", &[1])])).is_err());
    }

    #[test]
    fn the_sentence_names_what_it_cannot_measure() {
        let c = NewCoverage {
            lines: 20,
            covered_lines: 10,
            conditions: 4,
            covered_conditions: 1,
            unmeasured: vec![OsString::from_vec(b"m\xff.py".to_vec())],
        };
        assert_eq!(
            c.sentence(),
            "45.8% of 20 new lines to cover, counting their 4 branch outcomes; 10 lines are not covered.\n\n\
             Not measured: `m\\xff.py`; coverage.py records no data for a file whose name is not UTF-8."
        );
        assert_eq!(NewCoverage::default().sentence(), "No new lines to cover.");
        assert_eq!(
            c.condition().unwrap(),
            "Coverage of new code is 45.8%; the gate wants at least 80% once a change has 20 or more new lines to \
             cover."
        );
        assert_eq!(NewCoverage { lines: 19, ..c.clone() }.condition(), None);
        let at_the_limit = NewCoverage { lines: 20, covered_lines: 16, conditions: 0, covered_conditions: 0, ..c };
        assert_eq!(at_the_limit.condition(), None);
    }

    use std::os::unix::ffi::OsStringExt;
}
