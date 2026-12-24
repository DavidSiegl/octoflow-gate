//! The linters the gate runs over the files a tree tracks, and how it reads what they print: ruff, mypy, pymarkdown,
//! shellcheck and actionlint, which print a finding a line, clippy (clippy.rs), golangci-lint (golangci.rs) and
//! gitleaks (gitleaks.rs).

use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::sync::LazyLock;

use regex::bytes::Regex;

use crate::change::{still_held, under_mutmut_state};
use crate::diff::ChangedLines;
use crate::formatters::Formatter;
use crate::glob::Globs;
use crate::process::Finished;
use crate::pytest::truthy;
use crate::report::Finding;
use crate::scratch_directory::in_scratch_directory;
use crate::settings::Settings;
use crate::text;
use crate::tool::{tool_process, JudgedFiles};

/// A linter the gate runs: which judged files it reads, and how it runs over them and reads its findings.
pub struct Linter {
    pub name: &'static str,
    /// Globs of the judged files it reads unless gate.toml gives others ([`Settings::linter_globs`]); the gate does
    /// not run a linter that none of them match.
    globs: &'static [&'static str],
    /// The characters besides `\n` at which the linter ends a line of a file it reads and git does not; a `\r`
    /// counts only where no `\n` follows it. Below one, its line numbers are not git's, or it stops reading, so the
    /// gate refuses a change below one (suppressions::stray_line_ends).
    pub line_ends: &'static [char],
    kind: Kind,
}

/// How a linter runs and what it prints.
#[derive(Clone, Copy)]
enum Kind {
    /// One run over the files, printing a finding a line as `path:line[:col]: detail`.
    Lines {
        /// The command line, given the pyproject.toml whose rules decide, None for the linter's defaults, and the
        /// files it reads. Either way, no other file the tree holds configures the run.
        command: fn(rules: Option<&Path>, files: &[OsString]) -> Vec<OsString>,
        /// Where it runs and how its files are named: true for an empty directory of the gate's own and absolute
        /// paths, for a linter that takes configuration from the directory it runs in whatever it is told; false
        /// for the tree's top level and paths from there.
        apart: bool,
        /// Whether each file gets a run of its own, for a linter whose findings in one file depend on which others
        /// the same run reads. Otherwise one run reads them all. Either way their output is read as one.
        one_by_one: bool,
        /// What follows the location of a finding, fully matched: groups `rule` and `message`, and `severity` where
        /// the linter grades its findings, else the finding is an error. A match without a `message` is a remark on
        /// a finding, not one itself.
        detail: &'static str,
        /// What it reads beside the files it is given, on which what it finds in them can depend
        /// (linters_at_base::new_since_base).
        reads_other: OtherFiles,
        /// Failures the project's settings cure: what a line it prints holds when it fails so, and the clause that
        /// names the settings, true of every failure so matched, whatever is set already. The failed condition quotes
        /// that line whole and ends with the clause.
        cures: &'static [(&'static str, &'static str)],
    },
    /// cargo clippy over the workspaces of the manifests among the files, as [`clippy::run`] runs it.
    Clippy,
    /// golangci-lint over the modules of the go.mod files among the files, as [`golangci::run`] runs it.
    GolangciLint,
    /// gitleaks over a copy of the files, as [`gitleaks::run`] runs it.
    Gitleaks,
    /// A formatter asked what it would rewrite in the files, as [`formatters::run`] runs it.
    Formatter(Formatter),
}

/// What a linter that prints a finding a line reads beside the files it is given.
#[derive(Clone, Copy, PartialEq, Eq)]
enum OtherFiles {
    /// Nothing.
    None,
    /// The Python modules its files import: mypy's types, ruff's first-party imports.
    PythonModules,
    /// The local reusable workflows and actions its workflows use, as actionlint checks a call against them, and the
    /// scripts their `run:` steps source, as the shellcheck it runs on a step follows them; wherever in the tree.
    /// actionlint reads the workflows and actions only where the tree's top holds a `.github/workflows` and a `.git`, a
    /// directory or a file, whatever is in it: observed with actionlint 1.7.12.
    UsedByWorkflows,
}

