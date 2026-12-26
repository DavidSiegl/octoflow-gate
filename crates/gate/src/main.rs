//! The `gate` binary: judges the change the git working tree around the current directory makes since a commit, as
//! gate::judge_change does, and writes the quality file, quality.json and, when asked, a SARIF file; or, as `gate
//! init`, writes a starter gate.toml for that tree, as gate::init does.
//!
//! ```text
//! gate --base REV [--config GATE_TOML] [--tests JUNIT]... [--prefixed-tests PREFIX=JUNIT]...
//!      [--coverage XML]... [--out FILE] [--json FILE] [--sarif FILE] [--mutation-budget SECONDS]
//!      [--base-run-budget SECONDS] [--test-reach-budget SECONDS] [--test-contexts COVERAGE] [--python PATH]
//! gate init
//! gate --version
//! ```
//!
//! Exit status 0 for GATE: OK, 1 for GATE: ERROR, 2 when it could not judge the change or the arguments are bad, and
//! 130 for Ctrl-C, SIGTERM or SIGHUP. A change it could not judge still gets a report, GATE: UNJUDGED and why; bad
//! arguments, a report it could not write and 130 leave none. `gate init` exits 0 when it wrote gate.toml,
//! 1 when a gate.toml was there and it wrote nothing, and 2 when the current directory is in no git checkout, it could
//! not write its files, or the arguments are bad.

use std::ffi::{OsStr, OsString};
use std::io::Write;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use gate::{
    catch_interrupt, exit_interrupted, init, interrupted, judge_change, py_strip, real_path, series, shown_path, Given,
    GivenReport, Init, JunitPrefix, Unjudged, UnjudgedReport, Verdict, GATE_VERSION, RULES_FILE,
};

#[cfg(test)]
mod scratch;

/// The exit status for a change the gate could not judge, and for bad arguments.
const EXIT_UNJUDGED: u8 = 2;

const USAGE: &str =
    "usage: gate --base REV [--config FILE] [--coverage XML] [--tests XML] [--prefixed-tests PREFIX=XML]
            [--out FILE] [--json FILE] [--sarif FILE] [--mutation-budget SECONDS] [--base-run-budget SECONDS]
            [--test-reach-budget SECONDS] [--test-contexts COVERAGE] [--python PATH] [--help] [--version]
       gate init";

const HELP: &str = "
Judges the change the git working tree around the current directory makes since --base: by ruff, mypy, pymarkdown,
shellcheck, actionlint, clippy, golangci-lint, gitleaks and the formatters rustfmt, ruff format and gofmt over the files
the repository tracks, the checks test-integrity, test-sleeps, cognitive-complexity, vague-names, duplicated-blocks,
never-ran, slow-tests, surviving-mutants, passes-at-base, misses-change, untested-edit and generated-edit over Python,
Rust and Go, flaky-tests over Python and Go, dependency-cycles, and import-layers when gate.toml has [layers], over
Python and Rust, declared-dependencies over pyproject.toml and Cargo.toml with deptry and cargo-machete, doc-references
over Markdown, doc-names over Markdown and the doc comments of Python, Rust and Go, advisories and licenses over
Cargo.lock, uv.lock and go.mod when gate.toml turns them on, gate.toml's [[test]] commands, the tests and coverage they
report, files committed under mutmut's mutants/, stray line ends, uv.lock, go.mod and go.sum out of step, suppressions
added and edited build configuration. It writes the quality file: GATE: OK or GATE: ERROR on its first line, then the
failed conditions, the findings on lines added since --base, failing tests, coverage of new code, suppressions added
and edited build configuration. Exit status 0 for OK, 1 for ERROR, 2 when it could not judge, the quality file then
GATE: UNJUDGED and why, or when the arguments are bad, writing nothing.
--out FILE also writes quality.json, the same report as data.

gate init writes a starter gate.toml at the top level of the git checkout around the current directory, with a [[test]]
command for each kind of project the files there show (Rust, Python with pytest configured, Go, JavaScript), and for
Rust .config/nextest.toml with the profile its command runs. It never replaces a file, printing `written PATH` or
`kept PATH` for each. Exit status 0 when it wrote gate.toml, 1 when a gate.toml was there and it wrote nothing, 2 on
an error.

