//! The test-integrity check on Go tests read by lang_go, over a small Go module `calc` with its code in calc.go and its
//! tests in calc_test.go: removed tests and subtests, skips, build constraints, fewer assertions, changed expected
//! values and swallowed errors.

mod common;

use checks::integrity::{edits_code, weakened_tests};
use checks::{ChangedFile, Finding};
use common::{added, changed, deleted, edited};

const CALC: &str = "\
package calc

func Add(a, b int) int {
	return a + b
}
";

const CALC_TEST: &str = r#"package calc

import (
	"testing"

	"github.com/stretchr/testify/require"
)

func TestAdd(t *testing.T) {
	if got := Add(1, 2); got != 3 {
		t.Errorf("Add(1, 2) = %d, want 3", got)
	}
	t.Run("negative", func(t *testing.T) {
		require.Equal(t, -2, Add(-1, -1))
	})
	for _, c := range []struct{ a, b, want int }{{1, 1, 2}} {
		t.Run(c.name(), func(t *testing.T) {
			if Add(c.a, c.b) != c.want {
				t.Fatal("wrong")
			}
		})
	}
}

func BenchmarkAdd(b *testing.B) {
	for range b.N {
		Add(1, 2)
	}
}

func FuzzAdd(f *testing.F) {
	f.Fuzz(func(t *testing.T, a int) {
		if Add(a, 0) != a {
			t.Fail()
		}
	})
}
"#;

const CALC_PATH: &str = "calc/calc.go";
const TEST_PATH: &str = "calc/calc_test.go";

/// `text` with its first `old` replaced by `new`; panics where `old` is not in it.
fn edit(text: &str, old: &str, new: &str) -> String {
    assert!(text.contains(old), "{old:?} is not in the text");
    text.replacen(old, new, 1)
}

/// Whether the change of `files` edits the code under test, as the gate tells it: a file that is not a `_test.go`
/// file that [`edits_code`] says it edits.
fn code_changed(files: &[ChangedFile]) -> bool {
    let code = |side: &Option<checks::Side>| side.as_ref().is_some_and(|s| !s.among_tests);
    files.iter().any(|f| (code(&f.before) || code(&f.after)) && edits_code(f))
}

/// The check's findings on the change of `files`, its code_changed as the gate tells it.
fn check(files: &[ChangedFile]) -> Vec<Finding> {
    weakened_tests(files, code_changed(files))
}

/// (line, rule) of each finding, the rule without the check's name, each on the test file.
fn wheres(found: &[Finding]) -> Vec<(Option<u32>, String)> {
    found
        .iter()
        .map(|f| {
            assert_eq!(f.path.as_deref(), Some(TEST_PATH.as_ref()), "{f:?}");
            (f.line, f.rule.strip_prefix("test-integrity ").expect("a test-integrity rule").to_string())
        })
        .collect()
}

fn at(line: u32, rule: &str) -> (Option<u32>, String) {
    (Some(line), rule.into())
}

#[test]
fn the_tests_are_the_go_test_functions_and_the_subtests_named_by_a_literal() {
    let file = lang_go::read(CALC_TEST.as_bytes(), true).unwrap();
    let tests: Vec<_> = file.tests.iter().map(|t| (t.name.as_str(), t.line, t.assertions.len())).collect();
    assert_eq!(tests, [("TestAdd", 9, 3), ("TestAdd/negative", 13, 1), ("BenchmarkAdd", 25, 0), ("FuzzAdd", 31, 1)]);
    let first = &file.tests[0].assertions[0];
    assert_eq!(first.literals, ["1", "2", "3", "\"Add(1, 2) = %d, want 3\""]);
    assert_eq!(model::first_line(&first.text), "if got := Add(1, 2); got != 3 {");
    // `got` and `t` are the test's own names.
    assert_eq!(first.reads, ["Add"]);
    // The case of its table is an assertion too.
    let case = &file.tests[0].assertions[1];
    assert_eq!((case.line, case.text.as_str(), case.literals.len()), (16, "{1, 1, 2}", 3));
}

#[test]
fn what_is_not_named_or_typed_as_a_test_is_none() {
    let source = r#"package calc

import tst "testing"

func Testlower(t *tst.T) {}
func TestWrongType(t *testing.T) {}
func TestTwo(t *tst.T, n int) {}
func TestMain(m *tst.M) {}
func (s suite) TestMethod(t *tst.T) {}
func Test(t *tst.T) {
	t.Run(name, func(t *tst.T) { t.Error("x") })
}
"#;
    let file = lang_go::read(source.as_bytes(), true).unwrap();
    let tests: Vec<_> = file.tests.iter().map(|t| (t.name.as_str(), t.assertions.len())).collect();
    assert_eq!(tests, [("Test", 1)]);
    assert!(
        lang_go::read(CALC_TEST.as_bytes(), false).unwrap().tests.is_empty(),
        "a file not among the tests has none"
    );
}