/// The linters, in the order the gate runs them.
pub static LINTERS: [Linter; 11] = [
    Linter {
        name: "ruff",
        globs: &["**/*.py"],
        line_ends: &['\r'],
        kind: Kind::Lines {
            command: |rules, files| {
                // The rules' `fix` or `fix-only` would have ruff rewrite the tree and report nothing it rewrote.
                let words = ["--output-format", "concise", "--no-cache", "--no-fix", "--no-fix-only"];
                match rules {
                    Some(rules) => argv(&["ruff", "check", "--config"], Some(rules), &words, files),
                    None => argv(&["ruff", "check", "--isolated"], None, &words, files),
                }
            },
            apart: false,
            one_by_one: false,
            detail: r"(?P<rule>[\w-]+):? (?:\[\*\] )?(?P<message>.+)",
            reads_other: OtherFiles::PythonModules,
            cures: &[],
        },
    },
    // What mypy checks is one of its rules where they name it ([`mypy_targets_named`]), since files on its command
    // line would replace those; otherwise, as without rules, it is the files it reads. A configuration file named ""
    // is none at all, and keeps mypy from looking for one: observed with mypy 2.4.0, which has no flag for it. A note
    // elaborates an error; it is not one.
    //
    // mypy stops on two files of one module name outside a package. The gate leaves that a failure rather than pass
    // --explicit-package-bases, which names modules by their path from the top level or `mypy_path`, and so breaks the
    // imports of a src layout, whose `mypy_path` only the project knows. Observed with mypy 2.4.0 where src/pkg/u.py
    // and tests/a/test_a.py import pkg.m and misuse its type: without the flag mypy reports both misuses; with it
    // `Cannot find implementation or library stub for module named "pkg.m"` at each import and neither misuse, or,
    // under `ignore_missing_imports`, nothing at all and exit status 0. So giving it only where names clash would
    // pass type errors mypy never saw.
    Linter {
        name: "mypy",
        globs: &["**/*.py"],
        line_ends: &['\r'],
        kind: Kind::Lines {
            command: |rules, files| {
                // The rules' `pretty` and `show_error_end` would print an error in a form [`findings`] does not read.
                let words = [
                    "--show-column-numbers",
                    "--hide-error-end",
                    "--no-pretty",
                    "--no-error-summary",
                    "--cache-dir",
                    "/dev/null",
                ];
                let files: Vec<OsString> = files.iter().map(|f| as_mypy_file(f)).collect();
                match rules {
                    Some(rules) if mypy_targets_named(rules) => {
                        argv(&["mypy", "--config-file"], Some(rules), &words, &[])
                    }
                    Some(rules) => argv(&["mypy", "--config-file"], Some(rules), &words, &files),
                    None => argv(&["mypy", "--config-file", ""], None, &words, &files),
                }
            },
            apart: false,
            one_by_one: false,
            detail: r"(?P<severity>error): (?P<message>.+?)(?:  \[(?P<rule>[\w-]+)\])?|note: .+",
            reads_other: OtherFiles::PythonModules,
            cures: &[(
                ": error: Duplicate module named ",
                "`explicit_package_bases = true` in `[tool.mypy]`, with `mypy_path` naming the directories imports \
                 start from, can tell apart modules in directories whose names are Python identifiers; where it does \
                 not, have only one of the two checked, by `files`, `packages`, `modules` or `exclude` in \
                 `[tool.mypy]` where that names what mypy checks, else by `[linters] mypy` in `gate.toml`",
            )],
        },
    },
    // pymarkdown adds to the configuration it is given what a pyproject.toml, .pymarkdown, .pymarkdown.yml or
    // .pymarkdown.yaml in its current directory says, and has no flag against it: observed with pymarkdownlnt
    // 0.9.41, in which a tree's own `[tool.pymarkdown]` turned off a rule that the file --config named left on.
    Linter {
        name: "pymarkdown",
        globs: &["**/*.md"],
        line_ends: &['\r'],
        kind: Kind::Lines {
            command: |rules, files| match rules {
                Some(rules) => argv(&["pymarkdown", "--config"], Some(rules), &["--strict-config", "scan"], files),
                None => argv(&["pymarkdown", "--strict-config", "scan"], None, &[], files),
            },
            apart: true,
            one_by_one: false,
            detail: r"(?P<rule>(?:MD|PML)\d+): (?P<message>.+)",
            reads_other: OtherFiles::None,
            cures: &[],
        },
    },
    // shellcheck and actionlint have no table in pyproject.toml, so they run on their defaults: --norc and an empty
    // config file keep a .shellcheckrc or .github/actionlint.yaml, which a change could add, from loosening them.
    // actionlint still parses the latter in a tree with a `.git`, and fails where it cannot.
    Linter {
        name: "shellcheck",
        globs: &["**/*.sh"],
        line_ends: &['\r'],
        kind: Kind::Lines {
            command: |_, files| argv(&["shellcheck", "--norc", "-f", "gcc"], None, &[], files),
            apart: false,
            one_by_one: false,
            detail: r"(?P<severity>error|warning|note): (?P<message>.+) \[(?P<rule>SC\d+)\]",
            reads_other: OtherFiles::None,
            cures: &[],
        },
    },
    // Its YAML parser, ported from libyaml, also ends a line at NEL, U+2028 and U+2029, although YAML 1.2 does not
    // (https://yaml.org/spec/1.2.2/#54-line-break-characters). A run over several workflows reads them at once, and
    // reports a local action it cannot parse, or a reusable workflow it cannot read, at whichever use it came to first,
    // so two runs over one tree can put it in different workflows. A run over one workflow reports it there, though at
    // the use of any of its jobs. Observed with actionlint 1.7.12.
    Linter {
        name: "actionlint",
        globs: &[".github/workflows/*.yml", ".github/workflows/*.yaml"],
        line_ends: &['\r', '\u{85}', '\u{2028}', '\u{2029}'],
        kind: Kind::Lines {
            command: |_, files| {
                let files: Vec<OsString> = files.iter().map(|f| as_actionlint_file(f)).collect();
                argv(&["actionlint", "-config-file", "/dev/null"], None, &[], &files)
            },
            apart: false,
            one_by_one: true,
            detail: r"(?P<message>.+) \[(?P<rule>[\w-]+)\]",
            reads_other: OtherFiles::UsedByWorkflows,
            cures: &[],
        },
    },
    // rustc numbers lines at "\n" alone, though Rust counts a lone "\r", NEL, U+2028 and U+2029 as whitespace:
    // observed with clippy 0.1.99 (rustc 1.99.1), whose finding below a line holding all four was on git's line.
    // Its manifests are among its files only to say which workspaces it lints.
    Linter { name: "clippy", globs: &["**/*.rs", "**/Cargo.toml"], line_ends: &[], kind: Kind::Clippy },
    // The go tool, whose parser golangci-lint's linters share, numbers lines at "\n" alone and reads a "\r" as
    // whitespace (https://go.dev/ref/spec#Tokens). Its go.mod files are among its files only to say which modules it
    // lints.
    Linter { name: "golangci-lint", globs: &["**/*.go", "**/go.mod"], line_ends: &[], kind: Kind::GolangciLint },
    // gitleaks numbers lines at "\n" alone: observed with gitleaks 8.30.1, whose finding below a line holding a "\r",
    // NEL, U+2028 and U+2029 was on git's line.
    Linter { name: "gitleaks", globs: &["**/*"], line_ends: &[], kind: Kind::Gitleaks },
    // The formatters number lines as the linters of their languages do: rustfmt as rustc, ruff's formatter as ruff's
    // linter, gofmt as the go tool.
    Linter { name: "rustfmt", globs: &["**/*.rs"], line_ends: &[], kind: Kind::Formatter(Formatter::Rustfmt) },
    Linter {
        name: "ruff-format",
        globs: &["**/*.py"],
        line_ends: &['\r'],
        kind: Kind::Formatter(Formatter::RuffFormat),
    },
    Linter { name: "gofmt", globs: &["**/*.go"], line_ends: &[], kind: Kind::Formatter(Formatter::Gofmt) },
];