options:
  --help                  show this help and exit
  --version               print `gate <version>` and exit
  --base REV              the commit the change is measured from
  --config FILE           a gate.toml whose settings are used instead of those of the tree's own; the rules of
                          ruff, mypy, pymarkdown and mutmut are then those of the pyproject.toml beside FILE, and
                          their defaults when there is none, instead of the tree's own
  --coverage XML          a Cobertura, LCOV or Go (go test -coverprofile) coverage report of the tree; given more
                          than once, the reports are merged by path and line. With --coverage or --tests,
                          gate.toml's [[test]] commands do not run: these reports are what is judged
  --tests XML             a JUnit report of the tree's tests; given more than once, a failing test in any of them
                          counts. With --tests or --coverage, gate.toml's [[test]] commands do not run
  --prefixed-tests PREFIX=XML
                          a report as --tests names, all of it pytest's, whose classnames open with PREFIX and a dot
                          before a test's path in the tree: pytest's --junit-prefix, or the directories from a rootdir
                          above the tree down to its top, joined by dots. A case without it is no test's of the tree.
                          PREFIX ends at the first `=`
  --out FILE              write the quality file here instead of to standard output, and quality.json beside it,
                          its name FILE's with the .md made .json, or with .json added
  --json FILE             write quality.json, the report as data, here; with --out, instead of beside FILE
  --sarif FILE            also write the findings here as SARIF 2.1.0, for a CI or an editor that shows findings from
                          such a file: those that fail the gate as errors, those to weigh as warnings
  --mutation-budget SECONDS
                          the seconds the surviving-mutants check may run mutmut, cargo-mutants and gremlins for, in
                          place of gate.toml's budgets.mutation
  --base-run-budget SECONDS
                          the seconds the passes-at-base check may run the changed tests at the base for, in place
                          of gate.toml's budgets.base-run
  --test-reach-budget SECONDS
                          the seconds the misses-change check may run the changed tests under coverage for, in place
                          of gate.toml's budgets.test-reach
  --test-contexts COVERAGE
                          a coverage.py data file of the tree's test run with a context per test, as
                          `pytest --cov-context=test` writes it: the surviving-mutants check then has mutmut run
                          only the tests it records reaching the changed functions, and the misses-change check
                          reads the changed Python tests' coverage from it rather than running them
  --python PATH           the Python of the judged project, in which its pytest, pytest-randomly and mutmut are
                          installed, in place of gate.toml's python: a path, or a name without a slash for PATH to
                          find. Without either, python3";

/// The command line, parsed: what [`gate_command`] runs.
#[derive(Debug, PartialEq, Eq)]
struct Args {
    base: String,
    given: Given,
    /// Where the quality file goes; None for standard output.
    out: Option<PathBuf>,
    /// Where quality.json goes; None for nowhere. With `out`, never the file `out` names.
    json: Option<PathBuf>,
    /// Where the SARIF file goes; None for nowhere. Never the file `out` or `json` names.
    sarif: Option<PathBuf>,
}

impl Args {
    /// Errs, with the message for after "error: ", when two of the reports would go to one file, under whatever names.
    fn check_reports_apart(&self) -> Result<(), String> {
        let same = |a: &Option<PathBuf>, b: &Option<PathBuf>| {
            a.as_ref().zip(b.as_ref()).is_some_and(|(a, b)| real_path(a) == real_path(b))
        };
        if same(&self.json, &self.out) {
            return Err("--json names the file --out writes".into());
        }
        let others = [(&self.out, "the quality file"), (&self.json, "quality.json")];
        match others.into_iter().find(|(path, _)| same(path, &self.sarif)) {
            Some((_, report)) => Err(format!("--sarif names the file {report} goes to")),
            None => Ok(()),
        }
    }
}

/// What a command line asks for.
#[derive(Debug, PartialEq, Eq)]
enum Asked {
    Run(Box<Args>),
    /// A starter gate.toml for the tree, as gate::init writes it.
    Init,
    Help,
    /// `gate <version>` on standard output, as a release names it and quality.json's gate_version gives it.
    Version,
}

