//! The surviving-mutants check over a real git repository's Go module, through the `gate` binary and its
//! quality.json: with a real gremlins, or a stub `gremlins` ahead of PATH where a test needs it to do what the real one
//! cannot be made to. golangci-lint is off, which would build the module once more.

use std::ffi::OsString;

use common::Repo;

mod common;

const GO_MOD: &str = "module example.com/calc\n\ngo 1.22\n";
const CALC: &str = "package calc\n\n// Add adds.\nfunc Add(a, b int) int {\n\treturn a + b\n}\n";
const CALC_TEST: &str = "package calc\n\nimport \"testing\"\n\nfunc TestAdd(t *testing.T) {\n\
                         \tif Add(1, 2) != 3 {\n\t\tt.Fatal(\"1 + 2 is not 3\")\n\t}\n}\n";

/// Checked's test notices each of its mutants; Unchecked's calls it and checks nothing; no test calls Untested.
/// Their `func` lines are 9, 14 and 19 of calc.go with them.
const ADDED: &str = "\n// Checked doubles a.\nfunc Checked(a int) int {\n\treturn a * 2\n}\n\n\
                     // Unchecked says whether a is big.\nfunc Unchecked(a int) bool {\n\treturn a > 3\n}\n\n\
                     // Untested clamps a at zero.\nfunc Untested(a int) int {\n\
                     \tif a > 0 {\n\t\treturn a\n\t}\n\treturn 0\n}\n";
const ADDED_TEST: &str = "package calc\n\nimport \"testing\"\n\nfunc TestChecked(t *testing.T) {\n\
                          \tif Checked(3) != 6 || Checked(0) != 0 {\n\t\tt.Fatal(\"wrong\")\n\t}\n}\n\n\
                          func TestUnchecked(t *testing.T) {\n\tUnchecked(1)\n}\n";

/// A repository whose base holds the module calc at `dir`, a directory with a slash or the top when empty.
fn repo(dir: &str) -> Repo {
    let files = [
        ("gate.toml".to_string(), "[linters]\ngolangci-lint = []\n".to_string()),
        (format!("{dir}go.mod"), GO_MOD.to_string()),
        (format!("{dir}calc.go"), CALC.to_string()),
        (format!("{dir}calc_test.go"), CALC_TEST.to_string()),
    ];
    let files: Vec<(&str, &[u8])> = files.iter().map(|(p, t)| (p.as_str(), t.as_bytes())).collect();
    Repo::with(&files)
}

/// A finding of the check: its path, line, own rule without the check's name, and message.
type Found = (Option<String>, Option<u32>, String, String);

/// The check's findings on the change from HEAD to the working tree of `repo`, every file in it tracked, with a
/// budget of `budget` seconds, the default when None, and `env` set for the gate.
fn findings(repo: &Repo, budget: Option<u64>, env: &[(&str, OsString)]) -> Vec<Found> {
    repo.git(&["add", "-A"]);
    let json = repo.outside.join("quality.json");
    let mut command = repo.every_check_command("HEAD");
    command.arg("--json").arg(&json);
    if let Some(budget) = budget {
        command.args(["--mutation-budget", &budget.to_string()]);
    }
    command.envs(env.iter().map(|(k, v)| (k, v)));
    let done = command.output().unwrap();
    assert!(matches!(done.status.code(), Some(0 | 1)), "{}", String::from_utf8_lossy(&done.stderr));
    let report: serde_json::Value = serde_json::from_slice(&std::fs::read(&json).unwrap()).unwrap();
    let mut out = vec![];
    for f in report["findings"].as_array().unwrap() {
        let Some(rule) = f["rule"].as_str().unwrap().strip_prefix("surviving-mutants ") else { continue };
        let path = f["path"].as_str().map(String::from);
        let line = f["line"].as_u64().map(|n| u32::try_from(n).unwrap());
        out.push((path, line, rule.to_string(), f["message"].as_str().unwrap().to_string()));
    }
    out
}

/// PATH with a `gremlins` that runs the sh `script` ahead of the rest.
fn gremlins_stub(repo: &Repo, script: &str) -> OsString {
    let bin = repo.stub("gremlins", script);
    format!("{}:{}", bin.display(), std::env::var("PATH").unwrap()).into()
}

/// Lines of `gremlins unleash --help` that define a flag the gate may pass or name one elsewhere: 0.6.0's, 0.8.0's,
/// 0.9.2's, whose exit statuses begin with flags too, and 0.10.0's.
const HELP_0_6_0: &str = "  -d, --dry-run                     find mutations but do not executes tests\n\
                          \x20     --threshold-mcover float      threshold for mutant-coverage percent\n";
const HELP_0_8_0: &str = "  -d, --dry-run[=true|false]                   find mutations but do not executes tests\n\
                          \x20     --coverage-profile string                reuse a pre-computed coverage profile\n\
                          \x20     --fail-on string                         a comma-separated list of statuses\n\
                          \x20     --mutant string                          test only the mutant with this ID\n\
                          \x20     --timeout-min duration                   the floor under each mutant's timeout\n\
                          \x20     --timeout-max duration                   the ceiling over each mutant's timeout\n\
                          \x20     --threshold-mcover float                 threshold for mutant-coverage percent\n";