/// The command line of mypy as the gate lints with it, by the pyproject.toml at `rules`, over those of `files`, paths
/// from the top of the tree it is to run in, that it reads by `settings`, or over what the rules name for it to check;
/// None when it reads none of `files`.
pub fn mypy_command(settings: &Settings, rules: &Path, files: &[OsString]) -> Option<Vec<OsString>> {
    let mypy = LINTERS.iter().find(|linter| linter.name == "mypy")?;
    let Kind::Lines { command, .. } = mypy.kind else { return None };
    let read: Vec<OsString> = files.iter().filter(|file| mypy.reads(settings, file)).cloned().collect();
    (!read.is_empty()).then(|| command(Some(rules), &read))
}

/// Whether the pyproject.toml at `rules` names what mypy checks: a `[tool.mypy]` `files`, `packages` or `modules`
/// that is a string with more than whitespace, or another value Python takes for true. mypy 2.4.0 checks those when
/// its command line names nothing, and without any prints its usage and exits 2 (its `main.process_options`); a
/// blank string names nothing to it, though `","` names something. Rules that cannot be read or parsed count as
/// naming it, so that mypy, run on them alone, reports what is wrong with them.
fn mypy_targets_named(rules: &Path) -> bool {
    let Ok(source) = std::fs::read_to_string(rules) else { return true };
    let Ok(whole) = source.parse::<toml::Table>() else { return true };
    let Some(mypy) = whole.get("tool").and_then(|tool| tool.get("mypy")) else { return false };
    let names = |value: &toml::Value| match value {
        toml::Value::String(s) => !text::py_strip(s).is_empty(),
        _ => truthy(value),
    };
    ["files", "packages", "modules"].iter().any(|key| mypy.get(key).is_some_and(names))
}

