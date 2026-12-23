//! What lang_python lists for the doc-names check: a file's definitions and re-exports by their qualified names, and
//! its docstrings.
//! What the check decides with them is crates/gate/tests/doc_names.rs's.

use std::collections::BTreeSet;
use std::path::Path;

use lang_python::{definitions, doc_comments, re_exports};

const SOURCE: &str = "\
'''The module.'''

if True:
    class Report:
        \"\"\"Renders.

            Indented more.
        Back.
        \"\"\"

        def render(self):
            def inner():
                'Not listed: a nested def.'
            return 1


def markdown():
    f\"not a docstring\"
";

#[test]
fn definitions_are_named_by_module_classes_and_own_name_in_the_order_they_start() {
    let names: Vec<String> =
        definitions(Path::new("pkg/report.py"), SOURCE.as_bytes()).iter().map(|d| d.name.join(".")).collect();
    assert_eq!(names, ["pkg.report.Report", "pkg.report.Report.render", "pkg.report.markdown"]);
    let package: Vec<String> =
        definitions(Path::new("pkg/__init__.py"), b"def f(): pass\n").iter().map(|d| d.name.join(".")).collect();
    assert_eq!(package, ["pkg.f"]);
}

#[test]
fn definitions_that_differ_only_in_their_docstrings_have_one_body() {
    let bodies = |source: &str| -> Vec<String> {
        definitions(Path::new("m.py"), source.as_bytes()).into_iter().map(|d| d.body).collect()
    };
    let documented = "\
class Report:
    \"\"\"Renders.\"\"\"

    def render(self):
        'Renders it.'
        return 1


def markdown():
    \"\"\"Markdown.\"\"\"
    return \"md\"
";
    let edited = documented.replace("Renders.", "Draws.").replace("Renders it.", "Draws it.");
    let edited = edited.replace("Markdown.", "MD.");
    let undocumented = "class Report:\n    def render(self):\n        return 1\n\n\n\
                        def markdown():\n    return \"md\"\n";
    assert_eq!(bodies(&edited), bodies(documented));
    assert_eq!(bodies(undocumented), bodies(documented));
    let changed = documented.replace("return \"md\"", "return \"html\"");
    assert_ne!(bodies(&changed)[2], bodies(documented)[2]);
}

#[test]
fn docstrings_are_listed_at_their_line_without_quotes_their_shared_indentation_removed() {
    let docs: Vec<(u32, String)> = doc_comments(SOURCE.as_bytes()).into_iter().map(|d| (d.line, d.text)).collect();
    assert_eq!(
        docs,
        [
            (1, "The module.".to_string()),
            (5, "Renders.\n\n    Indented more.\nBack.\n".to_string()),
            (13, "Not listed: a nested def.".to_string()),
        ]
    );
}

#[test]
fn docs_module_level_imports_of_the_tree_are_listed_by_the_name_they_bind_in_the_module_a_nested_one_by_none() {
    let source = "\
from .render import markdown, html as page
from . import render
import tools.paths
import tools.paths as p, tools.missing as m
from .all import *
try:
    from fast import Parser
except ImportError:
    from slow import Parser
if TYPE_CHECKING:
    from tools import Never
else:
    from tools import Always


def f():
    from tools import hidden


class C:
    from tools import field
";
    let files = [
        ("pkg/report.py", source),
        ("pkg/render.py", ""),
        ("src/tools/__init__.py", ""),
        ("src/tools/paths.py", ""),
        ("slow.py", ""),
    ];
    assert_eq!(
        re_exported(&files),
        names(&[
            "pkg.report.markdown",
            "pkg.report.page",
            "pkg.report.render",
            "pkg.report.tools",
            "pkg.report.p",
            "pkg.report.m",
            "pkg.report.Parser",
            "pkg.report.Always",
        ])
    );
    let package = [("pkg/__init__.py", "from .report import markdown\n"), ("pkg/report.py", "")];
    assert_eq!(re_exported(&package), names(&["pkg.markdown"]));
    assert_eq!(re_exported(&[("pkg/bad.py", "from .report import (\n"), ("pkg/report.py", "")]), names(&[]));
}

#[test]
fn docs_an_import_of_a_library_is_not_listed_nor_what_a_star_import_or_an_assignment_takes_of_it() {
    let report = "\
import markdown
import os.path, json as j
from library import html
from pkg._native import text
md = markdown
page = html
";
    let files = [("pkg/report.py", report), ("pkg/__init__.py", "from .report import *\n"), ("pkg/markdown.py", "")];
    assert_eq!(re_exported(&files), names(&[]));
}

#[test]
fn docs_a_relative_import_is_listed_whether_or_not_the_tree_has_the_module() {
    let report = "from ._native import markdown, html as page\nfrom . import built\nfrom ._native import *\n";
    let files = [("pkg/report.py", report), ("pkg/__init__.py", "from .report import *\n")];
    let brought = ["markdown", "page", "built"].map(|name| [format!("pkg.{name}"), format!("pkg.report.{name}")]);
    assert_eq!(re_exported(&files), BTreeSet::from_iter(brought.into_iter().flatten()));
}

/// The names the modules of `files`, each (path, source), re-export, their parts joined by `.`.
fn re_exported(files: &[(&str, &str)]) -> BTreeSet<String> {
    let files: Vec<_> = files.iter().map(|(path, source)| ((*path).into(), source.as_bytes().to_vec())).collect();
    re_exports(&files).iter().map(|name| name.join(".")).collect()
}

/// `written` as [`re_exported`] gives names.
fn names(written: &[&str]) -> BTreeSet<String> {
    written.iter().map(ToString::to_string).collect()
}

const RENDER: &str = "\
import json
from . import other