#[test]
fn testify_s_assert_and_require_are_assertions_under_the_names_they_are_imported_by() {
    let source = r#"package calc

import (
	"testing"

	"github.com/stretchr/testify/assert"
	must "github.com/stretchr/testify/require"
)

func TestAdd(t *testing.T) {
	assert.Equal(t, 3, Add(1, 2))
	must.Equal(t, 4, Add(2, 2))
	a := assert.New(t)
	require.Equal(t, 5, Add(2, 3))
	_ = a
}
"#;
    let file = lang_go::read(source.as_bytes(), true).unwrap();
    let texts: Vec<&str> = file.tests[0].assertions.iter().map(|a| a.text.as_str()).collect();
    assert_eq!(texts, ["assert.Equal(t, 3, Add(1, 2))", "must.Equal(t, 4, Add(2, 2))"]);
    let fewer = edit(source, "\tassert.Equal(t, 3, Add(1, 2))\n", "");
    assert_eq!(wheres(&check(&[edited(TEST_PATH, source, &fewer)])), [at(10, "fewer-assertions")]);
}

#[test]
fn the_methods_of_a_name_bound_to_testify_s_new_are_assertions() {
    let source = r#"package calc

import (
	"testing"

	"github.com/stretchr/testify/assert"
	must "github.com/stretchr/testify/require"
)

func TestAdd(t *testing.T) {
	a := assert.New(t)
	var r = must.New(t)
	a.Equal(3, Add(1, 2))
	t.Run("negative", func(t *testing.T) {
		r.Equal(-2, Add(-1, -1))
	})
	b := a
	b.Equal(4, Add(2, 2))
}
"#;
    let file = lang_go::read(source.as_bytes(), true).unwrap();
    let texts: Vec<&str> = file.tests.iter().flat_map(|t| &t.assertions).map(|a| a.text.as_str()).collect();
    assert_eq!(texts, ["a.Equal(3, Add(1, 2))", "r.Equal(-2, Add(-1, -1))"]);
    let fewer = edit(source, "\ta.Equal(3, Add(1, 2))\n", "");
    assert_eq!(wheres(&check(&[edited(TEST_PATH, source, &fewer)])), [at(10, "fewer-assertions")]);
}

/// Tests that assert through helpers of the file: `check` fails its test itself, `checkAll` through `check2`, `log`
/// fails nothing, `t.Run`'s literal passes its own `t` on, `ok` and `both` are asserted through by their results
/// tested or deferred, and `newServer`, a fixture whose result is kept, or returned from a test's closure, sets up.
const HELPER_TEST: &str = r#"package calc

import "testing"

func TestAdd(t *testing.T) {
	check(t, Add(1, 2), 3)
	checkAll(t, Add(2, 2), 4)
	log(t, Add(3, 3))
	t.Run("negative", func(t *testing.T) {
		check(t, Add(-1, -1), -2)
	})
	other(Add(1, 1), 2)
	if !ok(t, Add(4, 4), 8) {
		return
	}
	defer check(t, Add(0, 0), 0)
	for !ok(t, Add(5, 5), 10) {
		break
	}
	both(t, Add(0, 1), Add(1, 1))
	srv := newServer(t, ":8080")
	other(srv, 1)
	mk := func() int { return newServer(t, ":9090") }
	other(mk(), 1)
	other(ok(t, 1, 1), true)
}

func ok(t *testing.T, got, want int) bool {
	if got != want {
		t.Error("wrong")
		return false
	}
	return true
}

func both(t *testing.T, a, b int) bool {
	return ok(t, a, 1) && (ok(t, b, 2))
}

func newServer(t *testing.T, addr string) int {
	if addr == "" {
		t.Fatal("no address")
	}
	return 1
}

func check(t *testing.T, got, want int) {
	t.Helper()
	if got != want {
		t.Errorf("got %d, want %d", got, want)
	}
}

func checkAll(tb testing.TB, got, want int) {
	check2(tb, got, want)
}

func check2(tb testing.TB, got, want int) {
	if got != want {
		tb.Fatal("wrong")
	}
}

func log(t *testing.T, got int) {
	t.Log(got)
}

func other(got, want int) bool {
	return got == want
}
"#;