/// `file`, a path from the tree's top level, as mypy's command line names it: behind `./` where it starts with `-` or
/// `@`, which mypy would read as an option or as a file of more arguments, `--` or not (mypy 2.4.0's parser has
/// `fromfile_prefix_chars="@"`, which argparse applies before it reads `--`; cross-review 84, S1 and R2-1). mypy prints
/// the path without the `./`, so its findings are placed as any other's.
fn as_mypy_file(file: &OsStr) -> OsString {
    match file.as_bytes().first() {
        Some(b'-' | b'@') => Path::new(".").join(file).into_os_string(),
        _ => file.to_owned(),
    }
}

/// `file`, a path from the tree's top level, as actionlint's command line names it: `./-` for a file named `-`, which
/// it reads as standard input when it is given no other, `--` or not. A finding's path loses the `./` as any other's.
fn as_actionlint_file(file: &OsStr) -> OsString {
    match file.as_bytes() {
        b"-" => "./-".into(),
        _ => file.to_owned(),
    }
}

/// `words`, then `path` when given, then `more`, then `--`, then `files`, as an argv. The `--` ends the options, so
/// that a file named like one, as `--stdin-filename=a.py` is to ruff, is still read as a file: every linter here takes
/// it, pymarkdown after `scan`, and mypy with no files after it still checks those its rules name.
fn argv(words: &[&str], path: Option<&Path>, more: &[&str], files: &[OsString]) -> Vec<OsString> {
    let mut out: Vec<OsString> = words.iter().map(OsString::from).collect();
    out.extend(path.map(|p| p.as_os_str().to_owned()));
    out.extend(more.iter().map(OsString::from));
    out.push("--".into());
    out.extend(files.iter().cloned());
    out
}

impl Linter {
    /// Whether the linter reads the file at `path`, by the globs gate.toml gives it, else its own, and for a formatter
    /// also by what it leaves out whatever the globs say ([`Formatter::reads`]).
    pub fn reads(&self, settings: &Settings, path: &OsStr) -> bool {
        static OWN: LazyLock<Vec<Globs>> = LazyLock::new(|| LINTERS.iter().map(|l| Globs::new(l.globs)).collect());
        let own = LINTERS.iter().position(|l| l.name == self.name).map(|k| &OWN[k]);
        let formatter_reads = match self.kind {
            Kind::Formatter(formatter) => formatter.reads(Path::new(path)),
            _ => true,
        };
        formatter_reads && settings.linter_globs(self.name).or(own).is_some_and(|globs| globs.matches(path))
    }

    /// Whether it is one of the linters that print a finding a line: ruff, mypy, pymarkdown, shellcheck and
    /// actionlint, whose run over a copy of the base costs no build (linters_at_base::new_since_base).
    pub fn prints_lines(&self) -> bool {
        matches!(self.kind, Kind::Lines { .. })
    }

    /// Whether it prints a finding a line and reads files beside those it is given, on which what it finds in them
    /// can depend: ruff, mypy and actionlint.
    pub fn reads_other_files(&self) -> bool {
        matches!(self.kind, Kind::Lines { reads_other, .. } if reads_other != OtherFiles::None)
    }

    /// Whether what it finds can depend on files anywhere in the tree, not only on those its globs take: actionlint,
    /// which follows a `uses: ./<path>` to a local workflow or action, provided the tree's top holds a `.git`, and a
    /// `run:` script to the files it sources.
    pub fn reads_any_file(&self) -> bool {
        matches!(self.kind, Kind::Lines { reads_other: OtherFiles::UsedByWorkflows, .. })
    }

    /// Whether it prints a finding a line and reads the Python modules its files import: ruff and mypy.
    pub fn reads_python_modules(&self) -> bool {
        matches!(self.kind, Kind::Lines { reads_other: OtherFiles::PythonModules, .. })
    }

    /// The files of `judged` the linter reads, by `settings`, in byte order, none under mutmut's state, which no
    /// part of the judgement reads, and none the working tree at `root` no longer holds ([`still_held`]), which the
    /// tool could not read.
    pub fn files(&self, root: &Path, judged: &JudgedFiles, settings: &Settings) -> Vec<OsString> {
        judged
            .listed
            .iter()
            .filter(|f| !under_mutmut_state(f))
            .filter(|f| self.reads(settings, f))
            .filter(|f| still_held(root, f))
            .cloned()
            .collect()
    }