fn main() -> ExitCode {
    if let Err(e) = catch_interrupt() {
        return fail(&format!("cannot catch Ctrl-C, SIGTERM and SIGHUP: {e}"));
    }
    match parse_args(std::env::args_os().skip(1)) {
        Ok(Asked::Run(args)) => gate_command(&args),
        Ok(Asked::Init) => init_command(),
        Ok(Asked::Help) => {
            println!("{USAGE}\n{HELP}");
            ExitCode::SUCCESS
        }
        Ok(Asked::Version) => {
            println!("gate {GATE_VERSION}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("{USAGE}\ngate: error: {e}");
            ExitCode::from(EXIT_UNJUDGED)
        }
    }
}

/// Writes the report judge_change gives for the current directory as `args` says ([`write_report`]) and returns 0
/// for GATE: OK and 1 for GATE: ERROR. A change it could not judge gets an [`UnjudgedReport`] written the same way,
/// with `error: ` and the reason on standard error, and returns [`EXIT_UNJUDGED`]; so does a report that could not be
/// written, saying why on standard error. Ctrl-C, SIGTERM or SIGHUP ends the process (gate::exit_interrupted), having
/// written nothing.
fn gate_command(args: &Args) -> ExitCode {
    let judged = std::env::current_dir()
        .map_err(|e| Unjudged(format!("cannot read the current directory: {e}")))
        .and_then(|cwd| judge_change(&cwd, &args.base, &args.given));
    if interrupted() {
        exit_interrupted();
    }
    let report = match judged {
        Ok(report) => report,
        Err(Unjudged(reason)) => {
            eprintln!("error: {reason}");
            let report = UnjudgedReport { reason };
            if let Err(Unjudged(e)) = write_report(args, &report.markdown(), report.json(), report.sarif()) {
                eprintln!("error: {e}");
            }
            return ExitCode::from(EXIT_UNJUDGED);
        }
    };
    let written = match write_report(args, &report.markdown(), report.json(), report.sarif()) {
        Ok(written) => written,
        Err(Unjudged(e)) => return fail(&e),
    };
    if !written.is_empty() {
        eprintln!("GATE: {}, in {}", report.verdict().word(), series(&written, None));
    }
    ExitCode::from(if report.verdict() == Verdict::Ok { 0 } else { 1 })
}

/// Writes a report's quality file `markdown` to `args.out`, else to standard output, and its quality.json `json` and
/// SARIF file `sarif` to `args.json` and `args.sarif`, where given, all of it or none (write_files). Returns the files
/// written, as shown_path shows them; errs, with the message for after "error: ", when a file or standard output could
/// not be written. Ctrl-C, SIGTERM or SIGHUP while it writes ends the process, as write_files says.
fn write_report(args: &Args, markdown: &str, json: String, sarif: String) -> Result<Vec<String>, Unjudged> {
    let mut contents: Vec<(&Path, String)> = vec![];
    if let Some(out) = &args.out {
        contents.push((out, markdown.to_string()));
    }
    if let Some(path) = &args.json {
        contents.push((path, json));
    }
    if let Some(path) = &args.sarif {
        contents.push((path, sarif));
    }
    write_files(&contents, args.out.is_none().then_some(markdown))?;
    Ok(contents.iter().map(|(path, _)| shown_path(path.as_os_str())).collect())
}

/// Writes a starter gate.toml for the current directory's tree, as gate::init does, printing what it wrote and kept
/// on standard output. Returns 0 when it wrote gate.toml, 1 when one was there and it wrote nothing, and
/// [`EXIT_UNJUDGED`], saying why on standard error, when the current directory is in no git checkout or it could not
/// write its files.
fn init_command() -> ExitCode {
    let started = std::env::current_dir()
        .map_err(|e| Unjudged(format!("cannot read the current directory: {e}")))
        .and_then(|cwd| init(&cwd, &mut std::io::stdout().lock(), &mut std::io::stderr().lock()));
    match started {
        Ok(Init::SettingsWritten) => ExitCode::SUCCESS,
        Ok(Init::SettingsKept) => ExitCode::from(1),
        Err(Unjudged(e)) => {
            eprintln!("gate: error: {e}");
            ExitCode::from(EXIT_UNJUDGED)
        }
    }
}

/// Says `error: ` and `message` on standard error and returns [`EXIT_UNJUDGED`], for a failure that leaves no report.
fn fail(message: &str) -> ExitCode {
    eprintln!("error: {message}");
    ExitCode::from(EXIT_UNJUDGED)
}

/// The command line `argv`, without the program's name: `init` alone, as its first and only argument, or each option
/// as `--name value` or `--name=value`, a single-valued one given twice taking the last; `--help` or `-h`, or
/// `--version`, as an option asks for help or the version, the first of them winning over unknown options and those
/// after it, unless an option before it failed or took it for its value. Errs, with the message for after "error: ",
/// on an unknown or incomplete option, a missing --base, a budget that is not a whole number of seconds of at least 1,
/// --config naming a pyproject.toml, which up to 0.6.0 it took for the rules, --json or --sarif naming a file another
/// of the reports goes to, or `init` followed by anything. It takes no abbreviation of an option's name, and `init`
/// anywhere but first is an unrecognized argument.
fn parse_args(argv: impl IntoIterator<Item = OsString>) -> Result<Asked, String> {
    let mut argv = argv.into_iter().peekable();
    if argv.next_if(|arg| arg == "init").is_some() {
        let after: Vec<String> = argv.map(|arg| shown_path(&arg)).collect();
        return match after.is_empty() {
            true => Ok(Asked::Init),
            false => Err(format!("init takes no arguments, not: {}", after.join(" "))),
        };
    }
    let mut base = None;
    let mut given = Given::default();
    let (mut out, mut json, mut sarif) = (None, None, None);
    let mut unrecognized: Vec<String> = vec![];
    while let Some(arg) = argv.next() {
        let (name, inline) = split_inline(arg);
        let Some(name) = name.to_str().map(str::to_string) else {
            unrecognized.push(shown_path(&name));
            continue;
        };
        let mut value =
            || inline.clone().or_else(|| argv.next()).ok_or_else(|| format!("argument {name}: expected one argument"));
        match name.as_str() {
            "--help" | "-h" => return Ok(Asked::Help),
            "--version" => return Ok(Asked::Version),
            "--base" => {
                let rev = value()?.into_string();
                base = Some(rev.map_err(|rev| format!("argument --base: not UTF-8: {}", shown_path(&rev)))?);
            }
            "--config" => {
                let config = PathBuf::from(value()?);
                if config.file_name() == Some(OsStr::new(RULES_FILE)) {
                    return Err(format!(
                        "argument --config: names the gate's settings, a gate.toml, not a {RULES_FILE}: the rules \
                         are those of the {RULES_FILE} beside it"
                    ));
                }
                given.settings = Some(config);
            }
            "--coverage" => given.coverage.push(value()?.into()),
            "--tests" => given.tests.push(GivenReport { path: value()?.into(), prefix: None }),
            "--prefixed-tests" => {
                given.tests.push(prefixed_report(&value()?).map_err(|e| format!("argument {name}: {e}"))?);
            }
            "--out" => out = Some(PathBuf::from(value()?)),
            "--json" => json = Some(PathBuf::from(value()?)),
            "--sarif" => sarif = Some(PathBuf::from(value()?)),
            "--base-run-budget" => {
                given.base_run_budget = Some(seconds(&value()?).map_err(|e| format!("argument {name}: {e}"))?);
            }
            "--test-reach-budget" => {
                given.test_reach_budget = Some(seconds(&value()?).map_err(|e| format!("argument {name}: {e}"))?);
            }
            "--mutation-budget" => {
                given.mutation_budget = Some(seconds(&value()?).map_err(|e| format!("argument {name}: {e}"))?);
            }
            "--python" => given.python = Some(python(value()?).map_err(|e| format!("argument {name}: {e}"))?.into()),
            "--test-contexts" => given.test_contexts = Some(value()?.into()),
            _ => unrecognized.push(name),
        }
    }
    let base = base.ok_or("the following arguments are required: --base")?;
    if !unrecognized.is_empty() {
        return Err(format!("unrecognized arguments: {}", unrecognized.join(" ")));
    }
    let json = json.or_else(|| out.as_deref().map(json_path_for));
    let args = Args { base, given, out, json, sarif };
    args.check_reports_apart()?;
    Ok(Asked::Run(Box::new(args)))
}

/// `arg` as an option's name and the value it carries after `=`, as in `--name=value`; the whole of `arg` and None
/// when it carries none, as only a long option, one starting `--`, can.
fn split_inline(arg: OsString) -> (OsString, Option<OsString>) {
    let bytes = arg.as_bytes();
    match bytes.iter().position(|&b| b == b'=') {
        Some(k) if bytes.starts_with(b"--") => {
            (OsStr::from_bytes(&bytes[..k]).to_os_string(), Some(OsStr::from_bytes(&bytes[k + 1..]).to_os_string()))
        }
        _ => (arg, None),
    }
}

/// The report `--prefixed-tests` names by `text`, `PREFIX=XML`; errs with why `text` names none.
fn prefixed_report(text: &OsStr) -> Result<GivenReport, String> {
    let shown = shown_path(text);
    let bytes = text.as_bytes();
    let at = bytes.iter().position(|&b| b == b'=').ok_or_else(|| format!("expected PREFIX=XML, not '{shown}'"))?;
    let stated = std::str::from_utf8(&bytes[..at]).map_err(|_| format!("the prefix is not UTF-8: '{shown}'"))?;
    let prefix = JunitPrefix::stated(stated)
        .ok_or_else(|| format!("the prefix must hold more than dots and spaces: '{shown}'"))?;
    Ok(GivenReport { path: OsStr::from_bytes(&bytes[at + 1..]).into(), prefix: Some(prefix) })
}

/// A time budget given on the command line, in whole seconds, at least 1; errs with why `text` is not one.
fn seconds(text: &OsStr) -> Result<u64, String> {
    let shown = shown_path(text);
    let n: i64 = shown.trim().parse().map_err(|_| format!("expected a whole number of seconds, not '{shown}'"))?;
    u64::try_from(n).ok().filter(|&n| n >= 1).ok_or_else(|| format!("must be at least 1, not {n}"))
}

/// `named`, the judged project's Python given on the command line; errs with why it is none when it is blank, as
/// gate.toml's `python` may not be either (Settings::python in src/settings.rs).
fn python(named: OsString) -> Result<OsString, String> {
    match py_strip(&shown_path(&named)).is_empty() {
        true => Err("must be the path or the name of a Python".into()),
        false => Ok(named),
    }
}

/// Where quality.json goes beside the quality file at `out`: `out` with its `.md` made `.json`, or with `.json` added
/// when it does not end in `.md`.
fn json_path_for(out: &Path) -> PathBuf {
    let out = out.as_os_str().as_bytes();
    let stem = out.strip_suffix(b".md").unwrap_or(out);
    PathBuf::from(OsString::from_vec([stem, b".json"].concat()))
}

/// Makes each text the whole contents of the file at its path, for each (path, text) of `contents`, so that each
/// file is written whole or keeps what it held; and writes `stdout`, if given, the quality file, to standard output.
/// A path that names something other than a regular file, such as a pipe or `/dev/null`, holds nothing to keep: its
/// text is written into it, after standard output and before the renames below, and it stays what it is.
///
/// Each file is written aside, then `stdout` is written, and only then are the files renamed into place, so a file
/// or standard output that cannot be written, or Ctrl-C, SIGTERM or SIGHUP before the renames, leaves every file as
/// it was; only a rename that fails after standard output was written or another rename succeeded leaves part of it
/// written. A symlink at a path is followed, so the link stays and its target changes, and an existing file keeps its
/// permissions. Errs naming the file, as given, that cannot be written, or saying standard output could not be.
/// Ctrl-C, SIGTERM or SIGHUP ends the process (gate::exit_interrupted) with every file as it was.
fn write_files(contents: &[(&Path, String)], stdout: Option<&str>) -> Result<(), Unjudged> {
    let cannot_write = |path: &Path, e| Unjudged(format!("cannot write {}: {e}", shown_path(path.as_os_str())));
    // (path as given, its real path, the file written aside)
    let mut aside: Vec<(&Path, PathBuf, PathBuf)> = vec![];
    let (in_place, files): (Vec<_>, Vec<_>) =
        contents.iter().partition(|(path, _)| std::fs::metadata(path).is_ok_and(|m| !m.is_file()));
    let written = write_aside(&files, &mut aside).map_err(|(path, e)| cannot_write(path, e)).and_then(|()| {
        let stop_if_interrupted = || {
            if interrupted() {
                remove_aside(&aside);
                exit_interrupted();
            }
        };
        stop_if_interrupted();
        let printed = stdout.map_or(Ok(()), |text| {
            let mut out = std::io::stdout().lock();
            out.write_all(text.as_bytes())
                .and_then(|()| out.flush())
                .map_err(|e| Unjudged(format!("cannot write the quality file to standard output: {e}")))
        });
        // Before the pipes below, which another program reads.
        stop_if_interrupted();
        let printed = printed.and_then(|()| {
            in_place.iter().try_for_each(|(path, text)| write_in_place(path, text).map_err(|e| cannot_write(path, e)))
        });
        // The signal handler only sets a flag, and write_all retries on EINTR, so a signal that came while a write
        // above blocked (a pipe nobody reads) is seen here or not at all (cross-review 121 R2-1).
        stop_if_interrupted();
        printed?;
        aside.iter().try_for_each(|(given, real, tmp)| std::fs::rename(tmp, real).map_err(|e| cannot_write(given, e)))
    });
    remove_aside(&aside);
    written
}

/// Writes `text` into the pipe or device at `path`, waiting for a pipe's reader to open it and to make room, as a
/// plain write does; but Ctrl-C, SIGTERM or SIGHUP ends the wait, as an error of kind `Interrupted`, where std's
/// writes retry.
fn write_in_place(path: &Path, text: &str) -> std::io::Result<()> {
    use std::os::unix::fs::{FileTypeExt, OpenOptionsExt};
    let is_pipe = std::fs::metadata(path)?.file_type().is_fifo();
    // A pipe no one has open to read refuses a non-blocking open to write with ENXIO.
    let unread = |e: &std::io::Error| is_pipe && e.raw_os_error() == Some(libc::ENXIO);
    let mut options = std::fs::OpenOptions::new();
    options.write(true).custom_flags(libc::O_NONBLOCK);
    let mut file = retried_while(unread, || options.open(path))?;
    let mut left = text.as_bytes();
    while !left.is_empty() {
        match retried_while(|e| e.kind() == std::io::ErrorKind::WouldBlock, || file.write(left))? {
            0 => return Err(std::io::ErrorKind::WriteZero.into()),
            n => left = &left[n..],
        }
    }
    Ok(())
}

/// What `attempt` gives, made again every 20 ms while it errs as `waits` says; an error of kind `Interrupted` once
/// Ctrl-C, SIGTERM or SIGHUP came.
fn retried_while<T>(
    waits: impl Fn(&std::io::Error) -> bool,
    mut attempt: impl FnMut() -> std::io::Result<T>,
) -> std::io::Result<T> {
    loop {
        if interrupted() {
            return Err(std::io::ErrorKind::Interrupted.into());
        }
        match attempt() {
            Err(e) if waits(&e) => std::thread::sleep(std::time::Duration::from_millis(20)),
            done => return done,
        }
    }
}

/// Writes each of `contents` beside its real path, as [`write_files`] does, noting each file written in `aside`;
/// errs with the path, as given, that could not be.
fn write_aside<'a>(
    contents: &[&(&'a Path, String)],
    aside: &mut Vec<(&'a Path, PathBuf, PathBuf)>,
) -> Result<(), (&'a Path, std::io::Error)> {
    for (given, text) in contents {
        let real = real_path(given);
        let tmp = PathBuf::from(OsString::from_vec(
            [real.as_os_str().as_bytes(), format!(".tmp.{}", std::process::id()).as_bytes()].concat(),
        ));
        aside.push((given, real.clone(), tmp.clone()));
        std::fs::write(&tmp, text).map_err(|e| (*given, e))?;
        match std::fs::metadata(&real) {
            Ok(was) => std::fs::set_permissions(&tmp, was.permissions()).map_err(|e| (*given, e))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err((*given, e)),
        }
    }
    Ok(())
}

/// Removes what is left of the files written aside; one renamed into place, or never written, is gone already.
fn remove_aside(aside: &[(&Path, PathBuf, PathBuf)]) {
    for (_, _, tmp) in aside {
        #[expect(
            clippy::let_underscore_must_use,
            reason = "nothing to report: the file is gone, as expected, or a stray the error already reported explains"
        )]
        let _ = std::fs::remove_file(tmp);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<Asked, String> {
        parse_args(args.iter().map(OsString::from))
    }

    fn run(args: &[&str]) -> Args {
        match parse(args) {
            Ok(Asked::Run(args)) => *args,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn config_names_the_settings_and_never_a_pyproject_toml() {
        let args = run(&["--base", "main", "--config", "a/gate.toml", "--config=b/settings"]);
        assert_eq!(args.given.settings, Some("b/settings".into()));
        let err = parse(&["--base", "m", "--config", "b/pyproject.toml"]).unwrap_err();
        assert!(err.starts_with("argument --config: names the gate's settings, a gate.toml, not a pyproject.toml"));
    }

    #[test]
    fn reports_repeat_and_the_json_goes_beside_the_quality_file() {
        let tests = ["--tests", "a.xml", "--prefixed-tests", "unit=b=1.xml", "--tests=c.xml"];
        let args = run(&[&["--base=m", "--coverage", "c.xml", "--out", "q.md"], &tests[..]].concat());
        assert_eq!(args.base, "m");
        let report = |path: &str, prefix| GivenReport { path: path.into(), prefix };
        let expected = [report("a.xml", None), report("b=1.xml", JunitPrefix::stated("unit")), report("c.xml", None)];
        assert_eq!(args.given.tests, expected);
        for (wrong, why) in [("b.xml", "expected PREFIX=XML, not 'b.xml'"), ("=b.xml", "the prefix must hold more")] {
            let err = parse(&["--base", "m", "--prefixed-tests", wrong]).unwrap_err();
            assert!(err.starts_with(&format!("argument --prefixed-tests: {why}")), "{err}");
        }
        assert_eq!(args.given.coverage, [PathBuf::from("c.xml")]);
        assert_eq!(args.json, Some("q.json".into()));
        assert_eq!(run(&["--base", "m", "--out", "q.txt"]).json, Some("q.txt.json".into()));
        assert_eq!(run(&["--base", "m"]).json, None);
        assert_eq!(
            parse(&["--base", "m", "--out", "q.md", "--json", "./q.md"]).unwrap_err(),
            "--json names the file --out writes"
        );
    }

    #[test]
    fn a_sarif_file_goes_only_where_it_is_asked_for_and_never_over_another_report() {
        assert_eq!(run(&["--base", "m", "--out", "q.md"]).sarif, None);
        assert_eq!(run(&["--base", "m", "--sarif=q.sarif"]).sarif, Some("q.sarif".into()));
        for (args, report) in [
            (&["--out", "q.md", "--sarif", "./q.md"][..], "the quality file"),
            (&["--out", "q.md", "--sarif", "q.json"], "quality.json"),
            (&["--json", "a", "--sarif", "a"], "quality.json"),
        ] {
            let err = parse(&[&["--base", "m"], args].concat()).unwrap_err();
            assert_eq!(err, format!("--sarif names the file {report} goes to"), "{args:?}");
        }
    }

    #[test]
    fn bad_arguments_are_refused_and_help_is_asked_for() {
        assert_eq!(parse(&[]).unwrap_err(), "the following arguments are required: --base");
        assert_eq!(parse(&["--base"]).unwrap_err(), "argument --base: expected one argument");
        assert_eq!(parse(&["--base", "m", "--bogus"]).unwrap_err(), "unrecognized arguments: --bogus");
        assert_eq!(
            parse(&["--base", "m", "--mutation-budget", "0"]).unwrap_err(),
            "argument --mutation-budget: must be at least 1, not 0"
        );
        assert_eq!(
            parse(&["--base", "m", "--base-run-budget", "1.5"]).unwrap_err(),
            "argument --base-run-budget: expected a whole number of seconds, not '1.5'"
        );
        assert_eq!(run(&["--base", "m", "--base-run-budget", "7"]).given.base_run_budget, Some(7));
        assert_eq!(run(&["--base", "m", "--mutation-budget", "5"]).given.mutation_budget, Some(5));
        assert_eq!(run(&["--base", "m", "--test-reach-budget", "9"]).given.test_reach_budget, Some(9));
        assert_eq!(
            parse(&["--base", "m", "--test-reach-budget", "0"]).unwrap_err(),
            "argument --test-reach-budget: must be at least 1, not 0"
        );
        assert_eq!(run(&["--base", "m", "--python=.venv/bin/python"]).given.python, Some(".venv/bin/python".into()));
        assert_eq!(
            parse(&["--base", "m", "--python", " "]).unwrap_err(),
            "argument --python: must be the path or the name of a Python"
        );
        assert_eq!(
            parse(&["--base", "m", "--python="]).unwrap_err(),
            "argument --python: must be the path or the name of a Python"
        );
        assert_eq!(run(&["--base", "m", "--test-contexts", ".coverage"]).given.test_contexts, Some(".coverage".into()));
        assert_eq!(
            parse(&["--base", "m", "--rust-syntax", "x"]).unwrap_err(),
            "unrecognized arguments: --rust-syntax x"
        );
        assert_eq!(parse(&["--base", "m", "-x", "y"]).unwrap_err(), "unrecognized arguments: -x y");
        assert_eq!(parse(&["--base", "m", "x=y"]).unwrap_err(), "unrecognized arguments: x=y");
        assert_eq!(parse(&["--bogus", "--help"]), Ok(Asked::Help));
        assert_eq!(parse(&["--bogus", "--version"]), Ok(Asked::Version));
        assert_eq!(parse(&["--version", "--help"]), Ok(Asked::Version));
    }

    #[test]
    fn init_is_asked_for_alone_and_first() {
        assert_eq!(parse(&["init"]), Ok(Asked::Init));
        assert_eq!(parse(&["init", "--base", "m"]).unwrap_err(), "init takes no arguments, not: --base m");
        assert_eq!(parse(&["init", "--help"]).unwrap_err(), "init takes no arguments, not: --help");
        assert_eq!(parse(&["--base", "m", "init"]).unwrap_err(), "unrecognized arguments: init");
        assert_eq!(parse(&["--help", "init"]), Ok(Asked::Help));
    }

    #[test]
    fn files_are_written_through_links_keeping_their_mode() {
        use std::os::unix::fs::{symlink, PermissionsExt};
        let dir = scratch::ScratchDir::new();
        let target = dir.join("target.md");
        std::fs::write(&target, "old").unwrap();
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o640)).unwrap();
        symlink(&target, dir.join("link.md")).unwrap();
        let link = dir.join("link.md");
        let other = dir.join("q.json");
        write_files(&[(&link, "new\r\n".into()), (&other, "{}".into())], None).unwrap();
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "new\r\n");
        assert!(std::fs::symlink_metadata(&link).unwrap().file_type().is_symlink());
        assert_eq!(std::fs::metadata(&target).unwrap().permissions().mode() & 0o777, 0o640);
        assert_eq!(std::fs::read_to_string(&other).unwrap(), "{}");
        let dangling = dir.join("dangling.md");
        symlink("unwritten.md", &dangling).unwrap();
        write_files(&[(&dangling, "first".into())], None).unwrap();
        assert!(std::fs::symlink_metadata(&dangling).unwrap().file_type().is_symlink());
        assert_eq!(std::fs::read_to_string(dir.join("unwritten.md")).unwrap(), "first");
        std::fs::remove_file(&dangling).unwrap();
        std::fs::remove_file(dir.join("unwritten.md")).unwrap();
        let missing = dir.join("no/such/dir/q.md");
        let err = write_files(&[(&other, "changed".into()), (&missing, "x".into())], None).unwrap_err();
        assert!(err.0.starts_with(&format!("cannot write {}: ", missing.display())), "{}", err.0);
        assert_eq!(std::fs::read_to_string(&other).unwrap(), "{}");
        let mut left: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name()).collect();
        left.sort();
        assert_eq!(left, ["link.md", "q.json", "target.md"]);
    }

    #[test]
    fn a_pipe_is_written_in_place_and_a_directory_refused_leaving_the_other_files() {
        let dir = scratch::ScratchDir::new();
        let pipe = dir.join("pipe");
        let made = std::process::Command::new("mkfifo").arg(&pipe).status().unwrap();
        assert!(made.success());
        let reader = std::thread::spawn({
            let pipe = pipe.clone();
            move || std::fs::read_to_string(pipe).unwrap()
        });
        let other = dir.join("q.md");
        write_files(&[(&other, "GATE: OK\n".into()), (&pipe, "{}".into())], None).unwrap();
        // Before the reader is waited for: it would wait for ever on a pipe that was replaced.
        let left = std::fs::symlink_metadata(&pipe).unwrap().file_type();
        assert!(std::os::unix::fs::FileTypeExt::is_fifo(&left), "the pipe was replaced");
        assert_eq!(reader.join().unwrap(), "{}");
        let held = dir.join("held");
        std::fs::create_dir(&held).unwrap();
        let err = write_files(&[(&other, "changed".into()), (&held, "x".into())], None).unwrap_err();
        assert!(err.0.starts_with(&format!("cannot write {}: ", held.display())), "{}", err.0);
        assert_eq!(std::fs::read_to_string(&other).unwrap(), "GATE: OK\n");
    }
}