#[test]
fn a_call_of_a_helper_of_the_file_that_fails_the_test_it_is_passed_is_an_assertion() {
    let file = lang_go::read(HELPER_TEST.as_bytes(), true).unwrap();
    let asserted: Vec<(&str, Vec<&str>)> = (file.tests.iter())
        .map(|t| (t.name.as_str(), t.assertions.iter().map(|a| a.text.as_str()).collect()))
        .collect();
    assert_eq!(
        asserted,
        [
            (
                "TestAdd",
                vec![
                    "check(t, Add(1, 2), 3)",
                    "checkAll(t, Add(2, 2), 4)",
                    "ok(t, Add(4, 4), 8)",
                    "check(t, Add(0, 0), 0)",
                    "ok(t, Add(5, 5), 10)",
                    "both(t, Add(0, 1), Add(1, 1))",
                ]
            ),
            ("TestAdd/negative", vec!["check(t, Add(-1, -1), -2)"]),
        ]
    );
    let fewer = edit(HELPER_TEST, "\tcheck(t, Add(1, 2), 3)\n", "");
    assert_eq!(wheres(&check(&[edited(TEST_PATH, HELPER_TEST, &fewer)])), [at(5, "fewer-assertions")]);
    let changed = edit(HELPER_TEST, "Add(1, 2), 3)", "Add(1, 2), 4)");
    let calc = edit(CALC, "a + b", "a + b + 1");
    let found = check(&[edited(CALC_PATH, CALC, &calc), edited(TEST_PATH, HELPER_TEST, &changed)]);
    assert_eq!(wheres(&found), [at(6, "expected-value-changed")]);
}

/// Examples: two with their output to check, and one with none, which `go test` compiles but does not run. The
/// trailing comment of `ExampleAdd` is a comment group of its own, as go/parser groups comments.
const EXAMPLE_TEST: &str = r#"package calc

import "fmt"

func ExampleAdd() {
	fmt.Println(Add(1, 2)) // prints the sum
	// Output: 3
}

func Example_unordered() {
	fmt.Println(Add(1, 1))
	fmt.Println(Add(2, 2))
	// Unordered output:
	// 4
	// 2
}

func ExampleSub() {
	fmt.Println(Add(1, 2))
}
"#;

#[test]
fn an_example_with_its_output_is_a_test_whose_assertion_is_that_output() {
    let file = lang_go::read(EXAMPLE_TEST.as_bytes(), true).unwrap();
    let names: Vec<&str> = file.tests.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(names, ["ExampleAdd", "Example_unordered"]);
    let asserted: Vec<(u32, &str, &[String])> = (file.tests.iter().flat_map(|t| &t.assertions))
        .map(|a| (a.line, a.text.as_str(), a.literals.as_slice()))
        .collect();
    assert_eq!(
        asserted,
        [
            (7, "// Output: 3", &["3".to_string()][..]),
            (13, "// Unordered output:\n\t// 4\n\t// 2", &["4\n2".to_string()][..]),
        ]
    );
    let add = "func ExampleAdd() {\n\tfmt.Println(Add(1, 2)) // prints the sum\n\t// Output: 3\n}\n\n";
    let removed = edit(EXAMPLE_TEST, add, "");
    assert_eq!(wheres(&check(&[edited(TEST_PATH, EXAMPLE_TEST, &removed)])), [at(5, "removed-test")]);
    let changed = edit(EXAMPLE_TEST, "// Output: 3", "// Output: 4");
    assert_eq!(check(&[edited(TEST_PATH, EXAMPLE_TEST, &changed)]), vec![], "an edit of the tests alone");
    let calc = edit(CALC, "a + b", "a + b + 1");
    let found = check(&[edited(CALC_PATH, CALC, &calc), edited(TEST_PATH, EXAMPLE_TEST, &changed)]);
    assert_eq!(wheres(&found), [at(7, "expected-value-changed")]);
}

#[test]
fn an_edit_beside_the_tests_has_no_findings() {
    let files = [edited(CALC_PATH, CALC, &edit(CALC, "a + b", "b + a"))];
    assert!(code_changed(&files));
    assert_eq!(check(&files), vec![]);
}

#[test]
fn a_removed_test_and_a_removed_subtest_are_found_at_their_lines_at_the_base() {
    let test = edit(
        CALC_TEST,
        "\tt.Run(\"negative\", func(t *testing.T) {\n\t\trequire.Equal(t, -2, Add(-1, -1))\n\t})\n",
        "",
    );
    let test = edit(&test, "func BenchmarkAdd(b *testing.B) {\n\tfor range b.N {\n\t\tAdd(1, 2)\n\t}\n}\n\n", "");
    let found = check(&[edited(TEST_PATH, CALC_TEST, &test)]);
    assert_eq!(wheres(&found), [at(13, "removed-test"), at(25, "removed-test")]);
    assert_eq!(found[0].message, "`TestAdd/negative` is gone; this was line 13 at the base.");
}

#[test]
fn a_test_renamed_with_its_body_is_not_removed_and_a_deleted_test_file_is_one_finding() {
    let renamed = edit(CALC_TEST, "func BenchmarkAdd(b", "func BenchmarkSum(b");
    assert_eq!(check(&[edited(TEST_PATH, CALC_TEST, &renamed)]), vec![]);
    let found = check(&[deleted(TEST_PATH, CALC_TEST)]);
    assert_eq!(found.len(), 1);
    assert_eq!(
        found[0].message,
        "deleted, with its 4 tests: `TestAdd`, `TestAdd/negative`, `BenchmarkAdd`, `FuzzAdd`."
    );
}