    /// The linter's findings over `files`, the judged files it reads ([`Linter::files`]), in the tree whose top
    /// level is `root`, an absolute path, wherever they are, and the failed conditions it caused, each a sentence;
    /// none when it ran as it should. `rules` is the pyproject.toml whose rules decide, an absolute path, for a
    /// linter that takes them: with None such a linter runs on its defaults. `changed`, the lines the change added, is
    /// where a formatter puts the finding for a rewrite that spans lines of both kinds. A linter that is missing,
    /// fails or does not finish within [`crate::process::TOOL_TIMEOUT`] seconds is a condition, as is a directory to
    /// run it in that cannot be made or removed.
    pub fn run(
        &self,
        root: &Path,
        rules: Option<&Path>,
        files: &[OsString],
        judged: &JudgedFiles,
        changed: &ChangedLines,
    ) -> (Vec<Finding>, Vec<String>) {
        let (command, apart, one_by_one, detail, cures) = match self.kind {
            Kind::Lines { command, apart, one_by_one, detail, cures, .. } => {
                (command, apart, one_by_one, detail, cures)
            }
            Kind::Clippy => return crate::clippy::run(self.name, root, files, judged),
            Kind::GolangciLint => return crate::golangci::run(self.name, root, files, judged),
            Kind::Gitleaks => return crate::gitleaks::run(self.name, root, files, judged),
            Kind::Formatter(formatter) => {
                return crate::formatters::run(formatter, self.name, root, rules, files, judged, changed);
            }
        };
        let name = self.name;
        let commands = |files: &[OsString]| -> Vec<Vec<OsString>> {
            match one_by_one {
                true => files.chunks(1).map(|file| command(rules, file)).collect(),
                false => vec![command(rules, files)],
            }
        };
        if !apart {
            return read_runs(name, detail, cures, &commands(files), root, root, judged);
        }
        let files: Vec<OsString> = files.iter().map(|f| root.join(f).into_os_string()).collect();
        in_scratch_directory(name, |dir| read_runs(name, detail, cures, &commands(&files), dir, root, judged))
    }
}

/// What a line-printing linter printed.
struct Printed {
    /// The findings in judged files, in the order printed.
    judged: Vec<Finding>,
    /// Whether it printed a finding in a file that is not judged ([`JudgedFiles::leaves_out`]), as mypy does in one
    /// git ignores that a judged file imports.
    elsewhere: bool,
    /// Whether it printed a line that is neither blank, nor a finding in either kind of file, nor a remark on one: a
    /// summary, a message of its own, or a finding whose file the gate cannot tell.
    unread: bool,
}

/// [`Linter::run`]'s findings and failed conditions for the line-printing linter `name`, run in `cwd` as each of
/// `argvs` in turn: what the runs printed is read as one run's, by `detail` as [`findings`] reads it, against `root`
/// and `judged`, and a failure that one of `cures` matches is worded as [`Kind::Lines`] says. The first run to fail is
/// the last, and the one condition.
fn read_runs(
    name: &str,
    detail: &str,
    cures: &[(&str, &str)],
    argvs: &[Vec<OsString>],
    cwd: &Path,
    root: &Path,
    judged: &JudgedFiles,
) -> (Vec<Finding>, Vec<String>) {
    let mut done = Finished { status: 0, stdout: vec![], stderr: vec![], stopped: false };
    for argv in argvs {
        let argv: Vec<&OsStr> = argv.iter().map(OsString::as_os_str).collect();
        let run = match tool_process(name, &argv, cwd) {
            Err(problem) => return (vec![], vec![problem]),
            Ok(run) => run,
        };
        if !matches!(run.status, 0 | 1) {
            done = run;
            break;
        }
        done.status = done.status.max(run.status);
        done.stdout.extend(run.stdout);
        done.stderr.extend(run.stderr);
    }
    let found = findings(name, detail, &done.stdout, root, judged);
    // Exit status 1 means it found something, any other but 0 that it failed. Findings in files that are not judged
    // account for it only when nothing else was printed, which could be a judged file's finding.
    let accounted_for = !found.judged.is_empty() || (found.elsewhere && !found.unread);
    if done.status == 0 || (done.status == 1 && accounted_for) {
        return (found.judged, vec![]);
    }
    let printed = [done.stderr, done.stdout].concat();
    let printed = text::lossless(&printed);
    let mut lines = printed.split('\n').map(text::py_strip).filter(|l| !l.is_empty());
    let first: String = lines.clone().next().unwrap_or("").chars().take(200).collect();
    if done.status == 1 {
        return (vec![], vec![format!("`{name}` reported findings, but none the gate could read: {first}")]);
    }
    // The line a cure is for need not be the first: mypy prints a warning about its settings before it.
    let cured = lines
        .find_map(|line| cures.iter().find(|(held, _)| line.contains(held)).map(|(_, cure)| format!("{line}; {cure}")));
    (vec![], vec![format!("`{name}` failed with exit status {}: {}", done.status, cured.unwrap_or(first))])
}