const HELP_0_9_2: &str = "   12  a mutant ended in a status listed in --fail-on\n\
                          \x20  13  --mutant: a mutant LIVED\n\
                          \x20 -d, --dry-run[=true|false]                   find mutations but do not executes tests\n\
                          \x20     --coverage-profile string                reuse a pre-computed coverage profile\n\
                          \x20     --fail-on string                         a comma-separated list of statuses\n\
                          \x20     --mutant string                          test only the mutant with this ID\n\
                          \x20     --timeout-min duration                   the floor under each mutant's timeout\n\
                          \x20     --timeout-max duration                   the ceiling over each mutant's timeout\n\
                          \x20     --compile-allowance duration             how long its tests may take to build\n\
                          \x20     --threshold-mcover float                 threshold for mutant-coverage percent\n";
const HELP_0_10_0: &str = "   11  mutator coverage is below --threshold-mutant-coverage\n\
                           \x20 -d, --dry-run[=true|false]                   find mutations but do not executes tests\n\
                           \x20     --coverage-profile string                reuse a pre-computed coverage profile\n\
                           \x20     --fail-on string                         a comma-separated list of statuses\n\
                           \x20     --mutant string                          test only the mutant with this ID\n\
                           \x20     --timeout-min duration                   the floor under each mutant's timeout\n\
                           \x20     --timeout-max duration                   the ceiling over each mutant's timeout\n\
                           \x20     --compile-allowance duration             how long its tests may take to build\n\
                           \x20     --threshold-mutant-coverage float        threshold for mutant-coverage percent\n";

/// The sh script of a stub gremlins that prints `help` when asked for its flags, and otherwise runs `script`.
fn answering_help(help: &str, script: &str) -> String {
    format!("if [ \"$2\" = --help ]; then cat <<'HELP'\n{help}HELP\nexit 0; fi\n{script}")
}

#[test]
fn a_function_whose_mutants_survive_is_found_and_one_no_test_runs_is_untested() {
    let repo = repo("");
    repo.put("calc.go", format!("{CALC}{ADDED}").as_bytes());
    repo.put("more_test.go", ADDED_TEST.as_bytes());
    let found = findings(&repo, None, &[]);
    let places: Vec<_> = found.iter().map(|(path, line, rule, _)| (path.as_deref(), *line, rule.as_str())).collect();
    assert_eq!(places, [(Some("calc.go"), Some(14), "survived"), (Some("calc.go"), Some(19), "untested")], "{found:?}");
    assert!(
        found[0].3.starts_with("2 of 2 mutants of `Unchecked` survived its tests: line 15, column 11: "),
        "{found:?}"
    );
    assert_eq!(found[1].3, "2 mutants of `Untested` are on lines no test runs, so none of them can make one fail.");
}

#[test]
fn a_mutant_only_another_package_s_test_catches_is_caught() {
    let repo = repo("");
    // Only the package check's test calls Checked, and it notices each of Checked's mutants.
    let check_test = "package check\n\nimport (\n\t\"testing\"\n\n\t\"example.com/calc\"\n)\n\n\
                      func TestChecked(t *testing.T) {\n\tif calc.Checked(3) != 6 || calc.Checked(0) != 0 {\n\
                      \t\tt.Fatal(\"wrong\")\n\t}\n}\n";
    let checked = "\n// Checked doubles a.\nfunc Checked(a int) int {\n\treturn a * 2\n}\n";
    repo.put("calc.go", format!("{CALC}{checked}").as_bytes());
    repo.put("check/check_test.go", check_test.as_bytes());
    let found = findings(&repo, None, &[]);
    assert_eq!(found, [], "{found:?}");
}

#[test]
fn a_gremlins_configuration_in_the_module_changes_neither_what_it_prints_nor_its_exit() {
    let repo = repo("");
    // Silent, Killed lines alone, from gremlins 0.9 sent to stderr by a JSON report on stdout, a threshold that
    // Unchecked's survivors fail, which would exit 10, a timeout so short that every mutant would time out, and a dry
    // run, which tries none.
    let settings = "silent: true\nunleash:\n  output-statuses: k\n  output: \"-\"\n  timeout-coefficient: 1\n  \
                    dry-run: true\n  threshold:\n    efficacy: 90\n";
    repo.commit(&[(".gremlins.yaml", settings.as_bytes())], "gremlins' settings");
    repo.put("calc.go", format!("{CALC}{ADDED}").as_bytes());
    repo.put("more_test.go", ADDED_TEST.as_bytes());
    let found = findings(&repo, None, &[]);
    let places: Vec<_> = found.iter().map(|(path, line, rule, _)| (path.as_deref(), *line, rule.as_str())).collect();
    assert_eq!(places, [(Some("calc.go"), Some(14), "survived"), (Some("calc.go"), Some(19), "untested")], "{found:?}");
}

/// A module's .gremlins.yaml that keeps gremlins from mutating its files whose path from there matches `pattern`.
fn excluding(pattern: &str) -> String {
    format!("unleash:\n  exclude-files: [\"{pattern}\"]\n")
}