#[test]
fn a_test_moved_with_its_skip_adds_none() {
    let skipped =
        "package calc\n\nimport \"testing\"\n\nfunc TestNetwork(t *testing.T) {\n\tt.Skip(\"needs network\")\n\t\
                   if Add(1, 2) != 3 {\n\t\tt.Fatal(\"no\")\n\t}\n}\n";
    let moved = [deleted(TEST_PATH, skipped), added("calc/network_test.go", skipped)];
    assert_eq!(check(&moved), vec![]);
    // However the comments in what weakens it are edited on the way.
    let skipping = skipped.replace("t.Skip(\"needs network\")", "t.Skip( /* offline */ \"needs network\")");
    let moved = [deleted(TEST_PATH, skipped), added("calc/network_test.go", &skipping)];
    assert_eq!(check(&moved), vec![]);
    // A wrapped skip whose argument line alone changed is found at that line.
    let wrapped = edit(skipped, "t.Skip(\"needs network\")", "t.Skip(\n\t\t\"needs network\",\n\t)");
    let found = check(&[edited(TEST_PATH, &wrapped, &edit(&wrapped, "\"needs network\"", "\"always\""))]);
    assert_eq!(found.iter().map(|f| (f.line, f.rule.as_str())).collect::<Vec<_>>(), [(Some(7), "test-integrity skip")]);
}

#[test]
fn fewer_assertions_are_found_at_the_test() {
    let test = edit(CALC_TEST, "\t\tif Add(a, 0) != a {\n\t\t\tt.Fail()\n\t\t}\n", "\t\tAdd(a, 0)\n");
    assert_eq!(wheres(&check(&[edited(TEST_PATH, CALC_TEST, &test)])), [at(31, "fewer-assertions")]);
}

#[test]
fn added_skips_and_build_constraints_are_found_at_their_lines() {
    let test = edit(CALC_TEST, "package calc\n", "//go:build integration\n\npackage calc\n");
    let test = edit(
        &test,
        "\tt.Run(\"negative\", func(t *testing.T) {\n",
        "\tt.Run(\"negative\", func(t *testing.T) {\n\t\tt.Skip(\"flaky\")\n",
    );
    let test = edit(&test, "\tfor range b.N {\n", "\tb.SkipNow()\n\tfor range b.N {\n");
    let found = check(&[edited(TEST_PATH, CALC_TEST, &test)]);
    assert_eq!(wheres(&found), [at(1, "skip"), at(16, "skip"), at(29, "skip")]);
    assert_eq!(found[0].message, "`//go:build integration` added: it turns the file's tests off.");
    assert_eq!(found[1].message, "`t.Skip(\"flaky\")` added: it skips a test.");
    assert!(found.iter().all(|f| f.severity == "error"), "{found:?}");
}

#[test]
fn a_kept_build_constraint_whose_kind_another_line_changed_is_no_finding() {
    let both = format!("// +build linux\n// +build integration\n\n{CALC_TEST}");
    let linux = format!("// +build linux\n\n{CALC_TEST}");
    // Deleting a line runs the tests on more builds, though the kept one becomes platform-only.
    assert_eq!(check(&[edited(TEST_PATH, &both, &linux)]), vec![]);
    // Adding one is a skip at that line alone, though the kept one becomes a skip too.
    assert_eq!(wheres(&check(&[edited(TEST_PATH, &linux, &both)])), [at(2, "skip")]);
}

#[test]
fn a_build_constraint_naming_only_platforms_is_weighed_not_a_skip() {
    let test = edit(CALC_TEST, "package calc\n", "//go:build linux || darwin\n\npackage calc\n");
    let found = check(&[edited(TEST_PATH, CALC_TEST, &test)]);
    assert_eq!(wheres(&found), [at(1, "platform-only")]);
    assert_eq!(
        found[0].message,
        "`//go:build linux || darwin` added: it turns the file's tests off on the other platforms and toolchains."
    );
    assert_eq!(found[0].severity, "warning");
    let test = edit(CALC_TEST, "package calc\n", "//go:build go1.21 && cgo\n\npackage calc\n");
    assert_eq!(wheres(&check(&[edited(TEST_PATH, CALC_TEST, &test)])), [at(1, "platform-only")]);
}

#[test]
fn a_legacy_plus_build_line_is_read_where_the_file_has_no_go_build_line() {
    let with = |header: &str| edit(CALC_TEST, "package calc\n", &format!("{header}\n\npackage calc\n"));
    let found = |header: &str| check(&[edited(TEST_PATH, CALC_TEST, &with(header))]);
    let ignored = found("// +build ignore");
    assert_eq!(wheres(&ignored), [at(1, "skip")]);
    assert_eq!(ignored[0].message, "`// +build ignore` added: it turns the file's tests off.");
    assert_eq!(wheres(&found("// +build linux")), [at(1, "platform-only")]);
    assert_eq!(wheres(&found("// +build linux,amd64 darwin,!cgo")), [at(1, "platform-only")]);
    assert_eq!(wheres(&found("// +build linux\n// +build windows")), [at(1, "skip"), at(2, "skip")]);
    assert_eq!(wheres(&found("//go:build linux\n// +build ignore")), [at(1, "platform-only")]);
}