def markdown():
    pass

def _private():
    pass

class Report:
    def render(self):
        pass
";

/// What `from .render import *` binds in pkg/report.py, pkg/render.py being `RENDER` then `all`, but for `pkg.report.`.
fn starred(all: &str) -> BTreeSet<String> {
    let render = format!("{RENDER}\n{all}");
    let files =
        [("pkg/report.py", "from .render import *\n"), ("pkg/render.py", render.as_str()), ("pkg/other.py", "")];
    re_exported(&files).iter().filter_map(|name| name.strip_prefix("pkg.report.")).map(String::from).collect()
}

#[test]
fn docs_a_star_import_re_exports_the_public_names_of_its_module_or_those_its_all_lists() {
    let public = names(&["other", "markdown", "Report", "Report.render"]);
    assert_eq!(starred(""), public);
    assert_eq!(
        starred("__all__ = ['_private', \"Report\", 'missing']\n"),
        names(&["_private", "Report", "Report.render"])
    );
    assert_eq!(starred("__all__ = ()\n"), names(&[]));
    // An `__all__` that cannot be told keeps every name.
    let every = names(&["other", "markdown", "_private", "Report", "Report.render"]);
    for all in ["__all__ = ['Report']\n__all__ += other\n", "__all__ = [*other, 'Report']\n", "__all__ = f()\n"] {
        assert_eq!(starred(all), every, "{all}");
    }
}

#[test]
fn docs_an_all_is_read_where_only_words_or_another_module_s_name_it_and_keeps_every_name_where_imported() {
    let listed = names(&["Report", "Report.render"]);
    assert_eq!(starred("__all__ = ['Report']\n\"\"\"See __all__.\"\"\"\n"), listed);
    assert_eq!(starred("__all__ = ['Report']\nother = json.__all__\ndef f(): return __all__\n"), listed);
    let imported = starred("from .other import names as __all__\n");
    assert!(imported.contains("_private") && imported.contains("markdown"), "{imported:?}");
}

#[test]
fn docs_an_all_is_read_where_other_statements_only_read_it_and_keeps_every_name_where_one_may_change_it() {
    let listed = names(&["Report", "Report.render"]);
    for reading in [
        "for n in __all__:\n    print(n)\n",
        "assert len(__all__) == 1\n",
        "first = __all__[0]\n",
        "other[__all__[0]] = 1\ndel other[__all__[0]]\n",
        "names = sorted(__all__) + [n for n in __all__]\n",
        "if 'Report' in __all__:\n    at = __all__.index('Report')\n",
        "render.__all__ = []\nrender.__all__.append('markdown')\n",
        "if TYPE_CHECKING:\n    __all__ += ['markdown']\n",
    ] {
        assert_eq!(starred(&format!("__all__ = ['Report']\n{reading}")), listed, "{reading}");
        assert_eq!(starred(&format!("{reading}__all__ = ['Report']\n")), listed, "{reading}");
    }
    for changing in [
        "__all__ = ['markdown']\n",
        "__all__ += ['markdown']\n",
        "__all__.append('markdown')\n",
        "for n in other:\n    __all__.extend(n)\n",
        "add = __all__.append\n",
        "__all__[0] = 'markdown'\n",
        "__all__[1:] += ['markdown']\n",
        "del __all__[0]\n",
        "__all__[0], other = 'markdown', 1\n",
        "[other, *__all__[1:]] = other\n",
        "(__all__[0]) = 'markdown'\n",
        "del __all__[0], other\n",
        "del (__all__[0])\n",
        "for __all__[0] in other:\n    pass\n",
        "with other as __all__[0]:\n    pass\n",
        "del __all__\n",
        "for __all__ in other:\n    pass\n",
        "with other as __all__:\n    pass\n",
    ] {
        assert!(starred(&format!("__all__ = ['Report']\n{changing}")).contains("markdown"), "{changing}");
    }
}

#[test]
fn docs_star_imports_are_followed_through_modules_and_end_where_they_read_each_other() {
    let files = [
        ("src/pkg/__init__.py", "from pkg.a import *\n"),
        ("src/pkg/a.py", "from .b import *\nfrom . import *\ndef one(): pass\n"),
        ("src/pkg/b.py", "from .a import *\nfrom library import *\ndef two(): pass\n"),
    ];
    let expected = ["src.pkg.one", "src.pkg.two", "src.pkg.a.two", "src.pkg.b.one"];
    assert_eq!(re_exported(&files), names(&expected));
}

#[test]
fn docs_an_assignment_re_exports_a_name_of_the_tree_and_nothing_else() {
    let assigned = |source: &str| {
        let files = [("pkg/report.py", source), ("pkg/render.py", RENDER)];
        re_exported(&files).contains("pkg.report.markdown")
    };
    for source in [
        "from . import render\nmarkdown = render.markdown\n",
        "from . import render as r\nmarkdown: object = r.markdown\n",
        "import pkg.render\nmarkdown = pkg.render.markdown\n",
        "import pkg.render as r\nif r:\n    markdown = r.Report.render\n",
        "from .render import markdown as md\nmarkdown = md\n",
        "def _markdown(): pass\nmarkdown = _markdown\n",
        "class R:\n    def md(self): pass\nmarkdown = R.md\n",
    ] {
        assert!(assigned(source), "{source}");
    }
    for source in [
        "from . import render\nmarkdown = render.missing\n",
        "from . import render\nmarkdown = render.markdown()\n",
        "from . import render\ndef f():\n    markdown = render.markdown\n",
        "import library\nmarkdown = library.markdown\n",
        "markdown = 1\n",
        "markdown = markdown\n",
        "markdown: object\n",
    ] {
        assert!(!assigned(source), "{source}");
    }
}