/// The message on `name`, a function that `exclude-files` in the module's .gremlins.yaml hides.
fn hidden(name: &str) -> String {
    format!("`{name}` was not mutation-tested: `exclude-files` in its module's `.gremlins.yaml` matches its file.")
}

#[test]
fn a_function_exclude_files_hides_is_not_mutated_and_one_in_another_file_is_judged() {
    let repo = repo("calc/");
    repo.commit(&[("calc/.gremlins.yaml", excluding("^calc").as_bytes())], "gremlins' settings");
    // Name holds nothing gremlins mutates, so the key keeps it from nothing.
    let name = "\n// Name names the package.\nfunc Name() string {\n\treturn \"calc\"\n}\n";
    repo.put("calc/calc.go", format!("{CALC}{ADDED}{name}").as_bytes());
    repo.put(
        "calc/other.go",
        b"package calc\n\n// Big says whether a is big.\nfunc Big(a int) bool {\n\treturn a > 3\n}\n",
    );
    let big_test = "\nfunc TestBig(t *testing.T) {\n\tBig(1)\n}\n";
    repo.put("calc/more_test.go", format!("{ADDED_TEST}{big_test}").as_bytes());
    let found = findings(&repo, None, &[]);
    let at = |line, name: &str| (Some("calc/calc.go".into()), Some(line), "not-mutated".into(), hidden(name));
    assert_eq!(found[..3], [at(9, "Checked"), at(14, "Unchecked"), at(19, "Untested")], "{found:?}");
    let others: Vec<_> =
        found[3..].iter().map(|(path, line, rule, _)| (path.as_deref(), *line, rule.as_str())).collect();
    assert_eq!(others, [(Some("calc/other.go"), Some(4), "survived")], "{found:?}");
}

#[test]
fn an_exclude_files_that_matches_no_changed_function_s_file_adds_no_finding() {
    let found = |settings: &str| {
        let repo = repo("");
        repo.commit(&[(".gremlins.yaml", settings.as_bytes())], "gremlins' settings");
        let name = "\n// Name names the package.\nfunc Name() string {\n\treturn \"calc\"\n}\n";
        repo.put("calc.go", format!("{CALC}{ADDED}{name}").as_bytes());
        repo.put("more_test.go", ADDED_TEST.as_bytes());
        let mut found = findings(&repo, None, &[]);
        // gremlins tries a function's mutants at once and prints each as it ends, so their order in a message varies.
        for f in &mut found {
            f.3 = f.3.split(": ").next().unwrap().to_string();
        }
        found
    };
    let with_key = found(&excluding("nowhere"));
    assert_eq!(with_key.len(), 2, "{with_key:?}");
    assert_eq!(with_key, found("silent: false\n"));
}

/// The check's findings within `budget` seconds, where a module's `.gremlins.yml` holds `settings`, the run that
/// mutates prints no mutant, and the dry run without `exclude-files` runs the sh `script`.
fn findings_of_dry_run(settings: &str, budget: Option<u64>, script: &str) -> Vec<Found> {
    let repo = repo("");
    repo.commit(&[(".gremlins.yml", settings.as_bytes())], "gremlins' settings");
    repo.put("calc.go", format!("{CALC}{ADDED}").as_bytes());
    let script = format!("case \" $* \" in *\" --dry-run=true --exclude-files= \"*) ;; *) exit 0;; esac\n{script}");
    findings(&repo, budget, &[("PATH", gremlins_stub(&repo, &answering_help(HELP_0_9_2, &script)))])
}

/// A dry run's line for a mutant of Checked, and for one of Unchecked a `//nomutant:` directive skips.
const DRY_RUN: &str = "echo '    RUNNABLE ARITHMETIC_BASE at calc.go:10:11 [calc.go:Checked:ARITHMETIC_BASE#1]'\n\
                       echo '     SKIPPED CONDITIONALS_BOUNDARY at calc.go:15:11'\n";

#[test]
fn only_a_function_with_a_mutant_to_try_without_exclude_files_is_hidden_by_it() {
    let message = hidden("Checked").replace(".yaml", ".yml");
    assert_eq!(
        findings_of_dry_run(&excluding("calc"), None, DRY_RUN),
        [(Some("calc.go".into()), Some(9), "not-mutated".into(), message)]
    );
}

#[test]
fn a_configuration_without_exclude_files_makes_no_dry_run() {
    assert_eq!(findings_of_dry_run("silent: true\n", None, DRY_RUN), []);
}

#[test]
fn a_dry_run_without_exclude_files_that_fails_is_not_run() {
    let message = "gremlins failed in the module at `.`, exiting with status 1: oh; that was a dry run without the \
                   `exclude-files` of its `.gremlins.yml`, so which changed functions the key hides is not known.";
    let found = findings_of_dry_run(&excluding("calc"), None, "echo 'ERROR: oh' >&2\nexit 1");
    assert_eq!(found, [(None, None, "not-run".into(), message.into())]);
}

