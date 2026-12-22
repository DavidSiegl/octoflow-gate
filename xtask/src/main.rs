//! The workspace's own tasks, run as `cargo xtask <task>` from anywhere in it (.cargo/config.toml):
//!
//! ```text
//! cargo xtask smoke-release TARBALL
//! ```
//!
//! `smoke-release` checks a release tarball that ci/package.sh built, before Jenkins's Release stage publishes it.
//! The tarball's name says the machine it is for, as ci/package.sh names it: `…-aarch64.tar.gz` is for aarch64, any
//! other name for x86_64. Its gate runs as it is on a host of that machine, and through `qemu-<machine>-static`,
//! qemu's user-mode emulator, on any other; only the gate is emulated, the git and tools it starts run natively.
//! Unpacked into an empty directory, the release must:
//!
//! - hold a file for each relative link and image of each of its Markdown files, README.md and the docs, so that the
//!   unpacked README shows its logo and its links lead to what was shipped with it;
//! - have a `gate` that is a statically linked 64-bit ELF for the tarball's machine, static-pie included: one that
//!   names a dynamic loader would run only where that loader and the libraries it was built against are;
//! - answer `gate --help` with exit status 0;
//! - judge a fixture project as a project runs it, `gate --base REV --out quality.md`. The project has no
//!   pyproject.toml, its gate.toml lists one `[[test]]` command, and its change adds a Rust function over the
//!   cognitive-complexity limit. The gate must find that function and fail on that alone, read the command's JUnit
//!   report, and write a quality.json that the release's schema/quality-v2.json accepts.
//!
//! It exits 0 when all hold, saying so; 1, naming the first that does not on standard error, otherwise; and 2 when
//! the arguments are bad. It needs tar, git, sh, gitleaks, and cargo with clippy and rustfmt on PATH, and
//! `qemu-<machine>-static` for another machine's tarball: without clippy, rustfmt or gitleaks the gate raises a
//! condition for it, which fails the check.

use std::ffi::OsStr;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, ExitCode, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

use percent_encoding::percent_decode_str;
use pulldown_cmark::{Event, LinkType, Options, Parser, Tag};
use serde_json::{json, Value};

const USAGE: &str = "usage: cargo xtask smoke-release TARBALL";

/// The fixture project's settings: one test command, which writes a JUnit report of one passing test and exits 0.
const GATE_TOML: &str = r#"[[test]]
name = "smoke"
command = ["sh", "-c", """
echo '<testsuites><testsuite><testcase classname="smoke" name="test_ok"/></testsuite></testsuites>' > junit.xml"""]
junit = ["junit.xml"]
"#;

/// The fixture project's change: a new Rust function of cognitive complexity 21 (1 + 2 + ... + 6), over the limit
/// of 15.
const TANGLED_RS: &str = "\
pub fn tangled(a: u32) -> u32 {
    let mut n = 0;
    if a > 0 {
        if a > 1 {
            if a > 2 {
                if a > 3 {
                    if a > 4 {
                        if a > 5 {
                            n += 1;
                        }
                    }
                }
            }
        }
    }
    n
}
";

/// The one failed condition the fixture project's change must raise, in the gate's words for a check's findings; any
/// other, such as a check that could not run, fails the smoke check.
const EXPECTED_CONDITION: &str = "1 findings of the `cognitive-complexity` check; each is listed below.";

/// The JSON Schema, in a release, of the quality.json its gate writes: the one for gate::report's
/// QUALITY_SCHEMA_VERSION.
const QUALITY_SCHEMA: &str = "schema/quality-v2.json";

/// A machine a release is built for, as the release's tarball name, `uname -m` and `std::env::consts::ARCH` name it.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Arch {
    name: &'static str,
    /// The ELF header's `e_machine` of a program for it.
    e_machine: u16,
}

/// The machines releases are built for, x86_64, whose tarball's name has no suffix, first (ci/package.sh).
const ARCHES: [Arch; 2] = [Arch { name: "x86_64", e_machine: 62 }, Arch { name: "aarch64", e_machine: 183 }];

impl Arch {
    /// The machine the release in `tarball` is for, as its file name says: `…-<name>.tar.gz` for each machine but the
    /// first of [`ARCHES`], that one for any other name.
    fn of(tarball: &Path) -> Arch {
        let file = tarball.file_name().and_then(OsStr::to_str).unwrap_or_default();
        let suffixed = |arch: &&Arch| file.ends_with(&format!("-{}.tar.gz", arch.name));
        *ARCHES[1..].iter().find(suffixed).unwrap_or(&ARCHES[0])
    }

    /// A command that runs the program `gate`, built for this machine, on this host: `gate` itself on a host of this
    /// machine, `qemu-<name>-static gate` on any other.
    fn command(self, gate: &Path) -> Command {
        if self.name == std::env::consts::ARCH {
            return Command::new(gate);
        }
        let mut qemu = Command::new(format!("qemu-{}-static", self.name));
        qemu.arg(gate);
        qemu
    }
}