/// What the linter `name` printed, `output`, a finding a line whose `detail` is as [`Kind::Lines`] says. A finding's
/// path is made relative to `root`, the tree's top level, and its rule prefixed with the linter's name; one printed on
/// line 0, as actionlint prints a workflow it cannot parse, is on no line. Only `\n` ends a line, so a name holding a
/// carriage return or U+2028 stays whole; a name that is not UTF-8 may be printed as it is, or with U+FFFD for what is
/// not, as [`JudgedFiles`] reads it.
fn findings(name: &str, detail: &str, output: &[u8], root: &Path, judged: &JudgedFiles) -> Printed {
    static AT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?s-u)^(?P<path>[^:]+):(?:(?P<line>[0-9]+):(?:[0-9]+:)?)? (?P<detail>.+)$").expect("valid")
    });
    let detail = Regex::new(&format!("(?s)^(?:{})$", detail.replace(".+", "(?-u:.)+")))
        .expect("a linter's detail is a valid regex");
    let top = [root.as_os_str().as_bytes(), b"/"].concat();
    let mut out = Printed { judged: vec![], elsewhere: false, unread: false };
    for line in output.split(|&b| b == b'\n') {
        // The spaces, tabs and \r of a \r\n at its end only: a name can start with a space, or hold other whitespace,
        // such as U+2028.
        let end = line.iter().rposition(|b| !b" \t\r".contains(b)).map_or(0, |k| k + 1);
        if end == 0 {
            continue;
        }
        let line = &line[..end];
        // A linter run apart names its files by absolute paths, under a root whose own path may hold a colon.
        let line = line.strip_prefix(top.as_slice()).unwrap_or(line);
        let read = AT.captures(line).and_then(|at| detail.captures(at.name("detail")?.as_bytes()).map(|f| (at, f)));
        let Some((at, found)) = read else {
            out.unread = true;
            continue;
        };
        let path = judged.name_of(&at["path"], root);
        let elsewhere = path.is_none() && judged.leaves_out(&at["path"], root);
        out.unread |= path.is_none() && !elsewhere;
        if found.name("message").is_none() {
            continue;
        }
        out.elsewhere |= elsewhere;
        let Some(path) = path else { continue };
        let group = |name: &str| found.name(name).map(|m| text::lossless(m.as_bytes()));
        out.judged.push(Finding {
            path: Some(path),
            line: at.name("line").and_then(|n| std::str::from_utf8(n.as_bytes()).ok()?.parse().ok()).filter(|&n| n > 0),
            severity: group("severity").filter(|s| !s.is_empty()).unwrap_or_else(|| "error".into()),
            rule: match group("rule") {
                Some(rule) if !rule.is_empty() => format!("{name} {rule}"),
                _ => name.to_string(),
            },
            message: text::py_strip(&group("message").unwrap_or_default()).to_string(),
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scratch::ScratchDir;
    use std::os::unix::ffi::OsStringExt;

    fn linter(name: &str) -> &'static Linter {
        LINTERS.iter().find(|l| l.name == name).unwrap()
    }

    /// The findings on judged files in `output`, as the line-reading linter `name` prints them.
    fn read(name: &str, output: &[u8], root: &Path, judged: &JudgedFiles) -> Vec<Finding> {
        let Kind::Lines { detail, .. } = linter(name).kind else { panic!("{name} prints no finding a line") };
        findings(name, detail, output, root, judged).judged
    }

    #[test]
    fn findings_are_read_by_their_location_and_detail() {
        let judged =
            JudgedFiles::new(vec!["a.sh".into(), "d i r/b.sh".into(), OsString::from_vec(b"c\xff.sh".to_vec())]);
        let printed = "a.sh:3:1: warning: Quote this. [SC2086]\r\n\
                       /top/d i r/b.sh:7: error: Bad. [SC1000]\n\
                       c\u{fffd}.sh:1: note: Lossy. [SC2001]\n\
                       elsewhere.sh:1:1: error: X [SC1]\n\
                       In total 3 findings\n";
        let found = read("shellcheck", printed.as_bytes(), Path::new("/top"), &judged);
        let got: Vec<_> =
            found.iter().map(|f| (f.path.clone().unwrap(), f.line, f.severity.as_str(), f.rule.as_str())).collect();
        assert_eq!(
            got,
            [
                (OsString::from("a.sh"), Some(3), "warning", "shellcheck SC2086"),
                (OsString::from("d i r/b.sh"), Some(7), "error", "shellcheck SC1000"),
                (OsString::from_vec(b"c\xff.sh".to_vec()), Some(1), "note", "shellcheck SC2001"),
            ]
        );
        assert_eq!(found[0].message, "Quote this.");
    }

    #[test]
    fn an_absolute_path_is_read_under_a_root_whose_path_holds_a_colon() {
        // pymarkdown runs apart, on absolute paths, which the location's `[^:]+` alone would cut at the root's colon.
        let judged = JudgedFiles::new(vec!["README.md".into()]);
        let found = read("pymarkdown", b"/w/a:b/repo/README.md:3:1: MD047: End", Path::new("/w/a:b/repo"), &judged);
        assert_eq!(fields(&found), [("README.md", Some(3), "error", "pymarkdown MD047", "End")]);
    }

    #[test]
    fn a_finding_printed_on_line_0_is_one_on_no_line() {
        // As actionlint 1.7.12 prints an alias of an anchor the workflow does not have.
        let printed = b".github/workflows/ci.yml:0:0: could not parse as YAML: yaml: unknown anchor 'nope' referenced \
                        [syntax-check]\n";
        let judged = JudgedFiles::new(vec![".github/workflows/ci.yml".into()]);
        let found = read("actionlint", printed, Path::new("/t"), &judged);
        let message = "could not parse as YAML: yaml: unknown anchor 'nope' referenced";
        let rule = "actionlint syntax-check";
        assert_eq!(fields(&found), [(".github/workflows/ci.yml", None, "error", rule, message)]);
    }

    #[test]
    fn a_name_that_starts_with_a_space_is_read_whole() {
        let judged = JudgedFiles::new(vec![" a.py".into(), "a.py".into()]);
        let found = read("mypy", b" a.py:1:1: error: Bad  [misc]\r\n", Path::new("/t"), &judged);
        assert_eq!(fields(&found), [(" a.py", Some(1), "error", "mypy misc", "Bad")]);
    }

    #[test]
    fn a_finding_without_a_severity_is_an_error() {
        let judged = JudgedFiles::new(vec!["README.md".into()]);
        let found = read("pymarkdown", b"README.md:2:1: MD013: Line length", Path::new("/t"), &judged);
        assert_eq!((found[0].severity.as_str(), found[0].rule.as_str()), ("error", "pymarkdown MD013"));
    }

    /// Each finding's path, line, severity, rule and message.
    fn fields(found: &[Finding]) -> Vec<(&str, Option<u32>, &str, &str, &str)> {
        let mut out = vec![];
        for f in found {
            let path = f.path.as_ref().unwrap().to_str().unwrap();
            out.push((path, f.line, f.severity.as_str(), f.rule.as_str(), f.message.as_str()));
        }
        out
    }

    #[test]
    fn ruff_s_rule_is_a_code_or_a_name_before_a_colon_and_its_fix_mark_is_left_out() {
        let judged = JudgedFiles::new(vec!["orchestrator.py".into()]);
        let printed = "orchestrator.py:595:18: F402 Import `field` from line 55 shadowed\n\
                       orchestrator.py:1:8: invalid-syntax: Expected an expression\n\
                       orchestrator.py:6:8: F401 [*] `os` imported but unused\n\
                       build/x.py:1:1: F401 unused\n\
                       Found 4 errors.\n";
        let found = read("ruff", printed.as_bytes(), Path::new("/repo"), &judged);
        assert_eq!(
            fields(&found),
            [
                ("orchestrator.py", Some(595), "error", "ruff F402", "Import `field` from line 55 shadowed"),
                ("orchestrator.py", Some(1), "error", "ruff invalid-syntax", "Expected an expression"),
                ("orchestrator.py", Some(6), "error", "ruff F401", "`os` imported but unused"),
            ]
        );
    }

    #[test]
    fn mypy_s_notes_are_dropped_and_an_error_without_a_code_is_mypy_s_own() {
        let judged = JudgedFiles::new(vec!["orchestrator.py".into()]);
        let printed = "orchestrator.py:594:5: error: Need type annotation for \"tokens\"  [var-annotated]\n\
                       orchestrator.py:594:5: note: See https://x\n\
                       orchestrator.py:7: error: Bad [x] thing\n";
        let found = read("mypy", printed.as_bytes(), Path::new("/repo"), &judged);
        assert_eq!(
            fields(&found),
            [
                ("orchestrator.py", Some(594), "error", "mypy var-annotated", "Need type annotation for \"tokens\""),
                ("orchestrator.py", Some(7), "error", "mypy", "Bad [x] thing"),
            ]
        );
    }

    #[test]
    fn a_name_ruff_prints_lossily_is_not_guessed_between_two_files() {
        let names = [&b"a\xe9.py"[..], b"a\xe8.py"].map(|n| OsString::from_vec(n.to_vec()));
        let printed = "a\u{fffd}.py:1:8: F401 `os` imported but unused\n";
        assert!(read("ruff", printed.as_bytes(), Path::new("/repo"), &JudgedFiles::new(names.to_vec())).is_empty());
    }

    #[test]
    fn mypy_s_targets_are_named_by_files_packages_or_modules_that_are_not_blank() {
        let dir = ScratchDir::new();
        let rules = dir.join("pyproject.toml");
        let cases: [(&str, bool); 13] = [
            ("[project]\nname = \"p\"\n", false),
            ("[tool.mypy]\nstrict = true\n", false),
            ("[tool.mypy]\nfiles = []\npackages = \"\"\n", false),
            ("[tool.ruff]\nfiles = [\"a.py\"]\n", false),
            ("[tool.mypy]\nfiles = \" \"\npackages = \"\\t\"\n", false),
            ("[tool.mypy]\nmodules = \",\"\n", true),
            ("[tool.mypy]\nfiles = [\"\"]\n", true),
            ("[tool.mypy]\nfiles = [\"src\"]\n", true),
            ("[tool.mypy]\nfiles = \"src, tests\"\n", true),
            ("[tool.mypy]\npackages = [\"p\"]\n", true),
            ("[tool.mypy]\nmodules = [\"m\"]\n", true),
            ("[tool.mypy\n", true),
            ("tool = 1\n", false),
        ];
        for (source, named) in cases {
            std::fs::write(&rules, source).unwrap();
            assert_eq!(mypy_targets_named(&rules), named, "{source}");
        }
        std::fs::remove_file(&rules).unwrap();
        assert!(mypy_targets_named(&rules), "rules that cannot be read");
    }

    #[test]
    fn gate_toml_s_globs_replace_a_linter_s_own() {
        let mut settings = Settings::default();
        assert!(linter("actionlint").reads(&settings, OsStr::new(".github/workflows/ci.yml")));
        settings.linters.push(("actionlint".into(), Globs::new::<&str>(&[])));
        assert!(!linter("actionlint").reads(&settings, OsStr::new(".github/workflows/ci.yml")));
    }

    #[test]
    fn a_missing_linter_is_a_condition() {
        let Kind::Lines { detail, .. } = linter("shellcheck").kind else { unreachable!() };
        let kind = Kind::Lines {
            command: |_, _| vec!["gate-no-such-program".into()],
            apart: false,
            one_by_one: false,
            detail,
            reads_other: OtherFiles::None,
            cures: &[],
        };
        let missing = Linter { kind, ..*linter("shellcheck") };
        let none = JudgedFiles::new(vec![]);
        let (found, conditions) = missing.run(Path::new("."), None, &[], &none, &ChangedLines::new());
        assert!(found.is_empty());
        assert_eq!(conditions, ["`shellcheck` is not installed: `gate-no-such-program` is not on PATH."]);
        let argv = [OsStr::new("gate-no-such-program")];
        let problem = tool_process("gate-no-such-program", &argv, Path::new(".")).unwrap_err();
        assert_eq!(problem, "`gate-no-such-program` is not installed: it is not on PATH.");
    }

    #[test]
    fn a_finding_of_pymarkdown_s_own_rules_is_read() {
        let judged = JudgedFiles::new(vec!["a.md".into()]);
        let found = read("pymarkdown", b"a.md:3:1: PML100: Disallowed HTML", Path::new("/t"), &judged);
        assert_eq!(fields(&found), [("a.md", Some(3), "error", "pymarkdown PML100", "Disallowed HTML")]);
    }

    /// The findings of the real linter `name` over `f.py`, holding `source`, by a pyproject.toml of `rules`; the file
    /// must be left as it was.
    fn real_findings(name: &str, rules: &str, source: &str) -> Vec<Finding> {
        let dir = ScratchDir::new();
        let (pyproject, file) = (dir.join("pyproject.toml"), dir.join("f.py"));
        std::fs::write(&pyproject, rules).unwrap();
        std::fs::write(&file, source).unwrap();
        let files = [OsString::from("f.py")];
        let judged = JudgedFiles::new(files.to_vec());
        let (found, failed) = linter(name).run(&dir, Some(&pyproject), &files, &judged, &ChangedLines::new());
        assert_eq!(failed, Vec::<String>::new(), "{rules}");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), source, "{rules}");
        found
    }

    #[test]
    fn rules_that_have_ruff_fix_rewrite_nothing_and_hide_no_finding() {
        for fix in ["fix = true", "fix-only = true"] {
            let found = real_findings("ruff", &format!("[tool.ruff]\n{fix}\n"), "import os\n");
            assert_eq!(fields(&found), [("f.py", Some(1), "error", "ruff F401", "`os` imported but unused")], "{fix}");
        }
    }

    #[test]
    fn rules_that_change_how_mypy_prints_change_no_finding() {
        let source = "def f() -> dict[str, dict[str, dict[str, int]]]:\n    return [\"a long enough list\", 1, 2.0]\n";
        let plain = real_findings("mypy", "[tool.mypy]\n", source);
        assert_eq!((plain.len(), plain[0].rule.as_str()), (1, "mypy return-value"));
        for printed in ["pretty = true", "show_error_end = true"] {
            assert_eq!(real_findings("mypy", &format!("[tool.mypy]\n{printed}\n"), source), plain, "{printed}");
        }
    }
}