#[test]
fn a_dry_run_without_exclude_files_the_budget_stops_is_budget_reached() {
    // 15 of the 18 seconds are the stop's.
    let found =
        findings_of_dry_run(&excluding("calc"), Some(18), &format!("{DRY_RUN}trap 'exit 0' INT\nsleep 30 & wait"));
    let rules: Vec<&str> = found.iter().map(|f| f.2.as_str()).collect();
    assert_eq!(rules, ["budget-reached", "not-mutated"], "{found:?}");
    assert_eq!(
        found[0].3,
        "budget reached before gremlins had listed the mutants that `exclude-files` in the `.gremlins.yml` of the \
         module at `.` hides: the 18 seconds of `--mutation-budget` ran out, so the key may hide more changed \
         functions."
    );
}

#[test]
fn every_module_s_mutants_are_tried_before_the_budget_goes_to_what_exclude_files_hides() {
    let repo = repo("a/");
    repo.commit(
        &[
            ("a/.gremlins.yaml", excluding("nowhere").as_bytes()),
            ("b/.gremlins.yaml", excluding("nowhere").as_bytes()),
            ("b/go.mod", b"module example.com/b\n\ngo 1.22\n"),
            ("b/calc.go", CALC.as_bytes()),
        ],
        "b, and gremlins' settings",
    );
    for dir in ["a/", "b/"] {
        repo.put(format!("{dir}calc.go"), format!("{CALC}{ADDED}").as_bytes());
    }
    // Each module's mutants are tried at once, with none printed of Unchecked and Untested; a dry run outlasts the
    // budget, of whose 20 seconds 15 are the stop's.
    let script = "case \" $* \" in *\" --dry-run=true \"*) trap 'exit 0' INT; sleep 30 & wait; exit 0;; esac\n\
                  echo '      KILLED ARITHMETIC_BASE at calc.go:10:11 [calc.go:Checked:ARITHMETIC_BASE#1]'";
    let found = findings(&repo, Some(20), &[("PATH", gremlins_stub(&repo, &answering_help(HELP_0_9_2, script)))]);
    let stopped = "budget reached before gremlins had listed the mutants that `exclude-files` in the \
                   `.gremlins.yaml` of the module at `a` hides: the 20 seconds of `--mutation-budget` ran out, so the \
                   key may hide more changed functions.";
    let unreached = "the budget ran out before gremlins listed the mutants that `exclude-files` in the \
                     `.gremlins.yaml` of the module at `b` hides, so which changed functions the key hides is not \
                     known.";
    assert_eq!(
        found,
        [(None, None, "budget-reached".into(), stopped.into()), (None, None, "not-run".into(), unreached.into())]
    );
    let report: serde_json::Value =
        serde_json::from_slice(&std::fs::read(repo.outside.join("quality.json")).unwrap()).unwrap();
    let counts = &report["metrics"]["mutation"]["go"];
    assert_eq!((&counts["killed"], &counts["budget_reached"]), (&2.into(), &false.into()), "{counts}");
}

#[test]
fn a_function_whose_edit_only_removes_lines_is_mutated_in_a_module_below_the_top() {
    let repo = repo("calc/");
    // Clamp's guard clause goes; what is left, a > 3, no test checks.
    let clamp = "\n// Clamp says whether a is big.\nfunc Clamp(a int) bool {\n\tif a < 0 {\n\t\treturn false\n\t}\n\
                 \treturn a > 3\n}\n";
    repo.commit(
        &[
            ("calc/calc.go", format!("{CALC}{clamp}").as_bytes()),
            (
                "calc/clamp_test.go",
                b"package calc\n\nimport \"testing\"\n\nfunc TestClamp(t *testing.T) {\n\
                                 \tClamp(1)\n}\n",
            ),
        ],
        "a guard",
    );
    let unguarded = clamp.replace("\tif a < 0 {\n\t\treturn false\n\t}\n", "");
    repo.put("calc/calc.go", format!("{CALC}{unguarded}").as_bytes());
    let found = findings(&repo, None, &[]);
    let places: Vec<_> = found.iter().map(|(path, line, rule, _)| (path.as_deref(), *line, rule.as_str())).collect();
    assert_eq!(places, [(Some("calc/calc.go"), Some(9), "survived")], "{found:?}");
}

#[test]
fn a_change_to_the_tests_alone_never_starts_gremlins() {
    let repo = repo("");
    repo.put("more_test.go", b"package calc\n\nimport \"testing\"\n\nfunc TestMore(t *testing.T) {\n\tAdd(1, 1)\n}\n");
    let ran = repo.outside.join("ran");
    let path = gremlins_stub(&repo, &format!("echo ran > '{}'; exit 1", ran.display()));
    assert_eq!(findings(&repo, None, &[("PATH", path)]), vec![]);
    assert!(!ran.exists());
}

#[test]
fn a_function_whose_edit_only_touches_its_comments_and_layout_is_not_mutated() {
    let repo = repo("");
    repo.put("calc.go", CALC.replace("\treturn a + b\n", "\t// The sum.\n\treturn a +\n\t\tb\n").as_bytes());
    let ran = repo.outside.join("ran");
    let path = gremlins_stub(&repo, &format!("echo ran > '{}'; exit 1", ran.display()));
    assert_eq!(findings(&repo, None, &[("PATH", path)]), vec![]);
    assert!(!ran.exists());
}