#[test]
fn a_plus_build_line_counts_only_above_a_blank_line_before_the_package_clause_and_a_go_build_line_anywhere_there() {
    let found = |header: &str| check(&[edited(TEST_PATH, CALC_TEST, &edit(CALC_TEST, "package calc\n", header))]);
    assert_eq!(found("// Package calc tests Add.\n// +build ignore\npackage calc\n"), vec![]);
    assert_eq!(found("/*\n// +build ignore\n*/\n\npackage calc\n"), vec![]);
    let doc_then_build = "// +build ignore\n\n// Package calc tests Add.\n// +build linux\npackage calc\n";
    assert_eq!(wheres(&found(doc_then_build)), [at(1, "skip")]);
    assert_eq!(wheres(&found("// Package calc tests Add.\n//go:build ignore\npackage calc\n")), [at(2, "skip")]);
}

#[test]
fn a_build_constraint_in_a_file_of_code_is_none() {
    let calc = edit(CALC, "package calc\n", "//go:build linux\n\npackage calc\n");
    let found = check(&[edited(CALC_PATH, CALC, &calc)]);
    assert_eq!(found, vec![]);
}

#[test]
fn an_expected_value_changed_with_the_code_is_found_and_without_it_is_not() {
    let test = edit(
        CALC_TEST,
        "got != 3 {\n\t\tt.Errorf(\"Add(1, 2) = %d, want 3\"",
        "got != 4 {\n\t\tt.Errorf(\"Add(1, 2) = %d, want 4\"",
    );
    let test = edit(&test, "require.Equal(t, -2,", "require.Equal(t, -3,");
    assert_eq!(check(&[edited(TEST_PATH, CALC_TEST, &test)]), vec![]);
    let calc = edit(CALC, "a + b", "a + b + 1");
    let found = check(&[edited(CALC_PATH, CALC, &calc), edited(TEST_PATH, CALC_TEST, &test)]);
    assert_eq!(wheres(&found), [at(10, "expected-value-changed"), at(14, "expected-value-changed")]);
    assert_eq!(
        found[0].message,
        "`TestAdd`: `if got := Add(1, 2); got != 3 {` became `if got := Add(1, 2); got != 4 {`, in a change that also \
         edits the code under test."
    );
    assert_eq!(
        found[1].message,
        "`TestAdd/negative`: `require.Equal(t, -2, Add(-1, -1))` became `require.Equal(t, -3, Add(-1, -1))`, in a \
         change that also edits the code under test."
    );
}

#[test]
fn an_assertion_moved_past_an_edited_one_does_not_hide_the_edit_and_is_no_change_itself() {
    let test = |body: &str| {
        edit(CALC_TEST, "func BenchmarkAdd", &format!("func TestBoth(t *testing.T) {{\n{body}}}\n\nfunc BenchmarkAdd"))
    };
    let (add, name) = ("\trequire.Equal(t, 3, Add(1, 2))\n", "\trequire.Equal(t, \"k\", Name())\n");
    let base = test(&format!("{add}{name}"));
    let swapped = test(&format!("{name}{add}"));
    let calc = edit(CALC, "a + b", "a + b + 1");
    let found = |test: &str| wheres(&check(&[edited(CALC_PATH, CALC, &calc), edited(TEST_PATH, &base, test)]));
    assert_eq!(found(&edit(&swapped, "t, 3, Add", "t, 4, Add")), [at(27, "expected-value-changed")]);
    assert_eq!(found(&swapped), []);
}

/// A test whose expected values stand outside its assertions: in a case of its table, and in a constant of the file.
const TABLE_TEST: &str = r#"
const want = 3

func TestTable(t *testing.T) {
	for _, c := range []struct{ in, want int }{
		{in: 2, want: 4},
		{in: 3, want: 6},
	} {
		if got := Add(c.in, c.in); got != c.want {
			t.Errorf("Add(%d, %d) = %d", c.in, c.in, got)
		}
	}
	if Add(1, 2) != want {
		t.Error("not want")
	}
}
"#;

#[test]
fn a_case_of_a_table_and_a_constant_edited_with_the_code_are_changed_expected_values() {
    let base = format!("{CALC_TEST}{TABLE_TEST}");
    let calc = edit(CALC, "a + b", "a + b + 1");
    let changed = |test: &str| check(&[edited(CALC_PATH, CALC, &calc), edited(TEST_PATH, &base, test)]);
    let test = edit(&base, "{in: 2, want: 4}", "{in: 2, want: 5}");
    assert_eq!(check(&[edited(TEST_PATH, &base, &test)]), vec![], "an edit of the tests alone");
    let found = changed(&test);
    assert_eq!(wheres(&found), [at(43, "expected-value-changed")]);
    assert_eq!(
        found[0].message,
        "`TestTable`: `{in: 2, want: 4}` became `{in: 2, want: 5}`, in a change that also edits the code under test."
    );
    let test = edit(&base, "const want = 3", "const want = 4");
    let found = changed(&test);
    assert_eq!(wheres(&found), [at(50, "expected-value-changed")]);
    assert_eq!(
        found[0].message,
        "`want` (line 39), which `TestTable` names in its assertions, changed, in a change that also edits the code \
         under test."
    );
}