fn main() -> ExitCode {
    let mut args = std::env::args_os().skip(1);
    let (task, tarball, more) = (args.next(), args.next(), args.next());
    let (Some("smoke-release"), Some(tarball), None) = (task.as_deref().and_then(OsStr::to_str), tarball, more) else {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    };
    let tarball = Path::new(&tarball);
    match smoke_release(tarball) {
        Ok(()) => {
            println!("xtask smoke-release: {} passed", tarball.display());
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("xtask smoke-release: {e}");
            ExitCode::from(1)
        }
    }
}

/// Runs every check of the module comment on the release in `tarball`, in a temporary directory it removes; errs
/// with the first check that fails and why.
fn smoke_release(tarball: &Path) -> Result<(), String> {
    // How many smoke_release calls this process has started, so that each, the tests' run at once among them, has a
    // directory of its own.
    static CALLS: AtomicUsize = AtomicUsize::new(0);
    let call = CALLS.fetch_add(1, Ordering::Relaxed);
    let tmp = std::env::temp_dir().join(format!("xtask-smoke-release-{}-{call}", std::process::id()));
    // One already there is a killed earlier run's, of the same process id: it goes, so that nothing it unpacked can
    // stand in for what this tarball lacks.
    let made = match std::fs::create_dir(&tmp) {
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            std::fs::remove_dir_all(&tmp).and_then(|()| std::fs::create_dir(&tmp))
        }
        made => made,
    };
    let (release, project, arch) = (tmp.join("release"), tmp.join("project"), Arch::of(tarball));
    let checked = made
        .map_err(|e| format!("cannot make {}: {e}", tmp.display()))
        .and_then(|()| {
            [&release, &project]
                .into_iter()
                .try_for_each(|dir| std::fs::create_dir(dir).map_err(|e| format!("cannot make {}: {e}", dir.display())))
        })
        .and_then(|()| unpack(tarball, &release))
        .and_then(|()| check_links(&release))
        .and_then(|()| check_elf(&release, arch))
        .and_then(|()| check_help(&release, arch))
        .and_then(|()| check_fixture_project(&release, arch, &project));
    if let Err(e) = std::fs::remove_dir_all(&tmp) {
        eprintln!("xtask smoke-release: cannot remove {}: {e}", tmp.display());
    }
    checked
}

/// The finished run of `command`, its output captured, whatever its exit status; errs when it cannot start, naming
/// it as `what`.
fn run(command: &mut Command, what: &str) -> Result<Output, String> {
    command.output().map_err(|e| format!("cannot start {what}: {e}"))
}

/// What a finished process said: its standard error, or its standard output when that is empty, trimmed.
fn said(done: &Output) -> String {
    let stream = if done.stderr.is_empty() { &done.stdout } else { &done.stderr };
    String::from_utf8_lossy(stream).trim().to_string()
}

/// Unpacks `tarball` into the directory `release`.
fn unpack(tarball: &Path, release: &Path) -> Result<(), String> {
    let done = run(Command::new("tar").arg("-xzf").arg(tarball).arg("-C").arg(release), "tar")?;
    match done.status.success() {
        true => Ok(()),
        false => Err(format!("cannot unpack {}: {}", tarball.display(), said(&done))),
    }
}

/// Errs unless every relative link and image of every Markdown file of the release unpacked at `release`, its `%XX`
/// escapes decoded, names a file inside it, a symbolic link counting as the file it leads to wherever that is; the
/// error lists each that does not, as the file it is in and its destination as written.
/// Errs too when a directory of the release cannot be listed or a Markdown file cannot be read.
fn check_links(release: &Path) -> Result<(), String> {
    let mut pages = vec![];
    markdown_files(release, &mut pages)?;
    pages.sort();
    let mut broken = vec![];
    for page in &pages {
        let text = std::fs::read_to_string(page).map_err(|e| format!("cannot read {}: {e}", page.display()))?;
        let shown = page.strip_prefix(release).unwrap_or(page);
        let dir = shown.parent().unwrap_or(Path::new(""));
        for dest in relative_destinations(&text) {
            let path = dest.split(['#', '?']).next().unwrap_or("");
            let path = percent_decode_str(path).decode_utf8_lossy();
            if !inside(dir, Path::new(path.as_ref())).is_some_and(|p| release.join(p).is_file()) {
                broken.push(format!("{} links {dest}", shown.display()));
            }
        }
    }
    match broken.is_empty() {
        true => Ok(()),
        false => Err(format!("the release lacks what its Markdown links: {}", broken.join("; "))),
    }
}