#[test]
fn a_function_whose_signature_alone_changes_is_mutated() {
    let repo = repo("");
    // Sub's parameters swap and its body stays; its test calls it and checks nothing.
    let sub = |params: &str| format!("{CALC}\n// Sub subtracts.\nfunc Sub({params} int) int {{\n\treturn a - b\n}}\n");
    repo.commit(
        &[
            ("calc.go", sub("a, b").as_bytes()),
            ("sub_test.go", b"package calc\n\nimport \"testing\"\n\nfunc TestSub(t *testing.T) {\n\tSub(3, 1)\n}\n"),
        ],
        "Sub",
    );
    repo.put("calc.go", sub("b, a").as_bytes());
    let found = findings(&repo, None, &[]);
    let places: Vec<_> = found.iter().map(|(path, line, rule, _)| (path.as_deref(), *line, rule.as_str())).collect();
    assert_eq!(places, [(Some("calc.go"), Some(9), "survived")], "{found:?}");
}

#[test]
fn a_function_only_under_a_directory_the_go_tool_skips_gives_no_finding() {
    let repo = repo("");
    // `./...` passes over a directory whose name starts with `_`, and so does gremlins' walk, which from 0.8 exits 20
    // on a diff that names no file it walked: the gate reads no Go there (lang_go::is_go), so it never hands gremlins
    // one.
    repo.put(
        "_examples/x.go",
        b"package examples\n\n// Twice doubles a.\nfunc Twice(a int) int {\n\treturn a * 2\n}\n",
    );
    let found = findings(&repo, None, &[]);
    assert_eq!(found, [], "{found:?}");
}

#[test]
fn a_module_whose_tests_fail_is_not_run() {
    let repo = repo("");
    repo.put("calc.go", format!("{CALC}{ADDED}").as_bytes());
    let failing = b"package calc\n\nimport \"testing\"\n\nfunc TestNo(t *testing.T) {\n\tt.Fatal(\"no\")\n}\n";
    repo.put("more_test.go", failing);
    let found = findings(&repo, None, &[]);
    assert_eq!(found.len(), 1, "{found:?}");
    let (path, line, rule, message) = &found[0];
    assert_eq!((path.as_deref(), *line, rule.as_str()), (None, None, "not-run"), "{message}");
    assert!(
        message.starts_with(
            "gremlins failed in the module at `.`, exiting with status 1: failed to gather \
                                 coverage"
        ),
        "{message}"
    );
    assert!(message.ends_with("; the change's Go was not mutation-tested."), "{message}");
}

#[test]
fn a_coverage_profile_the_module_s_configuration_names_does_not_stand_in_for_a_run_of_its_tests() {
    let repo = repo("");
    // From 0.8 gremlins would take the profile for a green run, and count every mutant caught by the failing test.
    let settings = b"unleash:\n  coverage-profile: cover.out\n  coverage-elapsed: 1s\n";
    let profile = b"mode: set\nexample.com/calc/calc.go:9.29,11.2 1 1\n";
    repo.commit(&[(".gremlins.yaml", settings), ("cover.out", profile)], "gremlins' settings");
    repo.put("calc.go", format!("{CALC}{ADDED}").as_bytes());
    let failing = b"package calc\n\nimport \"testing\"\n\nfunc TestNo(t *testing.T) {\n\tt.Fatal(\"no\")\n}\n";
    repo.put("more_test.go", failing);
    let found = findings(&repo, None, &[]);
    let rules: Vec<&str> = found.iter().map(|f| f.2.as_str()).collect();
    assert_eq!(rules, ["not-run"], "{found:?}");
    assert!(found[0].3.contains("failed to gather coverage"), "{found:?}");
}