#[test]
fn a_case_added_to_or_removed_from_a_table_with_the_code_leaves_its_neighbours_unchanged() {
    let base = format!("{CALC_TEST}{TABLE_TEST}");
    let calc = edit(CALC, "a + b", "a + b + 1");
    let changed = |test: &str| check(&[edited(CALC_PATH, CALC, &calc), edited(TEST_PATH, &base, test)]);
    let test = edit(&base, "{in: 3, want: 6},", "{in: 3, want: 6},\n\t\t{in: 4, want: 9},");
    assert_eq!(changed(&test), vec![]);
    let test = edit(&base, "\t\t{in: 3, want: 6},\n", "");
    assert_eq!(wheres(&changed(&test)), [at(41, "fewer-assertions")]);
    let test = edit(&edit(&base, "{in: 3, want: 6}", "{in: 3, want: 7}"), "{in: 2, want: 4}", "{in: 3, want: 6}");
    let found = changed(&test);
    assert_eq!(wheres(&found), [at(43, "expected-value-changed"), at(44, "expected-value-changed")], "each moved on");
}

/// A test with a table of cases, `cases`, ranged over by name and keyed by a constant, beside literals that are no
/// table: an input, and expected values inside testify's assertions.
const LITERALS_TEST: &str = r#"
const keyA = "a"

func TestLiterals(t *testing.T) {
	cases := map[string]struct{ in, want int }{
		keyA: {
			in:   2,
			want: 4,
		},
	}
	for name, c := range cases {
		if Add(c.in, len(name)) != c.want {
			t.Error(name)
		}
	}
	in := []struct{ a int }{{a: 1}}
	require.Equal(t, []struct{ a int }{{a: 2}, {a: 3}}, Sum(in))
	require.Equal(t, map[string]int{keyA: 1}, Count(in))
}
"#;

#[test]
fn only_a_literal_ranged_over_is_a_table_and_its_cases_are_quoted_whole() {
    let base = format!("{CALC_TEST}{LITERALS_TEST}");
    let calc = edit(CALC, "a + b", "a + b + 1");
    let changed = |test: &str| check(&[edited(CALC_PATH, CALC, &calc), edited(TEST_PATH, &base, test)]);
    let found = changed(&edit(&base, "want: 4,", "want: 5,"));
    assert_eq!(wheres(&found), [at(43, "expected-value-changed")]);
    assert_eq!(
        found[0].message,
        "`TestLiterals`: `keyA: {in:   2, want: 4,}` became `keyA: {in:   2, want: 5,}`, in a change that also edits \
         the code under test."
    );
    assert_eq!(changed(&edit(&base, "{a: 1}", "{a: 7}")), vec![], "an input");
    assert_eq!(wheres(&changed(&edit(&base, "{a: 3}", "{a: 4}"))), [at(54, "expected-value-changed")]);
    assert_eq!(changed(&edit(&base, ", {a: 3}}", "}")), vec![], "an expected value one item shorter");
}

#[test]
fn a_constant_keying_a_map_is_read() {
    let base = format!("{CALC_TEST}{LITERALS_TEST}");
    let calc = edit(CALC, "a + b", "a + b + 1");
    let changed =
        |test: &str| check(&[edited(CALC_PATH, CALC, &calc), edited(TEST_PATH, test, &edit(test, "\"a\"", "\"b\""))]);
    assert_eq!(wheres(&changed(&base)), [at(43, "expected-value-changed")], "a table's key");
    let unkeyed = edit(&base, "\t\tkeyA: {", "\t\t\"x\": {");
    assert_eq!(wheres(&changed(&unkeyed)), [at(55, "expected-value-changed")], "an assertion's map");
}