/// Adds to `out` the path of each regular file under the directory `dir`, at any depth, whose name ends in `.md`.
fn markdown_files(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
    let listed = |e: std::io::Error| format!("cannot list {}: {e}", dir.display());
    for entry in std::fs::read_dir(dir).map_err(listed)? {
        let entry = entry.map_err(listed)?;
        let (path, kind) = (entry.path(), entry.file_type().map_err(listed)?);
        if kind.is_dir() {
            markdown_files(&path, out)?;
        } else if kind.is_file() && path.extension().is_some_and(|x| x == "md") {
            out.push(path);
        }
    }
    Ok(())
}

/// Each destination of a link or image of the Markdown `text`, as written, `#anchor` and `?query` included, that is
/// neither a URL, as `https://…`, `mailto:…`, `//host/…` or an email autolink, nor an anchor of the text itself. An
/// image or link of raw HTML counts by its `src` or `href` attribute, in any case or quoting ([`html_destinations`]);
/// code spans, code blocks and HTML comments hold none.
fn relative_destinations(text: &str) -> Vec<String> {
    let mut out = vec![];
    // pulldown-cmark hands raw HTML over in pieces, an HTML block line by line, so a tag or comment can span several:
    // each run of pieces is read whole once something else follows it.
    let mut html = String::new();
    // True while a comment opened in raw HTML is not closed yet: a renderer passes the HTML through, so the browser
    // hides the Markdown after it too, up to an end in later raw HTML. One in Markdown text does not close it, since
    // the renderer escapes it, `--&gt;`.
    let mut in_comment = false;
    for event in Parser::new_ext(text, Options::ENABLE_TABLES) {
        if let Event::Html(piece) | Event::InlineHtml(piece) = &event {
            html.push_str(piece);
            continue;
        }
        out.extend(html_destinations(&std::mem::take(&mut html), &mut in_comment));
        match event {
            _ if in_comment => {}
            Event::Start(Tag::Link { link_type: LinkType::Email, .. }) => {}
            Event::Start(Tag::Link { dest_url, .. } | Tag::Image { dest_url, .. }) => out.push(dest_url.to_string()),
            _ => {}
        }
    }
    out.extend(html_destinations(&html, &mut in_comment));
    let url = |dest: &str| {
        dest.split_once(':').is_some_and(|(scheme, _)| {
            scheme.starts_with(|c: char| c.is_ascii_alphabetic())
                && scheme.chars().all(|c| c.is_ascii_alphanumeric() || "+.-".contains(c))
        })
    };
    out.retain(|dest| !dest.starts_with('#') && !dest.starts_with("//") && !url(dest));
    out
}

/// The value of each `src` and `href` attribute, its name in any case, of the tags of the raw HTML `html`, in order
/// and without its quotes; a tag inside an HTML comment, which `-->` or `--!>` ends, has none. `in_comment` says
/// whether `html` starts inside a comment that earlier HTML opened, and is left saying whether it ends inside one.
/// A `<!--` is taken for a comment's start wherever it stands, also inside a `textarea`, `script`, `style` or `title`
/// element, whose contents a browser takes for text, so that the rest of the page goes unchecked; no
/// shipped doc has one.
fn html_destinations(html: &str, in_comment: &mut bool) -> Vec<String> {
    let mut out = vec![];
    let mut rest = html;
    loop {
        if *in_comment {
            let Some(after) = after_comment_end(rest) else {
                return out;
            };
            rest = after;
            *in_comment = false;
        }
        let Some(at) = rest.find('<') else {
            return out;
        };
        let tag = &rest[at + 1..];
        rest = match tag.strip_prefix("!--") {
            // `<!-->` and `<!--->` are whole, empty comments, in HTML as in CommonMark 0.31.
            Some(body) => {
                let empty = body.strip_prefix('>').or_else(|| body.strip_prefix("->"));
                *in_comment = empty.is_none();
                empty.unwrap_or(body)
            }
            None => tag_destinations(tag, &mut out),
        };
    }
}

/// The text after the first end of an HTML comment in `text`, `-->` or `--!>`, the latter a parse error that still
/// ends it; None when `text` holds neither.
fn after_comment_end(text: &str) -> Option<&str> {
    let ends = [text.find("-->").map(|i| i + 3), text.find("--!>").map(|i| i + 4)];
    ends.into_iter().flatten().min().map(|end| &text[end..])
}

/// Adds to `out` the value of each `src` and `href` attribute, its name in any case, of the tag whose text after its
/// `<` starts `tag`; gives back the text after its last attribute.
fn tag_destinations<'a>(tag: &'a str, out: &mut Vec<String>) -> &'a str {
    let mut rest = tag.trim_start_matches(|c: char| !c.is_ascii_whitespace() && c != '>');
    while let Some((name, value, after)) = next_attribute(rest) {
        if name.eq_ignore_ascii_case("src") || name.eq_ignore_ascii_case("href") {
            out.extend(value.map(str::to_string));
        }
        rest = after;
    }
    rest
}