#[test]
fn gremlins_runs_in_the_copy_on_the_gate_s_diff_and_is_stopped_with_sigint() {
    let repo = repo("calc/");
    repo.put("calc/calc.go", format!("{CALC}{ADDED}").as_bytes());
    repo.put("calc/.jj/repo/store/type", b"git");
    let record = repo.outside.join("record");
    // The diff is what git gives when asked as gremlins 0.6.0 asks and as 0.7.0 to 0.9.2 do, from the module's
    // directory, and the untracked files what it gives when asked as 0.8.0 to 0.9.2 ask (internal/diff/parse.go, git.go
    // from 0.9), in a directory 0.9's search for a repository stops at; the mutant is printed as 0.8.0 prints it, with
    // its id; a SIGINT is recorded, and ends the stub.
    let script = format!(
        "{{ pwd; printf '%s\\n' \"$@\"; echo \"color=$NO_COLOR token=${{JENKINS_TOKEN-unset}} goflags=$GOFLAGS\"; \
         test -f .git && echo \"git: $(wc -c < .git)\"; test -e .jj || echo 'jj: none'; \
         git diff --merge-base \"${{11}}\"; git -C \"$PWD\" diff --relative --merge-base \"${{11}}\"; \
         git -C \"$PWD\" ls-files -z --others --exclude-standard; echo \"ls-files: $?\"; \
         git --version; }} > '{0}'\n\
         echo '       LIVED CONDITIONALS_BOUNDARY at calc.go:15:11 [calc.go:Unchecked:CONDITIONALS_BOUNDARY#1]'\n\
         trap 'echo interrupted >> \"{0}\"; exit 0' INT\nsleep 30 & wait",
        record.display()
    );
    let env =
        [("PATH", gremlins_stub(&repo, &answering_help(HELP_0_6_0, &script))), ("JENKINS_TOKEN", "secret".into())];
    // 15 of the 18 seconds are the stop's.
    let found = findings(&repo, Some(18), &env);
    let rules: Vec<&str> = found.iter().map(|f| f.2.as_str()).collect();
    assert_eq!(rules, ["budget-reached", "survived"], "{found:?}");
    assert_eq!(
        found[0].3,
        "budget reached after 1 of the mutants gremlins made of the module at `calc`: it was \
                            stopped at 18 seconds (`--mutation-budget`), so the mutants it did not try may survive \
                            too."
    );
    assert_eq!(
        found[1].3,
        "1 of 1 mutants of `Unchecked` survived its tests: line 15, column 11: \
                            CONDITIONALS_BOUNDARY."
    );
    let recorded = std::fs::read_to_string(&record).unwrap();
    let lines: Vec<&str> = recorded.lines().collect();
    assert!(std::path::Path::new(lines[0]).ends_with("tree/calc"), "{recorded}");
    let base = repo.git(&["rev-parse", "HEAD"]);
    let argv = [
        "unleash",
        "--silent=false",
        "--output-statuses",
        "lctkvsref",
        "--output=",
        "--threshold-efficacy",
        "0",
        "--timeout-coefficient",
        "10",
        "--diff",
        base.trim(),
        "--coverpkg",
        "./...",
        "--integration",
        "--dry-run=false",
        "--threshold-mcover=0",
    ];
    assert_eq!(lines[1..17], argv);
    assert!(lines[17].starts_with("color=1 token=unset goflags=") && lines[17].ends_with(" -count=1"), "{recorded}");
    // An empty file .git, and none of the change's .jj, for which gremlins 0.9 would ask jj.
    assert_eq!(lines[18..20], ["git: 0", "jj: none"], "{recorded}");
    let diff = "diff --git a/calc.go b/calc.go\n--- a/calc.go\n+++ b/calc.go\n@@ -0,0 +9,3 @@\n+\n+\n+\n\
                @@ -0,0 +14,3 @@\n+\n+\n+\n@@ -0,0 +19,6 @@\n+\n+\n+\n+\n+\n+\n";
    assert_eq!(lines[20..38].join("\n") + "\n", diff);
    assert_eq!(lines[38..56].join("\n") + "\n", diff);
    assert_eq!(lines[56], "ls-files: 0", "{recorded}");
    assert!(lines[57].starts_with("git version "), "{recorded}");
    assert_eq!(lines.last(), Some(&"interrupted"));
}

#[test]
fn gremlins_0_9_2_s_run_timed_out_mutants_are_caught_and_flaky_ones_survive() {
    let repo = repo("");
    repo.put("calc.go", format!("{CALC}{ADDED}").as_bytes());
    // Lines as gremlins 0.9.2 prints them: Checked's mutants ran past their timeout or were killed, one of Unchecked's
    // lived and one was killed, then passed a rerun under `--confirm-kills`, and Untested's are on lines no test runs.
    let script = "cat <<'EOF'\n\
                  Gathering coverage... done in 1.2s\n\
                  RUN TIMED OUT ARITHMETIC_BASE at calc.go:10:11 [calc.go:Checked:ARITHMETIC_BASE#1]\n\
                  \x20   TIMED OUT INVERT_NEGATIVES at calc.go:10:9 [calc.go:Checked:INVERT_NEGATIVES#1]\n\
                  \x20       LIVED CONDITIONALS_BOUNDARY at calc.go:15:11 [calc.go:Unchecked:CONDITIONALS_BOUNDARY#1]\n\
                  \x20               not caught by: TestUnchecked\n\
                  \x20       FLAKY CONDITIONALS_NEGATION at calc.go:15:11 [calc.go:Unchecked:CONDITIONALS_NEGATION#1]\n\
                  \x20 NOT COVERED CONDITIONALS_BOUNDARY at calc.go:20:7 [calc.go:Untested:CONDITIONALS_BOUNDARY#1]\n\
                  EOF\n";
    let found = findings(&repo, None, &[("PATH", gremlins_stub(&repo, &answering_help(HELP_0_9_2, script)))]);
    let at = |line, rule: &str, message: &str| (Some("calc.go".into()), Some(line), rule.into(), message.into());
    assert_eq!(
        found,
        [
            at(
                14,
                "survived",
                "2 of 2 mutants of `Unchecked` survived its tests: line 15, column 11: CONDITIONALS_BOUNDARY; line 15, \
                 column 11: CONDITIONALS_NEGATION."
            ),
            at(19, "untested", "1 mutants of `Untested` are on lines no test runs, so none of them can make one fail."),
        ]
    );
}