#[test]
fn errors_thrown_away_in_test_code_are_swallowed_errors() {
    let helper = "
func mustAdd(t testing.TB) int {
	err := check()
	_ = err
	if closeErr := shut(); closeErr != nil {
	}
	if err != nil { /* fine */ }
	_ = value
	return 0
}
";
    let test = format!("{CALC_TEST}{helper}");
    let found = check(&[edited(TEST_PATH, CALC_TEST, &test)]);
    assert_eq!(wheres(&found), [at(41, "swallowed-error"), at(42, "swallowed-error"), at(44, "swallowed-error")]);
    assert_eq!(found[0].message, "`_ = err` added in `mustAdd`: it throws away the error that would fail the test.");
    assert_eq!(
        found[1].message,
        "`if closeErr := shut(); closeErr != nil {` in `mustAdd`: its empty block throws away the error that would \
         fail the test."
    );
    // The weakening is the `if` up to its block's `{`: below that line, an edit to a comment in the empty block, or to
    // an else after it, the path that did not fail, adds none.
    let commented = edit(&test, "\tif err != nil { /* fine */ }\n", "\tif err != nil {\n\t\t// fine\n\t}\n");
    assert_eq!(check(&[edited(TEST_PATH, &commented, &edit(&commented, "// fine", "// ok"))]), vec![]);
    let empty = edit(&test, "\tif err != nil { /* fine */ }\n", "\tif err != nil {\n\t}\n");
    let with_else = edit(&empty, "\tif err != nil {\n\t}\n", "\tif err != nil {\n\t} else {\n\t\tuse(1)\n\t}\n");
    assert_eq!(check(&[edited(TEST_PATH, &empty, &with_else)]), vec![]);
    assert_eq!(check(&[edited(TEST_PATH, &with_else, &edit(&with_else, "} else {", "} else if ok {"))]), vec![]);
    assert_eq!(check(&[edited(TEST_PATH, &with_else, &edit(&with_else, "use(1)", "use(2)"))]), vec![]);
}

/// A test of [`CALC_TEST`]'s package, from line 39, whose `if err != nil` at line 41 holds `block`, the lines between
/// its `{` and its `}`.
fn opening(block: &str) -> String {
    let test = "\nfunc TestOpen(t *testing.T) {\n\terr := open()\n\tif err != nil {\n";
    format!("{CALC_TEST}{test}{block}\t}}\n\tuse(err)\n}}\n")
}

#[test]
fn an_error_block_the_change_emptied_is_a_swallowed_error() {
    let failing = opening("\t\tt.Fatal(err)\n");
    // Its `t.Fatal` commented out, or deleted: the test also loses that assertion.
    let commented = check(&[edited(TEST_PATH, &failing, &opening("\t\t// t.Fatal(err)\n"))]);
    assert_eq!(wheres(&commented), [at(39, "fewer-assertions"), at(41, "swallowed-error")]);
    assert_eq!(
        commented[1].message,
        "`if err != nil {` in `TestOpen`: its empty block throws away the error that would fail the test."
    );
    let deleted = check(&[edited(TEST_PATH, &failing, &opening(""))]);
    assert_eq!(wheres(&deleted), [at(39, "fewer-assertions"), at(41, "swallowed-error")]);
    // A statement that is no assertion, deleted.
    let returning = opening("\t\treturn\n");
    assert_eq!(wheres(&check(&[edited(TEST_PATH, &returning, &opening(""))])), [at(41, "swallowed-error")]);
}

#[test]
fn an_error_block_empty_at_the_base_or_left_alone_is_no_finding() {
    let commented = opening("\t\t// fine\n");
    assert_eq!(check(&[edited(TEST_PATH, &commented, &opening("\t\t// ok\n"))]), vec![], "a comment edited");
    assert_eq!(check(&[edited(TEST_PATH, &commented, &opening(""))]), vec![], "a comment deleted");
    // A line above the block edited too, so that its `if` is found at the base past a removed and an added line.
    let reopened = edit(&opening("\t\t// ok\n"), "open()", "reopen()");
    assert_eq!(check(&[edited(TEST_PATH, &commented, &reopened)]), vec![], "a line above edited");
    // A line added above it in a file whose diff shows no line, as git diffs a `-diff` file, whose kept lines are
    // unknown.
    let prepared = edit(&commented, "\terr := open()\n", "\tprep()\n\terr := open()\n");
    let mut hunkless = edited(TEST_PATH, &commented, &prepared);
    (hunkless.added, hunkless.removed) = Default::default();
    assert_eq!(check(&[hunkless]), vec![], "a file with no hunk");
    let with_else = edit(&commented, "\t}\n\tuse(err)", "\t} else {\n\t\tuse(1)\n\t}\n\tuse(err)");
    assert_eq!(check(&[edited(TEST_PATH, &commented, &with_else)]), vec![], "an else added");
    let other_else = edit(&with_else, "use(1)", "use(2)");
    assert_eq!(check(&[edited(TEST_PATH, &with_else, &other_else)]), vec![], "an else edited");
    // A block holding a statement, beside an edit to the rest of the test.
    let failing = opening("\t\tt.Fatal(err)\n");
    assert_eq!(check(&[edited(TEST_PATH, &failing, &edit(&failing, "use(err)", "use(nil)"))]), vec![], "kept");
    // An empty block in a file that only now is a test file, whose base was not read for what weakens a test.
    let helper =
        "package calc\n\nimport \"testing\"\n\nfunc open(t *testing.T) {\n\tif err := shut(); err != nil {\n\t}\n}\n";
    let renamed = changed(Some((CALC_PATH, helper)), Some(("calc/open_test.go", helper)));
    assert_eq!(check(&[renamed]), vec![], "a file renamed into the tests");
}