/// The first attribute of `tag`, what follows a tag's name up to the end of the HTML: its name, its value without
/// quotes or None when it has none, and the text after it. None when the tag closes, or the text ends, before one.
fn next_attribute(tag: &str) -> Option<(&str, Option<&str>, &str)> {
    let space = |c: char| c.is_ascii_whitespace();
    let tag = tag.trim_start_matches(|c: char| space(c) || c == '/');
    if tag.is_empty() || tag.starts_with('>') {
        return None;
    }
    let end = tag.find(|c: char| space(c) || "=>/".contains(c)).unwrap_or(tag.len());
    let (name, rest) = tag.split_at(end);
    let Some(rest) = rest.trim_start_matches(space).strip_prefix('=') else {
        return Some((name, None, rest));
    };
    let rest = rest.trim_start_matches(space);
    let (value, after) = match rest.chars().next() {
        Some(quote @ ('"' | '\'')) => {
            let quoted = &rest[1..];
            let end = quoted.find(quote).unwrap_or(quoted.len());
            (&quoted[..end], quoted.get(end + 1..).unwrap_or(""))
        }
        _ => rest.split_at(rest.find(|c: char| space(c) || c == '>').unwrap_or(rest.len())),
    };
    Some((name, Some(value), after))
}

/// The path, relative to the release's top, that `path` names from the release's directory `dir`, itself relative to
/// that top; None when it leads out of the release, by `..` past the top or by being absolute.
fn inside(dir: &Path, path: &Path) -> Option<PathBuf> {
    let mut out = dir.to_path_buf();
    for part in path.components() {
        match part {
            Component::Normal(name) => out.push(name),
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    return None;
                }
            }
            Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    Some(out)
}

/// Errs unless the gate of the release unpacked at `release` is an ELF for `arch` that is statically linked
/// ([`Elf::interpreter`]), naming the machine it is for or the dynamic loader it asks for when it is not; errs too
/// when it cannot be read or is no 64-bit ELF.
fn check_elf(release: &Path, arch: Arch) -> Result<(), String> {
    let gate = release.join("gate");
    let bytes = std::fs::read(&gate).map_err(|e| format!("cannot read the release's gate: {e}"))?;
    let elf = read_elf(&bytes).map_err(|e| format!("the release's gate {e}"))?;
    if elf.machine != arch.e_machine {
        let built_for = ARCHES
            .iter()
            .find(|known| known.e_machine == elf.machine)
            .map_or_else(|| format!("the ELF machine {}", elf.machine), |known| known.name.to_string());
        return Err(format!(
            "the release's gate is built for {built_for}, not {} as the tarball's name says",
            arch.name
        ));
    }
    match elf.interpreter {
        None => Ok(()),
        Some(loader) => Err(format!("the release's gate is dynamically linked: it needs the loader {loader}")),
    }
}

/// What the header and program headers of a 64-bit ELF say of the program it holds.
#[derive(Debug, PartialEq)]
struct Elf {
    /// The header's `e_machine`, the machine it is built for ([`Arch::e_machine`]).
    machine: u16,
    /// The dynamic loader it names in its `PT_INTERP` program header, which every dynamically linked executable has
    /// and a static one, static-pie included, lacks; None when it has none.
    interpreter: Option<String>,
}

/// Reads the [`Elf`] in `elf`. Errs, saying what `elf` is not, when it is no 64-bit ELF or its program headers lie
/// outside it.
fn read_elf(elf: &[u8]) -> Result<Elf, String> {
    const PT_INTERP: u32 = 3;
    if elf.get(..4) != Some(b"\x7fELF") || elf.get(4) != Some(&2) {
        return Err("is no 64-bit ELF".to_string());
    }
    let big = match elf.get(5) {
        Some(1) => false,
        Some(2) => true,
        _ => return Err("is an ELF of no known byte order".to_string()),
    };
    let truncated = || "is a truncated ELF".to_string();
    // The unsigned integer of `len` bytes, at most 8, at offset `at`, in the ELF's byte order.
    let int = |at: usize, len: usize| -> Result<usize, String> {
        let bytes = elf.get(at..at.saturating_add(len)).ok_or_else(truncated)?;
        let mut buf = [0u8; 8];
        let n = if big {
            buf[8 - len..].copy_from_slice(bytes);
            u64::from_be_bytes(buf)
        } else {
            buf[..len].copy_from_slice(bytes);
            u64::from_le_bytes(buf)
        };
        usize::try_from(n).map_err(|_| truncated())
    };
    let machine = u16::try_from(int(0x12, 2)?).map_err(|_| truncated())?;
    // The ELF header's e_phoff, e_phentsize and e_phnum; each program header opens with its p_type, and a
    // PT_INTERP's p_offset and p_filesz place the loader's NUL-terminated path.
    let (phoff, phentsize, phnum) = (int(0x20, 8)?, int(0x36, 2)?, int(0x38, 2)?);
    for i in 0..phnum {
        let ph = phoff.saturating_add(i.saturating_mul(phentsize));
        if int(ph, 4)? != PT_INTERP as usize {
            continue;
        }
        let (at, len) = (int(ph.saturating_add(8), 8)?, int(ph.saturating_add(32), 8)?);
        let path = elf.get(at..at.saturating_add(len)).ok_or_else(truncated)?;
        let path = path.split(|b| *b == 0).next().unwrap_or_default();
        return Ok(Elf { machine, interpreter: Some(String::from_utf8_lossy(path).into_owned()) });
    }
    Ok(Elf { machine, interpreter: None })
}

