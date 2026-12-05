//! The `gate` binary with the real uv and go over lock files a change leaves in step with their manifests or not. Each
//! project's one dependency is a directory of the repository, so neither tool reaches the network, which UV_OFFLINE
//! and GOPROXY=off hold them to. GOWORK is unset, so only a go.work in the repository makes a workspace.

use std::process::Command;

use common::Repo;

mod common;

const PROJECT: &str =
    "[project]\nname = \"app\"\nversion = \"0\"\nrequires-python = \">=3.10\"\ndependencies = [";
/// What the project adds: a dependency on the package in `dep/`.
const DEPENDENCY: &str = "\"dep\"]\n\n[tool.uv.sources]\ndep = { path = \"dep\" }\n";
const GO_MOD: &str = "module example.com/app\n\ngo 1.22\n\nreplace example.com/dep => ./dep\n";
/// A Go file of the module that imports the module in `dep/`, which go.mod does not yet require.
const IMPORTS_DEP: &str = "package app\n\nimport _ \"example.com/dep\"\n";

/// The exit status and standard output of `gate --base HEAD` in `repo`, uv and go kept offline, with `bin` ahead of
/// PATH when given.
fn gate(repo: &Repo, bin: Option<&std::path::Path>) -> (i32, String) {
    let mut command = repo.gate_command("HEAD");
    command
        .env("UV_OFFLINE", "1")
        .env("GOPROXY", "off")
        .env("GOFLAGS", "-mod=mod")
        .env_remove("GOWORK");
    if let Some(bin) = bin {
        command.env(
            "PATH",
            format!("{}:{}", bin.display(), std::env::var("PATH").unwrap()),
        );
    }
    let done = command.output().unwrap();
    (
        done.status.code().unwrap(),
        String::from_utf8(done.stdout).unwrap(),
    )
}

/// A repository with a uv project in `py/`, locked, and the package it will depend on beside it.
fn uv_repo() -> Repo {
    let repo = Repo::with(&[
        ("py/pyproject.toml", format!("{PROJECT}]\n").as_bytes()),
        (
            "py/dep/pyproject.toml",
            b"[project]\nname = \"dep\"\nversion = \"1\"\n",
        ),
    ]);
    uv_lock(&repo);
    repo.commit(&[], "locked");
    repo
}

fn uv_lock(repo: &Repo) {
    let done = Command::new("uv")
        .current_dir(repo.repo.join("py"))
        .args(["lock", "--offline", "-q"])
        .output()
        .unwrap();
    assert!(
        done.status.success(),
        "uv lock failed: {}",
        String::from_utf8_lossy(&done.stderr)
    );
}

/// A repository with a Go module in `go/`, golangci-lint off, and the module it will import beside it.
fn go_repo() -> Repo {
    Repo::with(&[
        ("gate.toml", b"[linters]\ngolangci-lint = []\n"),
        ("go/go.mod", GO_MOD.as_bytes()),
        ("go/app.go", b"package app\n"),
        ("go/dep/go.mod", b"module example.com/dep\n\ngo 1.22\n"),
        ("go/dep/dep.go", b"package dep\n"),
    ])
}

#[test]
fn a_dependency_added_to_pyproject_toml_without_uv_lock_fails_the_gate() {
    let repo = uv_repo();
    repo.put(
        "py/pyproject.toml",
        format!("{PROJECT}{DEPENDENCY}").as_bytes(),
    );
    let (exit_code, out) = gate(&repo, None);
    assert_eq!(exit_code, 1, "{out}");
    assert!(
        out.contains(
            "- `py/uv.lock` is out of step with its project's `pyproject.toml`: `uv lock --check` says it needs to be \
             updated. Run `uv lock` beside it and add the lock file to the change.\n"
        ),
        "{out}"
    );
}

#[test]
fn a_stale_uv_lock_fails_the_gate_though_a_test_command_relocks_it() {
    let repo = uv_repo();
    // A test command that locks again, as `uv run` without `--locked` does to a stale lock file.
    let relock = b"[[test]]\nname = \"relock\"\ncommand = [\"sh\", \"-c\", \"cd py && uv lock --offline -q\"]\n";
    repo.commit(&[("gate.toml", relock)], "a test command");
    repo.put(
        "py/pyproject.toml",
        format!("{PROJECT}{DEPENDENCY}").as_bytes(),
    );
    let (exit_code, out) = gate(&repo, None);
    assert_eq!(exit_code, 1, "{out}");
    assert!(
        out.contains("- `py/uv.lock` is out of step with its project's `pyproject.toml`"),
        "{out}"
    );
}