/// The findings on a change that adds [`ADDED`], under a stub gremlins that prints `mutants` and `ERROR: said`, then
/// exits with `exit_code`.
fn findings_at_exit(exit_code: i32, mutants: &str, said: &str) -> Vec<Found> {
    let repo = repo("");
    repo.put("calc.go", format!("{CALC}{ADDED}").as_bytes());
    let script = format!("cat <<'EOF'\n{mutants}EOF\necho 'ERROR: {said}' >&2\nexit {exit_code}\n");
    findings(&repo, None, &[("PATH", gremlins_stub(&repo, &answering_help(HELP_0_9_2, &script)))])
}

/// A timed-out mutant each of Checked and Unchecked, as gremlins 0.8.0 prints them.
const TIMED_OUT: &str = "  TIMED OUT ARITHMETIC_BASE at calc.go:10:11 [calc.go:Checked:ARITHMETIC_BASE#1]\n\
                         \x20 TIMED OUT ARITHMETIC_BASE at calc.go:15:11 [calc.go:Unchecked:ARITHMETIC_BASE#1]\n";

#[test]
fn a_module_whose_mutants_all_timed_out_has_them_caught() {
    assert_eq!(findings_at_exit(19, TIMED_OUT, "no mutant reached a verdict"), []);
}

#[test]
fn a_module_whose_mutants_all_errored_is_not_run_at_each_function() {
    let errored = TIMED_OUT.replace("TIMED OUT", "  ERRORED");
    let at = |line, name: &str, example: &str| {
        let message = format!(
            "gremlins could not run the tests of 1 mutants of `{name}`, or they ended without a verdict, so its tests \
             judged none of them: {example}."
        );
        (Some("calc.go".into()), Some(line), "not-run".into(), message)
    };
    assert_eq!(
        findings_at_exit(19, &errored, "no mutant reached a verdict"),
        [
            at(9, "Checked", "line 10, column 11: ARITHMETIC_BASE"),
            at(14, "Unchecked", "line 15, column 11: ARITHMETIC_BASE"),
        ]
    );
}

#[test]
fn a_run_that_misses_a_threshold_or_ends_in_a_fail_on_status_has_its_mutants_judged() {
    let lived = "       LIVED CONDITIONALS_BOUNDARY at calc.go:15:11 [calc.go:Unchecked:CONDITIONALS_BOUNDARY#1]\n";
    let judged = findings_at_exit(0, lived, "");
    assert_eq!(judged.iter().map(|f| (f.1, f.2.as_str())).collect::<Vec<_>>(), [(Some(14), "survived")]);
    for (exit_code, said) in [
        (10, "below efficacy-threshold"),
        (11, "below mutant coverage-threshold"),
        (12, "mutants in a --fail-on status"),
    ] {
        assert_eq!(findings_at_exit(exit_code, lived, said), judged, "exit status {exit_code}");
    }
}

#[test]
fn gremlins_is_given_a_value_for_each_flag_its_help_defines_and_no_other() {
    let mcover = "--threshold-mcover=0";
    let since_0_8 = ["--fail-on=", "--timeout-min=0s", "--timeout-max=0s", "--mutant=", "--coverage-profile="];
    let since_0_9 = [&since_0_8[..], &["--compile-allowance=0s"]].concat();
    for (help, wanted) in [
        (HELP_0_6_0, vec![mcover]),
        (HELP_0_8_0, [&[mcover], &since_0_8[..]].concat()),
        (HELP_0_9_2, [&[mcover], &since_0_9[..]].concat()),
        (HELP_0_10_0, [&["--threshold-mutant-coverage=0"], &since_0_9[..]].concat()),
    ] {
        let repo = repo("");
        repo.put("calc.go", format!("{CALC}{ADDED}").as_bytes());
        let record = repo.outside.join("record");
        let script = answering_help(help, &format!("printf '%s\\n' \"$@\" > '{}'", record.display()));
        assert_eq!(findings(&repo, None, &[("PATH", gremlins_stub(&repo, &script))]), []);
        let recorded = std::fs::read_to_string(&record).unwrap();
        let given: Vec<&str> = recorded.lines().skip_while(|arg| *arg != "--dry-run=false").skip(1).collect();
        assert_eq!(given, wanted, "{help}");
    }
}

#[test]
fn a_key_gremlins_refuses_the_run_for_is_named_however_long_the_path_of_the_module() {
    let module = format!("{}/", "a_long_directory_name/".repeat(8).trim_end_matches('/'));
    let repo = repo(&module);
    repo.put(format!("{module}calc.go"), format!("{CALC}{ADDED}").as_bytes());
    // As gremlins 0.8.0 and 0.9.2 refuse a file that sets `mutant`, which only the command line may.
    let script =
        "echo \"ERROR: initialization error: $PWD/.gremlins.yaml: unknown keys in config: \\\"unleash.mutant\\\"\" \
                  >&2\nexit 1";
    let found = findings(&repo, None, &[("PATH", gremlins_stub(&repo, &answering_help(HELP_0_9_2, script)))]);
    let message = format!(
        "gremlins failed in the module at `{}`, exiting with status 1: initialization error: .gremlins.yaml: unknown \
         keys in config: \"unleash.mutant\"; the change's Go was not mutation-tested.",
        module.trim_end_matches('/')
    );
    assert_eq!(found, [(None, None, "not-run".into(), message)]);
}

