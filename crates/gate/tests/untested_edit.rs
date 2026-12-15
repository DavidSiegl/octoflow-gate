//! The untested-edit check on a real git repository's change (src/untested_edit.rs): which edits count as code, which
//! as a test, and where its one finding goes.

use gate::{untested_edit, Change, Settings, Sources};

use common::Repo;

mod common;

const CALC: &str =
    "\"\"\"Arithmetic.\"\"\"\n\n\ndef add(a, b):\n    # the sum\n    return a + b\n\n\ndef sub(a, b):\n    \
                    return a - b\n";
const TEST_CALC: &str = "from calc import add\n\n\ndef test_add():\n    assert add(1, 2) == 3\n";

const MANIFEST: &str = "[package]\nname = \"tiny\"\nversion = \"0.1.0\"\nedition = \"2021\"\n";
const LIB: &str =
    "pub fn add(a: i32, b: i32) -> i32 {\n    a + b\n}\n\n#[cfg(test)]\nmod tests {\n    use super::*;\n\n    \
                   #[test]\n    fn adds() {\n        assert_eq!(add(1, 2), 3);\n    }\n}\n";

/// A repository of calc.py and its test, tests/test_calc.py, and `more`, committed as the base.
fn python(more: &[(&str, &str)]) -> Repo {
    let mut files = vec![("calc.py", CALC), ("tests/test_calc.py", TEST_CALC)];
    files.extend(more);
    let files: Vec<(&str, &[u8])> = files.iter().map(|(p, t)| (*p, t.as_bytes())).collect();
    Repo::with(&files)
}

/// Replaces the one `old` in the working tree's `path` with `new`.
fn edit(repo: &Repo, path: &str, old: &str, new: &str) {
    let text = std::fs::read_to_string(repo.repo.join(path)).unwrap();
    assert_eq!(text.matches(old).count(), 1, "{old:?} in {path}");
    repo.put(path, text.replacen(old, new, 1).as_bytes());
}

/// The path, line and rule of each finding of the check on the change from HEAD to the working tree, every file in it
/// tracked, by the default settings.
fn found(repo: &Repo) -> Vec<(Option<String>, Option<u32>, String)> {
    repo.git(&["add", "-A"]);
    let change = Change::from_tree(&repo.repo, "HEAD", Settings::default(), None).unwrap();
    let sources = Sources::read(&change).unwrap();
    let findings = untested_edit(&sources);
    assert!(findings.iter().all(|f| f.severity == "warning"), "{findings:?}");
    findings.into_iter().map(|f| (f.path.map(|p| p.to_string_lossy().into_owned()), f.line, f.rule)).collect()
}

/// The finding on `path` at `line`.
fn at(path: &str, line: Option<u32>) -> Vec<(Option<String>, Option<u32>, String)> {
    vec![(Some(path.into()), line, "untested-edit".into())]
}

#[test]
fn code_edited_with_a_test_edited_is_not_found() {
    let repo = python(&[]);
    edit(&repo, "calc.py", "a - b", "b - a");
    edit(&repo, "tests/test_calc.py", "== 3", "== 3\n    assert add(0, 0) == 0");
    assert_eq!(found(&repo), []);
}

#[test]
fn code_edited_alone_is_found_at_its_first_added_line_of_code() {
    let repo = python(&[]);
    edit(&repo, "calc.py", "    # the sum\n    return a + b", "    # the total\n    return b + a");
    edit(&repo, "calc.py", "a - b", "b - a");
    assert_eq!(found(&repo), at("calc.py", Some(6)));
}

#[test]
fn comments_docstrings_and_blank_lines_edited_alone_are_not_found() {
    let repo = python(&[]);
    edit(&repo, "calc.py", "Arithmetic.", "Sums and differences.");
    edit(&repo, "calc.py", "# the sum\n", "# the sum of a and b\n\n");
    assert_eq!(found(&repo), []);
}

#[test]
fn a_rename_alone_is_not_found() {
    let repo = python(&[]);
    repo.git(&["mv", "calc.py", "arith.py"]);
    assert_eq!(found(&repo), []);
}

#[test]
fn code_removed_alone_is_found_on_its_file_without_a_line() {
    let repo = python(&[]);
    edit(&repo, "calc.py", "\n\ndef sub(a, b):\n    return a - b\n", "");
    assert_eq!(found(&repo), at("calc.py", None));
}

#[test]
fn a_deleted_file_of_code_is_found_on_its_base_path() {
    let repo = python(&[("other.py", "X = 1\n")]);
    std::fs::remove_file(repo.repo.join("other.py")).unwrap();
    assert_eq!(found(&repo), at("other.py", None));
}