/// Errs unless the gate of the release unpacked at `release`, built for `arch`, answers `--help` with exit status 0.
fn check_help(release: &Path, arch: Arch) -> Result<(), String> {
    let done = run(arch.command(&release.join("gate")).arg("--help"), "`gate --help`")?;
    match done.status.success() {
        true => Ok(()),
        false => Err(format!("`gate --help` ended with {}: {}", done.status, said(&done))),
    }
}

/// Makes `project`, an empty directory, a git repository whose one commit holds [`GATE_TOML`], and whose working
/// tree adds tangled.rs, [`TANGLED_RS`]; gives back that commit.
fn make_fixture_project(project: &Path) -> Result<String, String> {
    let git = |args: &[&str]| -> Result<String, String> {
        let mut git = Command::new("git");
        git.current_dir(project).args(["-c", "user.name=smoke", "-c", "user.email=smoke@localhost"]);
        let done = run(git.args(["-c", "commit.gpgSign=false"]).args(args), "git")?;
        match done.status.success() {
            true => Ok(String::from_utf8_lossy(&done.stdout).trim().to_string()),
            false => Err(format!("`git {}` failed in the fixture project: {}", args.join(" "), said(&done))),
        }
    };
    let put = |name: &str, text: &str| {
        std::fs::write(project.join(name), text).map_err(|e| format!("cannot write the fixture project's {name}: {e}"))
    };
    git(&["init", "--quiet", "--initial-branch=main"])?;
    put("gate.toml", GATE_TOML)?;
    put(".gitignore", "junit.xml\nquality*\n")?;
    git(&["add", "."])?;
    git(&["commit", "--quiet", "-m", "base"])?;
    put("tangled.rs", TANGLED_RS)?;
    git(&["add", "tangled.rs"])?;
    git(&["rev-parse", "HEAD"])
}