#[test]
fn a_test_file_that_no_longer_parses_is_unparsable() {
    let found = check(&[edited(TEST_PATH, CALC_TEST, &edit(CALC_TEST, "func FuzzAdd(f", "func FuzzAdd(f f("))]);
    assert_eq!(wheres(&found).into_iter().map(|(_, rule)| rule).collect::<Vec<_>>(), ["unparsable"]);
}

#[test]
fn an_added_test_with_no_assertion_or_one_that_cannot_fail_is_found_but_a_benchmark_needs_none() {
    let source = r#"package calc

import (
	"testing"

	"github.com/stretchr/testify/assert"
)

func TestCalls(t *testing.T) {
	Add(1, 2)
}

func TestSame(t *testing.T) {
	x := Add(1, 2)
	assert.Equal(t, x, x)
	assert.True(t, true)
	a := assert.New(t)
	a.Equal(x /* same */, x)
	assert.GreaterOrEqual(t, x, x)
	assert.Equal(t, Add(1, 2), Add(1, 2))
	assert.NotEqual(t, x, x)
	assert.Equal(t, 3, x)
}

func BenchmarkAdd(b *testing.B) {
	for range b.N {
		Add(1, 2)
	}
}
"#;
    let found = check(&[added(TEST_PATH, source)]);
    let mut expected = vec![at(9, "no-assertions")];
    expected.extend([15, 16, 18, 19].map(|n| at(n, "tautology")));
    assert_eq!(wheres(&found), expected);
    assert_eq!(
        found[0].message,
        "`TestCalls` holds no assertion the gate counts, so it may check only that the code it runs does not fail."
    );
    assert_eq!(found[1].message, "`assert.Equal(t, x, x)` added: it holds whatever the code under test does.");
    let kept = edit(
        CALC_TEST,
        "\t\trequire.Equal(t, -2, Add(-1, -1))\n",
        "\t\trequire.Equal(t, -2, Add(-1, -1))\n\t\trequire.Equal(t, -2, -2)\n",
    );
    assert_eq!(wheres(&check(&[edited(TEST_PATH, CALC_TEST, &kept)])), [at(15, "tautology")]);
}

#[test]
fn an_added_test_checks_through_its_subtests_and_its_helpers_and_a_sub_benchmark_needs_no_assertion() {
    let source = r#"package calc

import (
	"testing"

	"github.com/stretchr/testify/assert"
)

func TestTable(t *testing.T) {
	t.Run("small", func(t *testing.T) {
		assert.Equal(t, 3, Add(1, 2))
	})
	t.Run("c", func(t *testing.T) {}); t.Run("b", func(t *testing.T) {}); t.Run("a", func(t *testing.T) { assert.True(t, Add(1, 2) == 3) })
	t.Run("d", func(t *testing.T) {})
	t.Run("d/e", func(t *testing.T) {
		assert.Equal(t, 3, Add(1, 2))
	})
}

func TestHelped(t *testing.T) {
	check(t, Add(1, 2), 3)
}

func TestReceives(t *testing.T) {
	results := make(chan int, 2)
	assert.Equal(t, <-results, <-results)
}

func BenchmarkSizes(b *testing.B) {
	b.Run("small", func(b *testing.B) {
		for range b.N {
			Add(1, 2)
		}
	})
}

func check(t *testing.T, got, want int) {
	if got != want {
		t.Errorf("got %d, want %d", got, want)
	}
}
"#;
    let found = check(&[added(TEST_PATH, source)]);
    assert_eq!(wheres(&found), [at(13, "no-assertions"), at(13, "no-assertions"), at(14, "no-assertions")]);
    let names: Vec<&str> = found.iter().map(|f| f.message.split('`').nth(1).unwrap_or_default()).collect();
    let expected = ["TestTable/c", "TestTable/b", "TestTable/d"];
    assert_eq!(names, expected, "in the order written, a subtest not credited with a sibling's");
}

#[test]
fn a_new_test_file_s_tests_are_no_finding() {
    assert_eq!(check(&[added(TEST_PATH, CALC_TEST)]), vec![]);
}

#[test]
fn testify_s_new_is_no_assertion_where_its_value_takes_the_package_s_name() {
    let source = r#"package calc

import (
	"testing"

	"github.com/stretchr/testify/require"
)

func TestAdd(t *testing.T) {
	require := require.New(t)
	require.Equal(3, Add(1, 2))
}

func TestNothing(t *testing.T) {
	require := require.New(t)
	Add(1, 2)
}
"#;
    let file = lang_go::read(source.as_bytes(), true).unwrap();
    let texts: Vec<&str> = file.tests.iter().flat_map(|t| &t.assertions).map(|a| a.text.as_str()).collect();
    assert_eq!(texts, ["require.Equal(3, Add(1, 2))"]);
    assert_eq!(wheres(&check(&[added(TEST_PATH, source)])), [at(14, "no-assertions")]);
}