#[test]
fn a_file_that_goes_with_the_tests_counts_as_a_test() {
    let repo = python(&[("tests/data/sums.txt", "3\n")]);
    edit(&repo, "calc.py", "a - b", "b - a");
    repo.put("tests/data/sums.txt", b"4\n");
    assert_eq!(found(&repo), []);
}

#[test]
fn rust_code_edited_alone_is_found_and_with_its_inline_tests_is_not() {
    let repo = Repo::with(&[("crate/Cargo.toml", MANIFEST.as_bytes()), ("crate/src/lib.rs", LIB.as_bytes())]);
    edit(&repo, "crate/src/lib.rs", "    a + b\n", "    b + a\n");
    assert_eq!(found(&repo), at("crate/src/lib.rs", Some(2)));
    edit(&repo, "crate/src/lib.rs", "(1, 2), 3", "(2, 1), 3");
    assert_eq!(found(&repo), []);
}

#[test]
fn go_code_edited_alone_is_found() {
    let repo = Repo::with(&[
        ("go.mod", b"module example.com/m\n\ngo 1.22\n"),
        ("calc.go", b"package m\n\n// Add adds.\nfunc Add(a, b int) int {\n\treturn a + b\n}\n"),
    ]);
    edit(&repo, "calc.go", "// Add adds.", "// Add gives the sum.");
    assert_eq!(found(&repo), []);
    edit(&repo, "calc.go", "a + b", "b + a");
    assert_eq!(found(&repo), at("calc.go", Some(5)));
}

#[test]
fn a_function_moved_unchanged_to_another_file_or_within_one_is_not_found() {
    let repo = python(&[]);
    edit(&repo, "calc.py", "\n\ndef sub(a, b):\n    return a - b\n", "");
    repo.put("arith.py", b"def sub(a, b):\n    # moved\n    return a - b\n");
    assert_eq!(found(&repo), []);
    let repo = python(&[]);
    let reordered =
        "\"\"\"Arithmetic.\"\"\"\n\n\ndef sub(a, b):\n    return a - b\n\n\ndef add(a, b):\n    # the sum\n    \
                     return a + b\n";
    repo.put("calc.py", reordered.as_bytes());
    assert_eq!(found(&repo), []);
}

#[test]
fn a_function_moved_and_edited_is_found() {
    let repo = python(&[]);
    edit(&repo, "calc.py", "\n\ndef sub(a, b):\n    return a - b\n", "");
    repo.put("arith.py", b"def sub(a, b):\n    return b - a\n");
    assert_eq!(found(&repo), at("arith.py", Some(1)));
}

#[test]
fn a_python_function_moved_with_its_decorators_or_signature_edited_is_found() {
    let headers = ["@functools.cache\ndef sub(a, b):\n", "async def sub(a, b):\n", "def sub(a, b=1):\n"];
    for moved in headers.into_iter().chain(["def sub(a, b) -> int:\n"]) {
        let repo = python(&[]);
        edit(&repo, "calc.py", "\n\ndef sub(a, b):\n    return a - b\n", "");
        repo.put("arith.py", format!("{moved}    return a - b\n").as_bytes());
        assert_eq!(found(&repo), at("arith.py", Some(1)), "{moved}");
    }
}

#[test]
fn a_go_function_moved_with_its_signature_edited_is_found() {
    for (int, found_at) in [("int", vec![]), ("int8", at("add.go", Some(4)))] {
        let repo = Repo::with(&[
            ("go.mod", b"module example.com/m\n\ngo 1.22\n"),
            ("calc.go", b"package m\n\n// Add adds.\nfunc Add(a, b int) int {\n\treturn a + b\n}\n"),
            ("add.go", b"package m\n"),
        ]);
        repo.put("calc.go", b"package m\n");
        let moved = format!("package m\n\n// Add adds.\nfunc Add(a, b {int}) {int} {{\n\treturn a + b\n}}\n");
        repo.put("add.go", moved.as_bytes());
        assert_eq!(found(&repo), found_at, "{int}");
    }
}

#[test]
fn a_rust_function_moved_with_an_attribute_added_is_found() {
    let add = "pub fn add(a: i32, b: i32) -> i32 {\n    a + b\n}\n";
    let sub = "pub fn sub(a: i32, b: i32) -> i32 {\n    a - b\n}\n";
    for (attribute, found_at) in [("", vec![]), ("#[inline(never)]\n", at("crate/src/lib.rs", Some(1)))] {
        let lib = format!("{add}\n{sub}");
        let repo = Repo::with(&[("crate/Cargo.toml", MANIFEST.as_bytes()), ("crate/src/lib.rs", lib.as_bytes())]);
        repo.put("crate/src/lib.rs", format!("{attribute}{sub}\n{add}").as_bytes());
        assert_eq!(found(&repo), found_at, "{attribute}");
    }
}