/// Errs unless the gate of the release at `release`, built for `arch`, judges [`make_fixture_project`]'s change, made
/// in `project`, GATE: ERROR for tangled.rs's function alone, with no failing test read from the test command's
/// report, and writes a quality.json that the release's schema accepts.
fn check_fixture_project(release: &Path, arch: Arch, project: &Path) -> Result<(), String> {
    let base = make_fixture_project(project)?;
    let mut gate = arch.command(&release.join("gate"));
    let done = run(gate.current_dir(project).args(["--base", &base, "--out", "quality.md"]), "the release's gate")?;
    let said = said(&done);
    if done.status.code() != Some(1) {
        return Err(format!("the fixture project was judged with {}, not 1 for GATE: ERROR: {said}", done.status));
    }
    let read = |path: &Path, what: &str| -> Result<Value, String> {
        let text =
            std::fs::read_to_string(path).map_err(|e| format!("cannot read {what}: {e}; the gate said: {said}"))?;
        serde_json::from_str(&text).map_err(|e| format!("{what} is not JSON: {e}"))
    };
    let report = read(&project.join("quality.json"), "the fixture project's quality.json")?;
    let schema = read(&release.join(QUALITY_SCHEMA), &format!("the release's {QUALITY_SCHEMA}"))?;
    let validator = jsonschema::validator_for(&schema)
        .map_err(|e| format!("the release's {QUALITY_SCHEMA} is no JSON Schema: {e}"))?;
    validator
        .validate(&report)
        .map_err(|e| format!("the fixture project's quality.json does not follow {QUALITY_SCHEMA}: {e}"))?;
    // Of each finding, what places it; its message is the check's to word.
    let placed = |f: &Value| json!({"path": f["path"], "line": f["line"], "check": f["check"]});
    let findings = report["findings"].as_array();
    let found = Value::Array(findings.map(|all| all.iter().map(placed).collect()).unwrap_or_default());
    let expected = json!([{"path": "tangled.rs", "line": 1, "check": "cognitive-complexity"}]);
    if found != expected {
        return Err(format!("the fixture project's findings are {found}, not {expected}"));
    }
    let failing = &report["failing_tests"];
    if *failing != json!([]) {
        return Err(format!("the fixture project's test report was not read: failing_tests is {failing}, not []"));
    }
    let conditions = &report["failed_conditions"];
    if *conditions != json!([EXPECTED_CONDITION]) {
        return Err(format!(
            "the fixture project's failed conditions are {conditions}, not [\"{EXPECTED_CONDITION}\"]"
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A new empty directory named for `test`, under the system's temporary directory; one a killed earlier run left
    /// goes first.
    fn scratch(test: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("xtask-{test}-{}", std::process::id()));
        if dir.exists() {
            std::fs::remove_dir_all(&dir).expect("removes the old scratch directory");
        }
        std::fs::create_dir_all(&dir).expect("makes the scratch directory");
        dir
    }

    /// Writes each `(path, text)` of `files` under `root`, making the directories between.
    fn put(root: &Path, files: &[(&str, &str)]) {
        for (path, text) in files {
            let path = root.join(path);
            std::fs::create_dir_all(path.parent().expect("a file has a parent")).expect("makes the file's directory");
            std::fs::write(&path, text).expect("writes the file");
        }
    }

    /// A README.md that links and shows only what the release holds, beside URLs, anchors and code that name nothing.
    const README: &str = r#"<p align="center"><img src="docs/logo.svg" alt="logo" width="200"></p>
<a href="https://example.com/badge"><img src="https://img.shields.io/badge/x" alt="badge"></a>

![logo](docs/logo.svg) and [the docs](docs/guide.md#a-section), [the schema](./schema/s.json),
[mail](mailto:someone@example.com), [the top](#top), [elsewhere](//example.com/x).

| what | where |
|---|---|
| guide | [guide](docs/guide.md?plain) |

`f[T](missing.md)` names nothing, nor does the block below.

```markdown
[nothing](missing.md)
```
"#;

    /// The files [`README`] and the guide it links name.
    const SHIPPED: [(&str, &str); 4] = [
        ("README.md", README),
        ("docs/guide.md", "Back to [the README](../README.md), on to [the schema](../schema/s.json).\n"),
        ("docs/logo.svg", "<svg/>"),
        ("schema/s.json", "{}"),
    ];

    #[test]
    fn links_and_images_of_files_the_release_holds_pass() {
        let release = scratch("links-pass");
        put(&release, &SHIPPED);
        let checked = check_links(&release);
        std::fs::remove_dir_all(&release).expect("removes the scratch directory");
        assert_eq!(checked, Ok(()));
    }

    #[test]
    fn a_link_or_image_of_what_the_release_lacks_fails_naming_each() {
        let release = scratch("links-lacking");
        put(&release, &SHIPPED);
        put(
            &release,
            &[
                (
                    "README.md",
                    &format!("{README}\n[gone](docs/gone.md#x) <img src=\"docs/nologo.svg\"> [dir](schema)\n"),
                ),
                ("docs/guide.md", "![lost](lost.png)\n"),
            ],
        );
        let checked = check_links(&release);
        std::fs::remove_dir_all(&release).expect("removes the scratch directory");
        let expected = "the release lacks what its Markdown links: README.md links docs/gone.md#x; \
                        README.md links docs/nologo.svg; README.md links schema; docs/guide.md links lost.png";
        assert_eq!(checked, Err(expected.to_string()));
    }

    #[test]
    fn a_link_out_of_the_release_fails_though_its_file_is_there() {
        let tmp = scratch("links-outside");
        let release = tmp.join("release");
        put(&tmp, &[("outside.md", "outside"), ("release/README.md", "[out](../outside.md) [root](/etc/hostname)\n")]);
        let checked = check_links(&release);
        std::fs::remove_dir_all(&tmp).expect("removes the scratch directory");
        let expected = "the release lacks what its Markdown links: README.md links ../outside.md; \
                        README.md links /etc/hostname";
        assert_eq!(checked, Err(expected.to_string()));
    }

    #[test]
    fn an_html_link_counts_in_any_quoting_case_or_spacing_of_its_attribute() {
        let text = "<p><img src='single.svg'> <IMG SRC=\"upper.svg\"> <img\nsrc=\"next-line.svg\">\n\
                    <a href = bare.md>x</a> <img data-src=\"not-an-attribute.svg\"></p>\n";
        assert_eq!(relative_destinations(text), ["single.svg", "upper.svg", "next-line.svg", "bare.md"]);
    }

    #[test]
    fn html_comments_and_email_autolinks_hold_no_destination() {
        let text = "<!--\n<img src=\"old.svg\">\n-->\n\nText <!-- <a href=\"gone.md\"> --> \
                    and <someone@example.com>.\n";
        assert_eq!(relative_destinations(text), Vec::<String>::new());
    }

    #[test]
    fn a_comment_hides_what_lies_before_the_end_a_browser_gives_it() {
        for (text, expected) in [
            // Left open across HTML blocks, closed by raw HTML.
            ("<div><!--\n\n<img src=\"docs/old.svg\">\n-->\n</div>\n\n[after](after.md)\n", &["after.md"][..]),
            // A `-->` in Markdown text reaches the page escaped, `--&gt;`, so the comment stays open to the end.
            ("<p><!--\n\n[x](old.md)\n\n--></p>\n\n[after](missing.md)\n", &[]),
            // `<!-->` and `<!--->` are whole, empty comments.
            ("<p><!--> <img src=\"a.svg\"> <!---> <img src=\"b.svg\"></p>\n", &["a.svg", "b.svg"]),
            // `--!>` ends a comment, though as a parse error.
            ("<div><!-- note --!></div>\n\n[guide](docs/missing.md)\n", &["docs/missing.md"]),
        ] {
            assert_eq!(relative_destinations(text), expected, "for {text:?}");
        }
    }

    #[test]
    fn a_percent_encoded_destination_names_the_file_it_decodes_to() {
        let release = scratch("links-percent");
        put(&release, &[("README.md", "[spaced](docs/a%20b.md)\n"), ("docs/a b.md", "x")]);
        let checked = check_links(&release);
        std::fs::remove_dir_all(&release).expect("removes the scratch directory");
        assert_eq!(checked, Ok(()));
    }

    /// The loader of x86_64 glibc programs.
    const LOADER: &str = "/lib64/ld-linux-x86-64.so.2";

    /// A 64-bit ELF for `arch`, big-endian when `big`, of a program header of each type of `types`, a PT_INTERP
    /// among them naming [`LOADER`]; nothing else of it holds anything.
    fn elf(arch: Arch, big: bool, types: &[u32]) -> Vec<u8> {
        let int = |n: u64, len: usize| match big {
            true => n.to_be_bytes()[8 - len..].to_vec(),
            false => n.to_le_bytes()[..len].to_vec(),
        };
        let (phoff, phentsize) = (64u64, 56u64);
        let interp_at = phoff + phentsize * types.len() as u64;
        let mut out = vec![0u8; 64];
        out[..6].copy_from_slice(&[0x7f, b'E', b'L', b'F', 2, if big { 2 } else { 1 }]);
        out[0x12..0x14].copy_from_slice(&int(u64::from(arch.e_machine), 2));
        out[0x20..0x28].copy_from_slice(&int(phoff, 8));
        out[0x36..0x38].copy_from_slice(&int(phentsize, 2));
        out[0x38..0x3a].copy_from_slice(&int(types.len() as u64, 2));
        for &kind in types {
            let mut ph = vec![0u8; 56];
            ph[..4].copy_from_slice(&int(u64::from(kind), 4));
            ph[8..16].copy_from_slice(&int(interp_at, 8));
            ph[32..40].copy_from_slice(&int(LOADER.len() as u64 + 1, 8));
            out.extend(ph);
        }
        out.extend(LOADER.as_bytes());
        out.push(0);
        out
    }

    const X86_64: Arch = ARCHES[0];
    const AARCH64: Arch = ARCHES[1];

    // Program header types: PT_LOAD, PT_DYNAMIC, PT_INTERP.
    const LOAD: u32 = 1;
    const DYNAMIC: u32 = 2;
    const INTERP: u32 = 3;

    #[test]
    fn a_static_elf_static_pie_included_names_no_loader() {
        let read = |types: &[u32]| read_elf(&elf(X86_64, false, types)).map(|elf| elf.interpreter);
        assert_eq!(read(&[LOAD]), Ok(None));
        assert_eq!(read(&[LOAD, DYNAMIC]), Ok(None), "static-pie");
    }

    #[test]
    fn an_elf_s_machine_and_loader_are_read_in_either_byte_order() {
        for (arch, big) in [(X86_64, false), (AARCH64, false), (AARCH64, true)] {
            let expected = Elf { machine: arch.e_machine, interpreter: Some(LOADER.to_string()) };
            assert_eq!(read_elf(&elf(arch, big, &[LOAD, INTERP, DYNAMIC])), Ok(expected), "{arch:?} big: {big}");
        }
    }

    #[test]
    fn a_tarball_s_name_says_its_machine_x86_64_unless_it_says_another() {
        for (name, arch) in [
            ("dist/octoflow-gate-0.30.0.tar.gz", X86_64),
            ("dist/octoflow-gate-0.30.0-aarch64.tar.gz", AARCH64),
            ("octoflow-gate-0.30.0-aarch64.tar.gz.sha256", X86_64),
            ("aarch64/release.tar.gz", X86_64),
        ] {
            assert_eq!(Arch::of(Path::new(name)), arch, "{name}");
        }
    }

    #[test]
    fn a_gate_for_the_host_s_machine_runs_as_it_is_and_one_for_another_through_qemu() {
        let gate = Path::new("/r/gate");
        let (host, other) = match std::env::consts::ARCH == X86_64.name {
            true => (X86_64, AARCH64),
            false => (AARCH64, X86_64),
        };
        let direct = host.command(gate);
        assert_eq!((direct.get_program(), direct.get_args().count()), (gate.as_os_str(), 0));
        let emulated = other.command(gate);
        let qemu = format!("qemu-{}-static", other.name);
        assert_eq!(emulated.get_program(), OsStr::new(&qemu));
        assert_eq!(emulated.get_args().collect::<Vec<_>>(), [gate.as_os_str()]);
    }

    #[test]
    fn what_is_no_whole_64_bit_elf_is_refused_saying_so() {
        let mut elf32 = elf(X86_64, false, &[LOAD]);
        elf32[4] = 1;
        let mut no_order = elf(X86_64, false, &[LOAD]);
        no_order[5] = 0;
        let mut cut = elf(X86_64, false, &[LOAD, INTERP]);
        cut.truncate(64 + 56 + 4);
        for (bytes, expected) in [
            (&b"#!/bin/sh\n"[..], "is no 64-bit ELF"),
            (&elf32, "is no 64-bit ELF"),
            (&no_order, "is an ELF of no known byte order"),
            (&cut, "is a truncated ELF"),
        ] {
            assert_eq!(read_elf(bytes), Err(expected.to_string()));
        }
    }

    /// What smoke_release says of a tarball named `name` that holds only `gate`, the bytes `gate`, packed in a scratch
    /// directory named for `test`.
    fn smoke_gate(test: &str, name: &str, gate: &[u8]) -> Result<(), String> {
        let tmp = scratch(test);
        std::fs::create_dir(tmp.join("staged")).expect("makes the staging directory");
        std::fs::write(tmp.join("staged/gate"), gate).expect("writes the gate");
        let tarball = tmp.join(name);
        let packed = Command::new("tar")
            .arg("-czf")
            .arg(&tarball)
            .arg("-C")
            .arg(tmp.join("staged"))
            .arg("gate")
            .status()
            .expect("starts tar");
        assert!(packed.success(), "tar packs the release");
        let checked = smoke_release(&tarball);
        std::fs::remove_dir_all(&tmp).expect("removes the scratch directory");
        checked
    }

    #[test]
    fn smoke_release_fails_a_tarball_whose_gate_is_dynamically_linked() {
        let checked = smoke_gate("smoke-dynamic", "release.tar.gz", &elf(X86_64, false, &[LOAD, INTERP, DYNAMIC]));
        let expected = format!("the release's gate is dynamically linked: it needs the loader {LOADER}");
        assert_eq!(checked, Err(expected));
    }

    #[test]
    fn smoke_release_fails_a_tarball_whose_gate_is_for_another_machine_than_its_name_says() {
        let x86_64 = elf(X86_64, false, &[LOAD, DYNAMIC]);
        let checked = smoke_gate("smoke-x86-as-aarch64", "octoflow-gate-0.30.0-aarch64.tar.gz", &x86_64);
        let expected = "the release's gate is built for x86_64, not aarch64 as the tarball's name says";
        assert_eq!(checked, Err(expected.to_string()));
        let checked = smoke_gate("smoke-aarch64-as-x86", "octoflow-gate-0.30.0.tar.gz", &elf(AARCH64, false, &[LOAD]));
        let expected = "the release's gate is built for aarch64, not x86_64 as the tarball's name says";
        assert_eq!(checked, Err(expected.to_string()));
        let mut riscv = elf(X86_64, false, &[LOAD]);
        riscv[0x12..0x14].copy_from_slice(&243u16.to_le_bytes());
        let checked = smoke_gate("smoke-riscv", "octoflow-gate-0.30.0.tar.gz", &riscv);
        let expected = "the release's gate is built for the ELF machine 243, not x86_64 as the tarball's name says";
        assert_eq!(checked, Err(expected.to_string()));
    }

    #[test]
    fn smoke_release_fails_a_tarball_whose_readme_links_a_file_it_does_not_ship() {
        let tmp = scratch("smoke-lacking");
        put(&tmp, &[("staged/README.md", "See [the guide](docs/guide.md).\n")]);
        let tarball = tmp.join("release.tar.gz");
        let packed = Command::new("tar")
            .arg("-czf")
            .arg(&tarball)
            .arg("-C")
            .arg(tmp.join("staged"))
            .arg("README.md")
            .status()
            .expect("starts tar");
        assert!(packed.success(), "tar packs the release");
        let checked = smoke_release(&tarball);
        std::fs::remove_dir_all(&tmp).expect("removes the scratch directory");
        let expected = "the release lacks what its Markdown links: README.md links docs/guide.md";
        assert_eq!(checked, Err(expected.to_string()));
    }
}