#[test]
fn a_gremlins_that_is_killed_is_quoted_past_its_warnings_of_deprecated_names() {
    let repo = repo("");
    repo.put("calc.go", format!("{CALC}{ADDED}").as_bytes());
    // As gremlins 0.10.0 says that the module's .gremlins.yaml sets a key by its old name.
    let script = "echo 'WARNING: cache-dir is deprecated, use unleash.test-map-dir' >&2\n\
                  echo 'Gathering coverage...' >&2\nkill -KILL $$";
    let found = findings(&repo, None, &[("PATH", gremlins_stub(&repo, &answering_help(HELP_0_10_0, script)))]);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].3.contains(": Gathering coverage...; "), "{found:?}");
}

#[test]
fn a_package_threshold_gremlins_refuses_the_run_for_is_named() {
    let said = "unleash.threshold.packages: \"example.com/calc/nope\" matches no package in module example.com/calc";
    let message = format!(
        "gremlins failed in the module at `.`, exiting with status 1: {said}; the change's Go was not mutation-tested."
    );
    assert_eq!(findings_at_exit(1, "", said), [(None, None, "not-run".into(), message)]);
}

#[test]
fn a_gremlins_that_cannot_list_its_flags_is_not_run() {
    let repo = repo("");
    repo.put("calc.go", format!("{CALC}{ADDED}").as_bytes());
    let found = findings(&repo, None, &[("PATH", gremlins_stub(&repo, "echo oh >&2; exit 2"))]);
    let message = "`gremlins unleash --help`, which lists the flags it has, failed in the module at `.` with exit \
                   status 2: oh; the change's Go was not mutation-tested.";
    assert_eq!(found, [(None, None, "not-run".into(), message.into())]);
}

#[test]
fn a_gremlins_that_fails_is_not_run_whatever_mutants_it_printed() {
    let message = "gremlins failed in the module at `.`, exiting with status 1: oh; the change's Go was not \
                   mutation-tested.";
    assert_eq!(findings_at_exit(1, TIMED_OUT, "oh"), [(None, None, "not-run".into(), message.into())]);
}

#[test]
fn each_module_runs_in_turn_until_the_budget_runs_out() {
    let repo = repo("a/");
    repo.commit(&[("b/go.mod", b"module example.com/b\n\ngo 1.22\n"), ("b/calc.go", CALC.as_bytes())], "b");
    for dir in ["a/", "b/"] {
        repo.put(format!("{dir}calc.go"), format!("{CALC}{ADDED}").as_bytes());
    }
    assert_eq!(
        findings(&repo, Some(1), &[]),
        vec![
        (
            None,
            None,
            "budget-reached".into(),
            "budget reached before gremlins started on the module at `a`: the 1 seconds of `--mutation-budget` left \
             too little to run and stop it, so its mutants were not tried."
                .into(),
        ),
        (
            None,
            None,
            "not-run".into(),
            "the budget ran out before gremlins reached the module at `b`; the change's Go was not mutation-tested."
                .into(),
        ),
    ]
    );
}

#[test]
fn a_gremlins_that_is_missing_is_not_run() {
    let repo = repo("");
    repo.put("calc.go", format!("{CALC}{ADDED}").as_bytes());
    // PATH holds git and nothing else.
    let found = std::process::Command::new("sh").args(["-c", "command -v git"]).output().unwrap();
    let git = String::from_utf8(found.stdout).unwrap();
    let bin = repo.outside.join("git-only");
    std::fs::create_dir_all(&bin).unwrap();
    std::os::unix::fs::symlink(git.trim(), bin.join("git")).unwrap();
    let found = findings(&repo, None, &[("PATH", bin.into_os_string())]);
    assert_eq!(
        found,
        vec![(
        None,
        None,
        "not-run".into(),
        "could not start gremlins: No such file or directory (os error 2); the change's Go was not mutation-tested."
            .into(),
    )]
    );
}

#[test]
fn a_test_that_removes_the_module_s_configuration_does_not_change_what_exclude_files_is_known_to_hide() {
    let repo = repo("");
    // Only under coverage, as gremlins first runs the module's tests, so that no other check's run removes it.
    let removing = "package calc\n\nimport (\n\t\"os\"\n\t\"testing\"\n)\n\nfunc TestMain(m *testing.M) {\n\
                    \tif testing.CoverMode() != \"\" {\n\t\t_ = os.Remove(\".gremlins.yaml\")\n\t}\n\tos.Exit(m.Run())\n}\n";
    repo.commit(
        &[(".gremlins.yaml", excluding("^calc").as_bytes()), ("main_test.go", removing.as_bytes())],
        "gremlins' settings",
    );
    repo.put("calc.go", CALC.replace("a + b", "b + a").as_bytes());
    let at_add = (Some("calc.go".into()), Some(4), "not-mutated".into(), hidden("Add"));
    assert_eq!(findings(&repo, None, &[]), [at_add]);
}