/// A Go constant, type and method, the method using `fmt`; `{fields}` stands for the type's fields.
const GO_PAIR: &str =
    "// Max is the largest sum.\nconst Max = 10\n\n// Pair holds two numbers.\ntype Pair struct {\n\t\
                       {fields} int\n}\n\n// String shows the pair.\nfunc (p Pair) String() string {\n\t\
                       return fmt.Sprintf(\"%d+%d\", p.A, p.B)\n}\n";
const GO_ADD: &str = "// Add adds.\nfunc Add(a, b int) int {\n\treturn a + b\n}\n";

/// A Go repository of calc.go, GO_PAIR and GO_ADD, split in two: GO_PAIR, its fields `fields`, moved into pair.go.
fn go_split(fields: &str) -> Repo {
    let calc = format!("package m\n\nimport \"fmt\"\n\n{}\n{GO_ADD}", GO_PAIR.replace("{fields}", "A, B"));
    let repo = Repo::with(&[("go.mod", b"module example.com/m\n\ngo 1.22\n"), ("calc.go", calc.as_bytes())]);
    repo.put("calc.go", format!("package m\n\n{GO_ADD}").as_bytes());
    let pair = format!("package m\n\nimport \"fmt\"\n\n{}", GO_PAIR.replace("{fields}", fields));
    repo.put("pair.go", pair.as_bytes());
    repo
}

#[test]
fn a_go_file_split_in_two_is_not_found() {
    assert_eq!(found(&go_split("A, B")), []);
}

#[test]
fn a_go_type_moved_with_its_body_edited_is_found() {
    assert_eq!(found(&go_split("A, B, C")), at("pair.go", Some(1)));
}

#[test]
fn a_python_class_and_constant_moved_unchanged_are_not_found_and_edited_are() {
    let shapes = "LIMIT = 10\n\n\nclass Box:\n    size = 1\n\n    def grow(self):\n        return self.size + 1\n\n\n\
                  def area(w, h):\n    return w * h\n";
    for (limit, found_at) in [("10", vec![]), ("11", at("boxes.py", Some(2)))] {
        let repo = python(&[("shapes.py", shapes)]);
        repo.put("shapes.py", b"def area(w, h):\n    return w * h\n");
        let boxes = format!(
            "\"\"\"Boxes.\"\"\"\nLIMIT = {limit}\n\n\nclass Box:\n    size = 1\n\n    def grow(self):\n        \
             return self.size + 1\n"
        );
        repo.put("boxes.py", boxes.as_bytes());
        assert_eq!(found(&repo), found_at, "{limit}");
    }
}

#[test]
fn a_rust_struct_moved_to_a_new_module_with_its_mod_and_use_is_not_found_and_edited_is() {
    let point = "/// A point.\n#[derive(Debug)]\npub struct Point {\n    pub x: i32,\n}\n";
    let lib = format!("{point}\n{LIB}");
    for (derive, found_at) in [("Debug", vec![]), ("Debug, Clone", at("crate/src/lib.rs", Some(1)))] {
        let repo = Repo::with(&[("crate/Cargo.toml", MANIFEST.as_bytes()), ("crate/src/lib.rs", lib.as_bytes())]);
        repo.put("crate/src/lib.rs", format!("mod point;\npub use point::Point;\n\n{LIB}").as_bytes());
        repo.put("crate/src/point.rs", point.replace("Debug", derive).as_bytes());
        assert_eq!(found(&repo), found_at, "{derive}");
    }
}

#[test]
fn a_python_import_that_goes_with_a_move_is_not_found_and_one_alone_is() {
    let repo = python(&[]);
    edit(&repo, "calc.py", "\n\ndef sub(a, b):\n    return a - b\n", "");
    edit(&repo, "calc.py", "\"\"\"Arithmetic.\"\"\"\n", "\"\"\"Arithmetic.\"\"\"\nfrom arith import sub\n");
    repo.put("arith.py", b"import operator\n\n\ndef sub(a, b):\n    return a - b\n");
    assert_eq!(found(&repo), []);
    let repo = python(&[]);
    edit(&repo, "calc.py", "\"\"\"Arithmetic.\"\"\"\n", "\"\"\"Arithmetic.\"\"\"\nimport os\n");
    assert_eq!(found(&repo), at("calc.py", Some(2)));
}

#[test]
fn an_import_that_goes_with_a_move_beside_an_edit_is_found_as_code_added() {
    let repo = python(&[]);
    edit(&repo, "calc.py", "\n\ndef sub(a, b):\n    return a - b\n", "");
    edit(&repo, "calc.py", "a + b", "b + a");
    repo.put("arith.py", b"import operator\n\n\ndef sub(a, b):\n    return a - b\n");
    assert_eq!(found(&repo), at("arith.py", Some(1)));
}