#[test]
fn a_dependency_added_with_uv_lock_passes() {
    let repo = uv_repo();
    repo.put(
        "py/pyproject.toml",
        format!("{PROJECT}{DEPENDENCY}").as_bytes(),
    );
    uv_lock(&repo);
    let (exit_code, out) = gate(&repo, None);
    assert_eq!(exit_code, 0, "{out}");
}

#[test]
fn uv_failing_otherwise_is_a_condition_quoting_its_error() {
    let repo = uv_repo();
    repo.put(
        "py/pyproject.toml",
        format!("{PROJECT}{DEPENDENCY}").as_bytes(),
    );
    let bin = repo.stub(
        "uv",
        "echo 'Using CPython 3.14' >&2; echo 'error: no network' >&2; exit 2",
    );
    let (exit_code, out) = gate(&repo, Some(&bin));
    assert_eq!(exit_code, 1, "{out}");
    assert!(
        out.contains("- `py/uv.lock` could not be checked: `uv lock --check` failed with exit status 2: no network\n"),
        "{out}"
    );
}

#[test]
fn a_change_that_touches_no_manifest_runs_neither_tool() {
    let repo = uv_repo();
    repo.put("py/README.md", b"# App\n");
    let bin = repo.stub("uv", "exit 3");
    let (exit_code, out) = gate(&repo, Some(&bin));
    assert_eq!(exit_code, 0, "{out}");
}

#[test]
fn a_go_import_added_without_go_mod_fails_the_gate() {
    let repo = go_repo();
    repo.put("go/app.go", IMPORTS_DEP.as_bytes());
    let (exit_code, out) = gate(&repo, None);
    assert_eq!(exit_code, 1, "{out}");
    assert!(
        out.contains(
            "- `go/go.mod` is out of step with the module's code: `go mod tidy -diff` would change it. Run `go mod \
             tidy` beside `go/go.mod` and add the result to the change.\n"
        ),
        "{out}"
    );
}

#[test]
fn a_go_import_added_with_go_mod_passes() {
    let repo = go_repo();
    repo.put("go/app.go", IMPORTS_DEP.as_bytes());
    let done = Command::new("go")
        .current_dir(repo.repo.join("go"))
        .args(["mod", "tidy"])
        .env("GOPROXY", "off")
        .env("GOFLAGS", "-mod=mod")
        .output()
        .unwrap();
    assert!(
        done.status.success(),
        "go mod tidy failed: {}",
        String::from_utf8_lossy(&done.stderr)
    );
    let (exit_code, out) = gate(&repo, None);
    assert_eq!(exit_code, 0, "{out}");
}

#[test]
fn a_module_of_a_workspace_whose_go_work_is_ignored_is_not_checked() {
    // b requires a only through the workspace, so `go mod tidy -diff` in b, which ignores go.work, cannot resolve it.
    let repo = Repo::with(&[
        ("gate.toml", b"[linters]\ngolangci-lint = []\n"),
        (".gitignore", b"go.work\n"),
        ("go.work", b"go 1.22\n\nuse (\n\t./a\n\t./b\n)\n"),
        ("a/go.mod", b"module example.com/a\n\ngo 1.22\n"),
        ("a/a.go", b"package a\n"),
        (
            "b/go.mod",
            b"module example.com/b\n\ngo 1.22\n\nrequire example.com/a v0.0.0\n",
        ),
        ("b/b.go", b"package b\n"),
    ]);
    repo.put("b/b.go", b"package b\n\nimport _ \"example.com/a\"\n");
    let (exit_code, out) = gate(&repo, None);
    assert_eq!(exit_code, 0, "{out}");
}

#[test]
fn a_module_a_go_work_does_not_use_is_checked() {
    let repo = go_repo();
    repo.commit(
        &[("go.work", b"go 1.22\n\nuse ./go/dep\n")],
        "workspace of dep alone",
    );
    repo.put("go/app.go", IMPORTS_DEP.as_bytes());
    let (exit_code, out) = gate(&repo, None);
    assert_eq!(exit_code, 1, "{out}");
    assert!(out.contains("- `go/go.mod` is out of step"), "{out}");
}

#[test]
fn a_uv_project_deleted_without_staging_is_not_checked() {
    let repo = uv_repo();
    std::fs::remove_dir_all(repo.repo.join("py")).unwrap();
    let bin = repo.stub("uv", "exit 3");
    let (exit_code, out) = gate(&repo, Some(&bin));
    assert_eq!(exit_code, 0, "{out}");
}

#[test]
fn a_go_module_deleted_without_staging_is_not_checked() {
    let repo = go_repo();
    std::fs::remove_dir_all(repo.repo.join("go")).unwrap();
    let bin = repo.stub("go", "exit 3");
    let (exit_code, out) = gate(&repo, Some(&bin));
    assert_eq!(exit_code, 0, "{out}");
}