#[test]
fn a_method_moved_inside_its_class_leaves_a_method_of_its_name_deleted_elsewhere_found() {
    let class = "class A:\n    def m(self):\n        return 1\n";
    let other = "class A:\n    def m(self):\n        return 1\n\n    def n(self):\n        return 2\n";
    let rest = "def one():\n    return 1\n\n\ndef two():\n    return 2\n\n\ndef three():\n    return 3\n";
    let repo = python(&[("a.py", &format!("{class}\n\n{rest}")), ("b.py", other)]);
    repo.put("a.py", rest.as_bytes());
    repo.put("c.py", class.as_bytes());
    repo.put("b.py", b"class A:\n    def n(self):\n        return 2\n");
    assert_eq!(found(&repo), at("b.py", None));
}

#[test]
fn an_import_moved_alone_is_found() {
    let repo = python(&[("other.py", "import plugins\n\n\ndef one():\n    return 1\n")]);
    edit(&repo, "other.py", "import plugins\n\n\n", "");
    edit(&repo, "calc.py", "\"\"\"Arithmetic.\"\"\"\n", "\"\"\"Arithmetic.\"\"\"\nimport plugins\n");
    assert_eq!(found(&repo), at("calc.py", Some(2)));
}

#[test]
fn a_test_moved_beside_an_import_added_to_code_leaves_the_import_found() {
    let other = "pub fn two() -> i32 {\n    2\n}\n\n#[cfg(test)]\nmod tests {\n    use super::*;\n\n    #[test]\n    \
                 fn twos() {\n        assert_eq!(two(), 2);\n    }\n}\n";
    let lib = format!("mod other;\n\n{LIB}");
    let repo = Repo::with(&[
        ("crate/Cargo.toml", MANIFEST.as_bytes()),
        ("crate/src/lib.rs", lib.as_bytes()),
        ("crate/src/other.rs", other.as_bytes()),
    ]);
    let adds = "\n    #[test]\n    fn adds() {\n        assert_eq!(add(1, 2), 3);\n    }\n";
    let without = LIB.replace(adds, "");
    repo.put("crate/src/lib.rs", format!("mod other;\nuse std::fmt;\n\n{without}").as_bytes());
    let twos = "\n    #[test]\n    fn twos";
    repo.put("crate/src/other.rs", other.replace(twos, &format!("{adds}{twos}")).as_bytes());
    assert_eq!(found(&repo), at("crate/src/lib.rs", Some(2)));
}

#[test]
fn a_python_class_moved_with_only_its_docstring_reworded_is_not_found() {
    let shapes = "class Box:\n    \"\"\"A box.\"\"\"\n\n    size = 1\n\n\ndef area(w, h):\n    return w * h\n";
    let repo = python(&[("shapes.py", shapes)]);
    repo.put("shapes.py", b"def area(w, h):\n    return w * h\n");
    repo.put("boxes.py", b"class Box:\n    \"\"\"A box of things.\"\"\"\n\n    size = 1\n");
    assert_eq!(found(&repo), []);
}

#[test]
fn a_test_moved_unchanged_is_no_test_touched() {
    let repo = python(&[("tests/test_other.py", "from calc import add\n")]);
    edit(&repo, "calc.py", "a - b", "b - a");
    repo.put("tests/test_calc.py", b"from calc import add\n");
    repo.put("tests/test_other.py", b"from calc import add\n\n\ndef test_add():\n    assert add(1, 2) == 3\n");
    assert_eq!(found(&repo), at("calc.py", Some(10)));
}

#[test]
fn a_comment_or_blank_line_edited_in_a_test_is_no_test_touched() {
    let repo = python(&[]);
    edit(&repo, "calc.py", "a - b", "b - a");
    edit(&repo, "tests/test_calc.py", "def test_add():\n", "def test_add():\n    # one and two\n\n");
    assert_eq!(found(&repo), at("calc.py", Some(10)));
}

#[test]
fn a_test_removed_or_its_file_deleted_is_no_test_touched() {
    let repo = python(&[]);
    edit(&repo, "calc.py", "a - b", "b - a");
    edit(&repo, "tests/test_calc.py", "    assert add(1, 2) == 3\n", "    pass\n");
    edit(&repo, "tests/test_calc.py", "    pass\n", "");
    assert_eq!(found(&repo), at("calc.py", Some(10)));
    std::fs::remove_file(repo.repo.join("tests/test_calc.py")).unwrap();
    assert_eq!(found(&repo), at("calc.py", Some(10)));
}
