//! The walk of a Rust file's tree-sitter tree that gathers what the model is made of: each `fn` with the items that
//! hold it, its attributes, assertions and discarded values and, for one no other `fn` holds, the flow of its body;
//! each inline module; and every name the file binds.
//!
//! A macro's arguments are walked as code when they are expressions separated by commas, as an assertion's or
//! `vec![...]`'s are; any other macro's tokens are a language of its own, left unread, as clippy's own
//! `cognitive_complexity` reads no macro. tree-sitter leaves them a token tree, so [`Walk::macro_args`] parses each
//! argument again on its own.

use model::{first_line, Assertion, Binding, Constant, Flow, Sleep, Weakening, WeakeningKind};
use tree_sitter::{Node, Parser, Tree};

pub use parse_tree::{children, named};

use crate::docs::{bound_by, Bound};

/// The macros a test asserts with, by the last segment of their path.
const ASSERTION_MACROS: &[&str] =
    &["assert", "assert_eq", "assert_ne", "debug_assert", "debug_assert_eq", "debug_assert_ne", "panic"];

/// What a macro argument is wrapped in to parse it alone as an expression: the argument is the one expression in the
/// parentheses, and the newline ends a line comment it may end with.
const ARG_PREFIX: &[u8] = b"fn f(){(";
const ARG_SUFFIX: &[u8] = b"\n);}";

/// The text a tree was parsed from, the file's own or a macro argument's wrapped (`ARG_PREFIX`), and where its bytes
/// lie in the file.
#[derive(Clone, Copy)]
pub struct Text<'t> {
    pub bytes: &'t [u8],
    /// What to add to a byte offset in `bytes` for the offset in the file of the same byte.
    shift: isize,
}

impl<'t> Text<'t> {
    /// The text of a whole file, `bytes`, whose offsets are the file's.
    pub fn of_file(bytes: &'t [u8]) -> Text<'t> {
        Text { bytes, shift: 0 }
    }

    /// The offset in the file of where `node` starts.
    pub fn start(&self, node: Node) -> usize {
        node.start_byte().checked_add_signed(self.shift).unwrap_or(0)
    }

    /// The offset in the file just past where `node` ends: exclusive, so its last byte is at one less.
    pub fn end(&self, node: Node) -> usize {
        node.end_byte().checked_add_signed(self.shift).unwrap_or(0)
    }

    /// `node`'s source text, as written.
    pub fn of(&self, node: Node) -> &'t str {
        std::str::from_utf8(&self.bytes[node.byte_range()]).unwrap_or_default()
    }
}

/// Line numbers of a file's byte offsets.
pub struct Lines {
    /// The offset of the first byte of each line.
    starts: Vec<usize>,
}

impl Lines {
    pub fn of(bytes: &[u8]) -> Lines {
        let ends = bytes.iter().enumerate().filter(|(_, &b)| b == b'\n').map(|(i, _)| i + 1);
        Lines { starts: std::iter::once(0).chain(ends).collect() }
    }

    /// The line, from 1, of the byte at `offset`.
    pub fn line(&self, offset: usize) -> u32 {
        u32::try_from(self.starts.partition_point(|&s| s <= offset)).unwrap_or(u32::MAX)
    }

    /// The column, from 0, in bytes, of the byte at `offset`.
    pub fn column(&self, offset: usize) -> u32 {
        let line = self.starts.partition_point(|&s| s <= offset).saturating_sub(1);
        u32::try_from(offset - self.starts[line]).unwrap_or(u32::MAX)
    }

    /// How many lines the file has, its last one counted though no newline ends it.
    pub fn count(&self) -> u32 {
        u32::try_from(self.starts.len()).unwrap_or(u32::MAX)
    }
}

/// An item that holds a `fn`, as the fn's qualified name and the resolution of its calls read it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Holder {
    Mod(String),
    /// An `impl`: its type and its trait, each as written, without the spaces Rust allows around punctuation.
    Impl {
        ty: String,
        trait_: Option<String>,
    },
    Trait(String),
    Fn(String),
    Const(String),
    Static(String),
}

/// An attribute, outer or inner, as the parser places it; doc comments are none.
#[derive(Clone, Debug)]
pub struct Attr {
    /// Its path, as `should_panic` or `tokio::test`.
    pub path: String,
    /// The attribute, from its `#` to its `]`, as written.
    pub text: String,
    /// The line its `#` is on.
    pub line: u32,
}

/// A value a `fn` throws away: `let _ = value;`, `_ = value;` or `value.ok();`.
#[derive(Clone, Debug)]
pub struct Discard {
    /// The statement as written in the finding, with `{}` where the value goes.
    pub written: &'static str,
    /// The lines of the statement that throws it away, from its `let` or value to its `;`.
    pub lines: model::Lines,
    /// The value thrown away, as written.
    pub text: String,
}

/// A `fn`, in a trait without a body included.
#[derive(Debug)]
pub struct Fn {
    pub name: String,
    /// The items holding it, outermost first.
    pub holders: Vec<Holder>,
    /// The line of its visibility, or of its `fn` and the qualifiers before it.
    pub line: u32,
    /// The line of its first outer attribute or doc comment; `line` when it has none.
    pub attrs_line: u32,
    pub end: u32,
    /// Its own attributes: the outer ones before it and the inner ones, `#![...]`, that open its body.
    pub attrs: Vec<Attr>,
    /// The other attributes written in its body: those on its statements, expressions and the items it holds, with
    /// theirs, and the inner ones of the blocks inside it; those inside the bodies of the fns it holds left out.
    pub body_attrs: Vec<Attr>,
    /// The assertion macros its body calls, those of the closures it holds included and of the fns it holds not.
    pub asserts: Vec<Assertion>,
    /// Each `?` that returns from it, as an assertion of its expression, with how many of `asserts` start before it:
    /// one inside a closure, an async block or a `try` block it holds returns from that instead, and one of a fn it
    /// holds is that fn's. Its shape blanks its literals, as an assertion macro's does, but its literals are none, a
    /// `?` checking no expected value, only that its operand is no `Err` or `None`; its reads are none.
    pub tries: Vec<(usize, Assertion)>,
    /// Its `#[should_panic]`, outer or opening its body, that names the message the panic must hold, by
    /// `expected = "..."` in its parentheses or by `= "..."`, as an assertion whose one literal is that message and
    /// whose shape is the same for both spellings; None when it has no such attribute. An empty message, which every
    /// panic's holds, names none.
    pub expected_panic: Option<Assertion>,
    pub discards: Vec<Discard>,
    /// The assertion macros among `asserts` that hold whatever the code under test does ([`cannot_fail`]), as the
    /// weakenings they are.
    pub tautologies: Vec<Weakening>,
    /// A digest of its body's tokens; None for one without a body.
    pub body: Option<String>,
    /// A digest of the tokens of its outer attributes and of the fn but its name: its qualifiers, generics,
    /// parameters, result type, where clause and body.
    pub declaration: String,
    /// For a fn with a body that no fn holds, the flow of that body and the path of each call in it that reaches no
    /// local name, as written (`["f"]`, `["self", "f"]`, `["Type", "f"]`), the calls of the fns and closures it holds
    /// included, as [`flow`] gives them; None for any other.
    pub flow: Option<(Vec<Flow>, Vec<Vec<String>>)>,
}

/// An inline module, `mod name { ... }`.
#[derive(Debug)]
pub struct Mod {
    pub name: String,
    /// The line of its visibility or its `mod`.
    pub line: u32,
    pub attrs_line: u32,
    pub end: u32,
    /// Its outer attributes.
    pub attrs: Vec<Attr>,
}

/// What [`collect`] gathers of a file.
#[derive(Debug, Default)]
pub struct Items {
    /// Every `fn`, in the order they start.
    pub fns: Vec<Fn>,
    pub mods: Vec<Mod>,
    pub bindings: Vec<Binding>,
    /// Every inner attribute, `#![...]`, written outside the bodies of fns. A fn holds those in its body: the ones
    /// opening it among [`Fn::attrs`], the rest among [`Fn::body_attrs`].
    pub inner_attrs: Vec<Attr>,
    /// The lines of each item compiled only under `cfg(test)`, its outer attributes and doc comments included: one
    /// marked by a `cfg` whose predicate needs `test`, or an inline module whose body opens with such a `#![cfg]`.
    /// An item inside another is listed too.
    pub test_code: Vec<model::Lines>,
    /// The file's constants, as [`model::SourceFile::constants`] has them: each `const` or `static` that only inline
    /// modules hold, if any, whose name no other such item in the file binds, and whose value calls nothing. A call of
    /// a path whose last name starts with a capital, as `Some(3)`, is a constructor by Rust's naming, not a call; a
    /// macro is a call. Out of scope, as Python's: one computed by a call, whose value the file does not spell out,
    /// and an edit to another constant one is built from.
    pub constants: Vec<Constant>,
    /// The calls that wait a fixed time, as [`model::SourceFile::sleeps`] has them: each call, in a macro's arguments
    /// too, whose path ends in `sleep`, as `thread::sleep`, `tokio::time::sleep` or a `sleep` a `use` names, in the
    /// order they start.
    pub sleeps: Vec<Sleep>,
}

/// What `tree`, parsed from `text`, the whole file whose line numbers `lines` gives, holds; `parser` parses macro
/// arguments.
pub fn collect(tree: &Tree, text: Text, lines: &Lines, parser: &mut Parser) -> Items {
    let items = Items::default();
    let mut walk = Walk { lines, parser, items, holders: vec![], current_fn: None, try_owner: None, consts: vec![] };
    walk.node(tree.root_node(), text, false);
    let once = |name: &str| walk.consts.iter().filter(|(n, _)| n == name).count() == 1;
    let constants = walk.consts.iter().filter(|(name, _)| once(name)).filter_map(|(_, c)| c.clone()).collect();
    Items { constants, ..walk.items }
}

/// The walk [`collect`] makes.
struct Walk<'a> {
    lines: &'a Lines,
    parser: &'a mut Parser,
    items: Items,
    /// The items the walk is inside, outermost first.
    holders: Vec<Holder>,
    /// The index in `items.fns` of the innermost `fn` the walk is inside, which owns the assertions and discards met.
    current_fn: Option<usize>,
    /// The index in `items.fns` of the fn a `?` met returns from ([`Fn::tries`]): `current_fn`, but None inside a
    /// closure, an async block or a `try` block that fn holds.
    try_owner: Option<usize>,
    /// The name of each `const` and `static` met that only inline modules hold, if any, with the constant it is when
    /// its name proves to be bound by no other ([`Items::constants`]); None for one whose value calls.
    consts: Vec<(String, Option<Constant>)>,
}

impl Walk<'_> {
    fn line(&self, text: Text, node: Node) -> u32 {
        self.lines.line(text.start(node))
    }

    /// Walks `node`; `assoc` says whether it is an item of an `impl` or a `trait`.
    fn node(&mut self, node: Node, text: Text, assoc: bool) {
        self.test_item(node, text);
        match node.kind() {
            "function_item" | "function_signature_item" => self.function(node, text),
            "foreign_mod_item" | "macro_definition" => {}
            "attribute_item" | "inner_attribute_item" => {
                let attr = attribute(node, text, self.lines);
                let inner = node.kind() == "inner_attribute_item";
                // An inner attribute of a fn's body block is the fn's, as `fn f() { #![cfg(miri)] }`.
                let opens_fn = node.parent().filter(|b| b.kind() == "block").and_then(|b| b.parent());
                match self.current_fn {
                    Some(i) if inner && opens_fn.is_some_and(|f| f.kind() == "function_item") => {
                        self.items.fns[i].attrs.extend(attr)
                    }
                    Some(i) => self.items.fns[i].body_attrs.extend(attr),
                    None if inner => self.items.inner_attrs.extend(attr),
                    None => {}
                }
            }
            "mod_item" => self.module(node, text),
            "impl_item" => {
                let compact = |n: Node| compact_tokens(n, text);
                let ty = node.child_by_field_name("type").map(compact).unwrap_or_default();
                let trait_ = node.child_by_field_name("trait").map(compact);
                self.inside(Holder::Impl { ty, trait_ }, |w| w.items_of(node, text));
            }
            "trait_item" => {
                let name = self.bind_name(node, text, false);
                self.inside(Holder::Trait(name), |w| w.items_of(node, text));
            }
            "const_item" | "static_item" => self.const_or_static(node, text, assoc),
            "struct_item" | "enum_item" | "union_item" | "type_item" | "associated_type" => {
                self.bind_name(node, text, self.trait_fixes_names());
                self.children(node, text);
            }
            "use_as_clause" => {
                if let Some(alias) = node.child_by_field_name("alias") {
                    self.bind(alias, text, false);
                }
            }
            "let_declaration" => self.local(node, text),
            "expression_statement" => {
                self.statement(node, text);
                self.children(node, text);
            }
            "for_expression" => {
                self.bind_field(node, "pattern", text);
                self.children(node, text);
            }
            "match_arm" => {
                self.bind_arm_pattern(node, text);
                self.children(node, text);
            }
            "closure_expression" => {
                self.bind_parameters(node, text, false);
                self.returning_elsewhere(|w| w.children(node, text));
            }
            "async_block" | "try_block" => self.returning_elsewhere(|w| w.children(node, text)),
            "try_expression" => {
                self.try_expression(node, text);
                self.children(node, text);
            }
            "let_condition" => {
                self.bind_field(node, "pattern", text);
                self.children(node, text);
            }
            "macro_invocation" => self.macro_call(node, text),
            "call_expression" => {
                self.sleep(node, text);
                self.children(node, text);
            }
            _ => self.children(node, text),
        }
    }

    /// Records the call `node` in [`Items::sleeps`] when it calls a path that ends in `sleep`, not a method.
    fn sleep(&mut self, node: Node, text: Text) {
        let function = node.child_by_field_name("function").filter(|f| f.kind() != "field_expression");
        let path = function.and_then(|f| call_path(f, text)).unwrap_or_default();
        if path.last().is_some_and(|name| name == "sleep") {
            let last = self.lines.line(text.end(node).saturating_sub(1));
            let lines = model::Lines { first: self.line(text, node), last };
            self.items.sleeps.push(Sleep { lines, call: text.of(node).into() });
        }
    }

    /// Records the `?` expression `node` among the [`Fn::tries`] of the fn it returns from, if any.
    fn try_expression(&mut self, node: Node, text: Text) {
        if let Some(owner) = self.try_owner {
            let (mut tokens, mut literals) = (vec![], vec![]);
            blank_literals(node, text, &mut tokens, &mut literals);
            let (line, shape) = (self.line(text, node), tokens.join(" "));
            let assertion = Assertion { line, text: text.of(node).into(), shape, literals: vec![], reads: vec![] };
            let before = self.items.fns[owner].asserts.len();
            self.items.fns[owner].tries.push((before, assertion));
        }
    }

    /// Walks by `walk` the body of a closure, an async block or a `try` block, from which the `?`s in it return.
    fn returning_elsewhere(&mut self, walk: impl FnOnce(&mut Self)) {
        let owner = self.try_owner.take();
        walk(self);
        self.try_owner = owner;
    }

    /// Records `node`'s lines in [`Items::test_code`] when it is an item compiled only under `cfg(test)`.
    fn test_item(&mut self, node: Node, text: Text) {
        let kind = node.kind();
        let item = match kind {
            "attribute_item" | "inner_attribute_item" => false,
            "use_declaration" | "extern_crate_declaration" | "macro_definition" | "macro_invocation" => true,
            // A macro call with a `;` after it.
            "expression_statement" => first_held(node).is_some_and(|held| held.kind() == "macro_invocation"),
            _ => kind.ends_with("_item"),
        };
        if !item {
            return;
        }
        if only_in_test_builds(node, text) {
            let line = self.line(text, node);
            let first = outer_attributes(node, text, self.lines).0.unwrap_or(line);
            let last = self.lines.line(text.end(node).saturating_sub(1));
            self.items.test_code.push(model::Lines { first, last });
        }
    }

    fn children(&mut self, node: Node, text: Text) {
        for child in named(node) {
            self.node(child, text, false);
        }
    }

    /// Walks a `const` or `static` item, `node`, inside a holder of its name; `assoc` as [`Walk::node`] says.
    fn const_or_static(&mut self, node: Node, text: Text, assoc: bool) {
        let name = self.bind_name(node, text, self.trait_fixes_names());
        if !assoc && self.holders.iter().all(|h| matches!(h, Holder::Mod(_))) {
            let spelled = node.child_by_field_name("value").filter(|v| !has_call(*v, text));
            let constant = spelled.map(|v| Constant {
                name: name.clone(),
                line: self.line(text, node),
                expression: parse_tree::digest(&tokens(v, text).join(" ")),
            });
            self.consts.push((name.clone(), constant));
        }
        // An associated const is no holder: what it holds takes no name from it.
        match (assoc, node.kind()) {
            (true, _) => self.children(node, text),
            (false, "const_item") => self.inside(Holder::Const(name), |w| w.children(node, text)),
            (false, _) => self.inside(Holder::Static(name), |w| w.children(node, text)),
        }
    }

    /// Binds the names the pattern of `arm`, a match arm, binds; its guard binds none of its own.
    fn bind_arm_pattern(&mut self, arm: Node, text: Text) {
        for pattern in arm_patterns(arm) {
            self.bind_pattern(pattern, text, false);
        }
    }

    /// Binds the names the parameters of `function`, a fn or a closure, bind; `fixed` as [`Binding::fixed`] says.
    fn bind_parameters(&mut self, function: Node, text: Text, fixed: bool) {
        for pattern in parameter_patterns(function) {
            self.bind_pattern(pattern, text, fixed);
        }
    }

    /// Walks the items of an `impl` or a `trait`, `node`.
    fn items_of(&mut self, node: Node, text: Text) {
        for child in named(node) {
            if child.kind() == "declaration_list" {
                for item in named(child) {
                    self.node(item, text, true);
                }
            } else {
                self.node(child, text, false);
            }
        }
    }

    /// Whether a trait fixes the names of the items the walk meets now ([`Binding::fixed`]): those an
    /// `impl Trait for T` holds directly, a `fn` with its parameters, a `type` and a `const`, which the trait names.
    fn trait_fixes_names(&self) -> bool {
        matches!(self.holders.last(), Some(Holder::Impl { trait_: Some(_), .. }))
    }

    fn inside(&mut self, holder: Holder, walk: impl FnOnce(&mut Self)) {
        self.holders.push(holder);
        walk(self);
        self.holders.pop();
    }

    /// Records a name `ident` binds, unless it is `_`; `fixed` as [`Binding::fixed`] says.
    fn bind(&mut self, ident: Node, text: Text, fixed: bool) {
        let name = unraw(text.of(ident));
        if name != "_" {
            let at = text.start(ident);
            let binding =
                Binding { name: name.into(), line: self.lines.line(at), column: self.lines.column(at), fixed };
            self.items.bindings.push(binding);
        }
    }

    /// Binds the `name` of the item `node` and gives it, unraw.
    fn bind_name(&mut self, node: Node, text: Text, fixed: bool) -> String {
        match node.child_by_field_name("name") {
            Some(name) => {
                self.bind(name, text, fixed);
                unraw(text.of(name)).into()
            }
            None => String::new(),
        }
    }

    fn bind_field(&mut self, node: Node, field: &str, text: Text) {
        if let Some(pattern) = node.child_by_field_name(field) {
            self.bind_pattern(pattern, text, false);
        }
    }

    fn bind_pattern(&mut self, pattern: Node, text: Text, fixed: bool) {
        for ident in pattern_names(pattern, text) {
            self.bind(ident, text, fixed);
        }
    }

    /// Records a `fn`, `node`, and its name and parameters as bindings, then walks its body with the fn the
    /// innermost holder and the owner of the assertions and discards met.
    fn function(&mut self, node: Node, text: Text) {
        let body = node.child_by_field_name("body");
        let line = self.line(text, node);
        let (attrs_line, attrs) = outer_attributes(node, text, self.lines);
        let name_node = node.child_by_field_name("name");
        let unnamed = children(node).into_iter().filter(|c| Some(*c) != name_node);
        let declared: Vec<&str> =
            preceding_attributes(node).into_iter().chain(unnamed).flat_map(|n| tokens(n, text)).collect();
        let top = !self.holders.iter().any(|h| matches!(h, Holder::Fn(_)));
        let flow = body.filter(|_| top).map(|_| flow(node, text, self.parser));
        let opening = body.into_iter().flat_map(named).filter(|n| n.kind() == "inner_attribute_item");
        let attr_items = preceding_attributes(node).into_iter().chain(opening);
        let expected_panic = attr_items.into_iter().find_map(|a| expected_panic(a, text, self.lines));
        let fixed = self.trait_fixes_names();
        let name = self.bind_name(node, text, fixed);
        self.bind_parameters(node, text, fixed);
        self.items.fns.push(Fn {
            name: name.clone(),
            holders: self.holders.clone(),
            line,
            attrs_line: attrs_line.unwrap_or(line),
            end: self.lines.line(text.end(node).saturating_sub(1)),
            attrs,
            body_attrs: vec![],
            asserts: vec![],
            tries: vec![],
            expected_panic,
            discards: vec![],
            tautologies: vec![],
            body: body.map(|b| parse_tree::digest(&tokens(b, text).join(" "))),
            declaration: parse_tree::digest(&declared.join(" ")),
            flow,
        });
        let outer = self.current_fn.replace(self.items.fns.len() - 1);
        let outer_try = self.try_owner.replace(self.items.fns.len() - 1);
        if let Some(body) = body {
            self.inside(Holder::Fn(name), |w| w.node(body, text, false));
        }
        (self.current_fn, self.try_owner) = (outer, outer_try);
    }

    fn module(&mut self, node: Node, text: Text) {
        let name = node.child_by_field_name("name").map(|n| unraw(text.of(n)).to_string()).unwrap_or_default();
        let Some(body) = node.child_by_field_name("body") else { return };
        let line = self.line(text, node);
        let (attrs_line, attrs) = outer_attributes(node, text, self.lines);
        self.items.mods.push(Mod {
            name: name.clone(),
            line,
            attrs_line: attrs_line.unwrap_or(line),
            end: self.lines.line(text.end(body).saturating_sub(1)),
            attrs,
        });
        self.inside(Holder::Mod(name), |w| w.node(body, text, false));
    }

    /// A `let`: binds its pattern, and records the value a `let _ = value;` throws away.
    fn local(&mut self, node: Node, text: Text) {
        let pattern = node.child_by_field_name("pattern");
        if let Some(pattern) = pattern {
            self.bind_pattern(pattern, text, false);
        }
        if let (Some(pattern), Some(init)) = (pattern, node.child_by_field_name("value")) {
            if pattern.kind() == "_" {
                self.discard("let _ = {};", node, init, text);
            }
        }
        self.children(node, text);
    }

    /// An expression statement ended by `;`: records the value `_ = value;` or `value.ok();` throws away.
    fn statement(&mut self, node: Node, text: Text) {
        let Some(expr) = node.named_child(0) else { return };
        if !children(node).iter().any(|c| c.kind() == ";") {
            return;
        }
        match expr.kind() {
            "assignment_expression" => {
                let left = expr.child_by_field_name("left");
                if let (Some(left), Some(right)) = (left, expr.child_by_field_name("right")) {
                    if left.kind() == "identifier" && text.of(left) == "_" {
                        self.discard("_ = {};", node, right, text);
                    }
                }
            }
            "call_expression" => {
                let method = expr.child_by_field_name("function").filter(|f| f.kind() == "field_expression");
                let no_args = expr.child_by_field_name("arguments").is_some_and(|a| named(a).is_empty());
                if let Some(method) = method.filter(|_| no_args) {
                    let field = method.child_by_field_name("field").map(|f| text.of(f));
                    if let (Some("ok"), Some(receiver)) = (field, method.child_by_field_name("value")) {
                        self.discard("{}.ok();", node, receiver, text);
                    }
                }
            }
            _ => {}
        }
    }

    /// Records that `statement`, written as `written`, throws away the value `thrown`, in the fn the walk is in.
    fn discard(&mut self, written: &'static str, statement: Node, thrown: Node, text: Text) {
        if let Some(i) = self.current_fn {
            let last = self.lines.line(text.end(statement).saturating_sub(1));
            let lines = model::Lines { first: self.line(text, statement), last };
            let discard = Discard { written, lines, text: text.of(thrown).into() };
            self.items.fns[i].discards.push(discard);
        }
    }

    /// A macro call: an assertion of the fn it is in, when an assertion macro; then its arguments, as code.
    fn macro_call(&mut self, node: Node, text: Text) {
        let name = node.child_by_field_name("macro").map(|m| unraw(text.of(macro_name(m))).to_string());
        let args = macro_args(node, text, self.parser);
        if let (Some(owner), Some(name)) = (self.current_fn, name) {
            if ASSERTION_MACROS.contains(&name.as_str()) {
                let mut literals = vec![];
                let tree = node.named_children(&mut node.walk()).find(|c| c.kind() == "token_tree");
                let blanked = tree.map_or(String::new(), |tree| {
                    let mut tokens = vec![];
                    blank_literals(tree, text, &mut tokens, &mut literals);
                    tokens.join(" ")
                });
                let assertion = Assertion {
                    line: self.line(text, node),
                    text: text.of(node).into(),
                    shape: format!("{name}! {blanked}"),
                    literals,
                    reads: tree.map(|t| reads(t, text)).unwrap_or_default(),
                };
                self.items.fns[owner].asserts.push(assertion);
                if cannot_fail(&name, &args) {
                    let first = self.line(text, node);
                    let last = self.lines.line(text.end(node).saturating_sub(1));
                    self.items.fns[owner].tautologies.push(Weakening {
                        lines: model::Lines { first, last },
                        kind: WeakeningKind::Tautology,
                        code: model::without_whitespace(text.of(node)),
                        message: format!(
                            "`{}` added: it holds whatever the code under test does.",
                            first_line(text.of(node))
                        ),
                    });
                }
            }
        }
        for (tree, bytes, shift) in args {
            let arg_text = Text { bytes: &bytes, shift };
            if let Some(arg) = wrapped_arg(&tree) {
                self.node(arg, arg_text, false);
            }
        }
    }
}

/// The flow of the body of `function`, a `fn` with one, and the path of each call in it, the calls of the fns and
/// closures it holds included. A call of a name bound inside `function` where the call stands, by a parameter, a
/// pattern or a fn the body holds, reaches that and is left out.
fn flow(function: Node, text: Text, parser: &mut Parser) -> (Vec<Flow>, Vec<Vec<String>>) {
    let mut walker = FlowWalk { parser, calls: vec![], locals: vec![], held: None };
    let out = walker.body(function, text);
    (out, walker.calls)
}

/// The walk [`flow`] makes.
struct FlowWalk<'a> {
    parser: &'a mut Parser,
    /// The path of each call met that reaches no local.
    calls: Vec<Vec<String>>,
    /// The names in scope where the walk is that the walked fn binds, the one that hides the others of its name last.
    /// The variables of the fn around a held one stay among them, though only its items are in scope there: Rust
    /// refuses a held fn that names such a variable (E0434) rather than look past it.
    locals: Vec<Local>,
    /// The innermost held fn the walk is in; None outside any.
    held: Option<HeldFn>,
}

/// A name a fn's body or its parameters bind.
struct Local {
    name: String,
    names: Named,
}

/// What a [`Local`] names.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Named {
    Variable,
    /// A held fn, by the id of the block or the module's body it is written in: one for all the copies of a fn
    /// written once per `cfg`, since a build has one of them.
    HeldFn(usize),
    /// What a `use` brings, which may be the file's fn of the name: a call of it is read as one of that.
    Import,
}

/// A fn that the walked one holds.
struct HeldFn {
    name: String,
    /// What a call of its bare name reaches when it reaches it; None for an `impl`'s or a `trait`'s, which only `self`
    /// or `Self` calls.
    bare: Option<Named>,
    /// Whether a call of itself was met in its body, outside the fns it holds in turn.
    recursive: bool,
}

impl FlowWalk<'_> {
    /// The flow `node` holds, appended to `out`.
    fn node(&mut self, node: Node, text: Text, out: &mut Vec<Flow>) {
        match node.kind() {
            "if_expression" => self.if_chain(node, text, out),
            "let_declaration" => self.let_else(node, text, out),
            "match_expression" => self.match_flow(node, text, out),
            "loop_expression" | "while_expression" | "for_expression" => {
                let head =
                    node.child_by_field_name(if node.kind() == "for_expression" { "value" } else { "condition" });
                let (level, nested) = self.scoped(|w| {
                    let level = head.map(|h| w.part(h, text)).unwrap_or_default();
                    // A `for`'s; a `while let`'s is bound by its condition.
                    w.bind_field(node, "pattern", text);
                    (level, node.child_by_field_name("body").map(|b| w.part(b, text)).unwrap_or_default())
                });
                out.push(Flow::Increment { nesting: true, level, nested });
            }
            "break_expression" | "continue_expression" => self.jump(node, text, out),
            "binary_expression" | "let_chain" if logical(node, text).is_some() => {
                let (mut ands, mut operands) = (vec![], vec![]);
                logical_run(node, text, &mut ands, &mut operands);
                let mut held = vec![];
                self.each(operands, text, &mut held);
                out.push(Flow::Booleans { ands, operands: held });
            }
            "closure_expression" => {
                let body = self.body(node, text);
                out.push(Flow::Nesting { recursive: false, body });
            }
            // A body's or an inline module's items are in scope in the whole of it, before they are written too.
            "block" | "declaration_list" => self.scoped(|w| {
                w.bind_items(node, text);
                w.children(node, text, out);
            }),
            // A module sees no name of the fn around it.
            "mod_item" => {
                let around = std::mem::take(&mut self.locals);
                self.children(node, text, out);
                self.locals = around;
            }
            // In scope in the rest of the condition and in the block it guards, whose construct ends the scope.
            "let_condition" => {
                self.children(node, text, out);
                self.bind_field(node, "pattern", text);
            }
            "function_item" => self.nested_fn(node, text, false, out),
            "impl_item" | "trait_item" => self.items_of(node, text, out),
            "call_expression" => {
                if let Some(path) = node.child_by_field_name("function").and_then(|f| call_path(f, text)) {
                    self.call(path);
                }
                self.children(node, text, out);
            }
            "macro_invocation" => self.macro_call(node, text, out),
            "foreign_mod_item"
            | "macro_definition"
            | "attribute_item"
            | "inner_attribute_item"
            | "function_signature_item" => {}
            _ => self.children(node, text, out),
        }
    }

    /// Records a call of `path`: of the held fn the walk is in, of a local, or one for [`flow`] to give.
    fn call(&mut self, path: Vec<String>) {
        let local = match path.as_slice() {
            [name] => self.locals.iter().rev().find(|l| l.name == *name).map(|l| l.names),
            _ => None,
        };
        if let Some(held) = &mut self.held {
            held.recursive |= match path.as_slice() {
                [name] => *name == held.name && local.is_some() && local == held.bare,
                [own, name] => held.bare.is_none() && (own == "self" || own == "Self") && *name == held.name,
                _ => false,
            };
        }
        if matches!(local, None | Some(Named::Import)) {
            self.calls.push(path);
        }
    }

    /// Walks by `walk` what the names it binds are in scope in, and takes them out of scope after it.
    fn scoped<T>(&mut self, walk: impl FnOnce(&mut Self) -> T) -> T {
        let around = self.locals.len();
        let walked = walk(self);
        self.locals.truncate(around);
        walked
    }

    /// Takes the names that the pattern `pattern` binds into scope.
    fn bind(&mut self, pattern: Node, text: Text) {
        let names = pattern_names(pattern, text).into_iter();
        self.locals.extend(names.map(|n| Local { name: unraw(text.of(n)).into(), names: Named::Variable }));
    }

    /// Takes the fns that `body`, a block or an inline module's body, holds directly into scope, and the names its
    /// `use`s bring. A glob's names are not known here, so it brings none.
    fn bind_items(&mut self, body: Node, text: Text) {
        let items = named(body);
        let imported = items.iter().flat_map(|item| bound_by(*item, text)).filter_map(|bound| match bound {
            Bound::Name(name) => Some(Local { name, names: Named::Import }),
            Bound::Glob(_) => None,
        });
        self.locals.extend(imported);
        // After the imports: one of a fn's name is there only for the builds the fn's `cfg` leaves out.
        let fns = items.iter().filter(|n| n.kind() == "function_item").filter_map(|f| f.child_by_field_name("name"));
        let names = Named::HeldFn(body.id());
        self.locals.extend(fns.map(|name| Local { name: unraw(text.of(name)).into(), names }));
    }

    /// [`FlowWalk::bind`] of the pattern in `node`'s field `field`, if it has one.
    fn bind_field(&mut self, node: Node, field: &str, text: Text) {
        if let Some(pattern) = node.child_by_field_name(field) {
            self.bind(pattern, text);
        }
    }

    /// The flow of the body of `function`, a fn or a closure, where its parameters are in scope.
    fn body(&mut self, function: Node, text: Text) -> Vec<Flow> {
        self.scoped(|w| {
            for pattern in parameter_patterns(function) {
                w.bind(pattern, text);
            }
            function.child_by_field_name("body").map(|b| w.part(b, text)).unwrap_or_default()
        })
    }

    fn children(&mut self, node: Node, text: Text, out: &mut Vec<Flow>) {
        self.each(named(node), text, out);
    }

    fn each(&mut self, nodes: Vec<Node>, text: Text, out: &mut Vec<Flow>) {
        for node in nodes {
            self.node(node, text, out);
        }
    }

    /// A `let`, `node`: its value, and its `else` block, which nests, when it is a let-else; its names are in scope
    /// after both.
    fn let_else(&mut self, node: Node, text: Text, out: &mut Vec<Flow>) {
        if let Some(value) = node.child_by_field_name("value") {
            self.node(value, text, out);
        }
        if let Some(otherwise) = node.child_by_field_name("alternative") {
            let nested = self.part(otherwise, text);
            out.push(Flow::Increment { nesting: true, level: vec![], nested });
        }
        self.bind_field(node, "pattern", text);
    }

    /// A `match`, `node`: one increment for all its arms, its scrutinee at its level and each arm's guard and value
    /// nested.
    fn match_flow(&mut self, node: Node, text: Text, out: &mut Vec<Flow>) {
        let level = node.child_by_field_name("value").map(|v| self.part(v, text)).unwrap_or_default();
        let mut nested = vec![];
        let arms = node.child_by_field_name("body").map(named).unwrap_or_default();
        for arm in arms.into_iter().filter(|a| a.kind() == "match_arm") {
            let guard = arm.child_by_field_name("pattern").and_then(|p| p.child_by_field_name("condition"));
            self.scoped(|w| {
                for pattern in arm_patterns(arm) {
                    w.bind(pattern, text);
                }
                for part in guard.into_iter().chain(arm.child_by_field_name("value")) {
                    w.node(part, text, &mut nested);
                }
            });
        }
        out.push(Flow::Increment { nesting: true, level, nested });
    }

    /// A `break` or `continue`, `node`: an increment when it names a label, and the flow of its value.
    fn jump(&mut self, node: Node, text: Text, out: &mut Vec<Flow>) {
        let (labels, values): (Vec<Node>, Vec<Node>) = named(node).into_iter().partition(|p| p.kind() == "label");
        if !labels.is_empty() {
            out.push(Flow::Increment { nesting: false, level: vec![], nested: vec![] });
        }
        self.each(values, text, out);
    }

    /// The items of an `impl` or a `trait`, `node`: each fn a method the walked fn holds.
    fn items_of(&mut self, node: Node, text: Text, out: &mut Vec<Flow>) {
        for item in node.child_by_field_name("body").map(named).unwrap_or_default() {
            if item.kind() == "function_item" {
                self.nested_fn(item, text, true, out);
            } else {
                self.node(item, text, out);
            }
        }
    }

    /// The arguments of a macro call, `node`, each that reads as an expression read as one.
    fn macro_call(&mut self, node: Node, text: Text, out: &mut Vec<Flow>) {
        for (tree, bytes, shift) in macro_args(node, text, self.parser) {
            if let Some(arg) = wrapped_arg(&tree) {
                self.node(arg, Text { bytes: &bytes, shift }, out);
            }
        }
    }

    /// The flow `node` holds, as one part of a node of flow.
    fn part(&mut self, node: Node, text: Text) -> Vec<Flow> {
        let mut out = vec![];
        self.node(node, text, &mut out);
        out
    }

    /// An `if`, with the `else if`s and the `else` that follow it, each an increment of its own at the `if`'s level.
    fn if_chain(&mut self, node: Node, text: Text, out: &mut Vec<Flow>) {
        let mut node = node;
        let mut nesting = true;
        loop {
            let (level, nested) = self.scoped(|w| {
                let mut part = |field| node.child_by_field_name(field).map(|n| w.part(n, text)).unwrap_or_default();
                (part("condition"), part("consequence"))
            });
            out.push(Flow::Increment { nesting, level, nested });
            nesting = false;
            let Some(otherwise) = node.child_by_field_name("alternative").and_then(first_held) else {
                return;
            };
            if otherwise.kind() == "if_expression" {
                node = otherwise;
            } else {
                let nested = self.part(otherwise, text);
                out.push(Flow::Increment { nesting: false, level: vec![], nested });
                return;
            }
        }
    }

    /// A fn the walked one holds, `node`; `method` says whether it is an `impl`'s or a `trait`'s.
    fn nested_fn(&mut self, node: Node, text: Text, method: bool, out: &mut Vec<Flow>) {
        let name = node.child_by_field_name("name").map(|n| unraw(text.of(n))).unwrap_or_default().into();
        let bare = node.parent().filter(|_| !method).map(|body| Named::HeldFn(body.id()));
        let held = HeldFn { name, bare, recursive: false };
        let around = self.held.replace(held);
        let body = self.body(node, text);
        let recursive = std::mem::replace(&mut self.held, around).is_some_and(|h| h.recursive);
        out.push(Flow::Nesting { recursive, body });
    }
}

/// Whether `node` is a `&&` or `||` and which: true for `&&`; a let chain is all `&&`. None for any other node.
fn logical(node: Node, text: Text) -> Option<bool> {
    match node.kind() {
        "let_chain" => Some(true),
        "binary_expression" => match node.child_by_field_name("operator").map(|o| text.of(o)) {
            Some("&&") => Some(true),
            Some("||") => Some(false),
            _ => None,
        },
        _ => None,
    }
}

/// Appends to `ands` the operators of the run of `&&` and `||` that `node`, one of them or a let chain, starts,
/// through parentheses, in the order they are written, and to `operands` what they join.
fn logical_run<'t>(node: Node<'t>, text: Text, ands: &mut Vec<bool>, operands: &mut Vec<Node<'t>>) {
    if node.kind() == "let_chain" {
        for part in children(node) {
            if part.kind() == "&&" {
                ands.push(true);
            } else if part.is_named() && !part.is_extra() {
                logical_operand(part, text, ands, operands);
            }
        }
        return;
    }
    if let (Some(left), Some(right)) = (node.child_by_field_name("left"), node.child_by_field_name("right")) {
        logical_operand(left, text, ands, operands);
        ands.push(logical(node, text) == Some(true));
        logical_operand(right, text, ands, operands);
    }
}

fn logical_operand<'t>(node: Node<'t>, text: Text, ands: &mut Vec<bool>, operands: &mut Vec<Node<'t>>) {
    if node.kind() == "parenthesized_expression" {
        if let Some(inner) = first_held(node) {
            return logical_operand(inner, text, ands, operands);
        }
    }
    if logical(node, text).is_some() {
        logical_run(node, text, ands, operands);
    } else {
        operands.push(node);
    }
}

/// The path a call's `function` names it by, as written, when it is a path or a method of `self`: `["f"]`,
/// `["Type", "f"]`, `["self", "f"]`; None for any other callee, such as `<T as Trait>::f` or a closure in a field.
fn call_path(function: Node, text: Text) -> Option<Vec<String>> {
    let function =
        if function.kind() == "generic_function" { function.child_by_field_name("function")? } else { function };
    if function.kind() == "field_expression" {
        let receiver = function.child_by_field_name("value")?;
        let method = function.child_by_field_name("field")?;
        return (receiver.kind() == "self").then(|| vec!["self".into(), unraw(text.of(method)).into()]);
    }
    let mut path = vec![];
    let mut at = Some(function);
    while let Some(node) = at {
        match node.kind() {
            "identifier" | "self" | "super" | "crate" | "type_identifier" => {
                path.push(unraw(text.of(node)).into());
                at = None;
            }
            "scoped_identifier" | "scoped_type_identifier" => {
                path.push(unraw(text.of(node.child_by_field_name("name")?)).into());
                at = node.child_by_field_name("path");
            }
            "generic_type" => at = node.child_by_field_name("type"),
            _ => return None,
        }
    }
    path.reverse();
    Some(path)
}

/// Each argument of the macro call `node`, a tree of its own of the argument wrapped as `ARG_PREFIX` says, with the
/// text it was parsed from and its shift (see [`Text`]); none unless every argument is an expression and they are
/// separated by commas, a trailing one allowed, as syn's `Punctuated<Expr, Token![,]>` reads them.
fn macro_args(node: Node, text: Text, parser: &mut Parser) -> Vec<(Tree, Vec<u8>, isize)> {
    let Some(tree) = named(node).into_iter().find(|c| c.kind() == "token_tree") else { return vec![] };
    let inside = children(tree);
    let inside = inside.get(1..inside.len().saturating_sub(1)).unwrap_or_default();
    // Each argument's tokens, comments left out.
    let mut args: Vec<Vec<Node>> = vec![vec![]];
    for token in inside {
        if token.kind() == "," {
            args.push(vec![]);
        } else if let (false, Some(arg)) = (token.is_extra(), args.last_mut()) {
            arg.push(*token);
        }
    }
    if args.last().is_some_and(Vec::is_empty) {
        args.pop();
    }
    let mut out = vec![];
    for arg in args {
        let (Some(first), Some(last)) = (arg.first(), arg.last()) else { return vec![] };
        let mut bytes = ARG_PREFIX.to_vec();
        bytes.extend_from_slice(&text.bytes[first.start_byte()..last.end_byte()]);
        bytes.extend_from_slice(ARG_SUFFIX);
        let shift = text.shift + first.start_byte() as isize - ARG_PREFIX.len() as isize;
        let Some(parsed) = parser.parse(&bytes, None) else { return vec![] };
        if parsed.root_node().has_error() || wrapped_arg(&parsed).is_none() {
            return vec![];
        }
        out.push((parsed, bytes, shift));
    }
    out
}

/// Whether a call of the assertion macro `name`, its arguments `args` as [`macro_args`] gives them, holds whatever the
/// code under test does: an `assert!` or a `debug_assert!` of `true`, or of a comparison by `==`, `<=` or `>=` of two
/// [`alike`] operands, or an `assert_eq!` or a `debug_assert_eq!` of two alike operands.
fn cannot_fail(name: &str, args: &[(Tree, Vec<u8>, isize)]) -> bool {
    let exprs: Vec<(Node, Text)> = args
        .iter()
        .filter_map(|(tree, bytes, shift)| Some((wrapped_arg(tree)?, Text { bytes, shift: *shift })))
        .collect();
    match (name, exprs.as_slice()) {
        ("assert" | "debug_assert", [(condition, text), ..]) => {
            if condition.kind() == "boolean_literal" {
                return text.of(*condition) == "true";
            }
            let operator = condition.child_by_field_name("operator").map(|o| text.of(o));
            let (Some(left), Some(right)) =
                (condition.child_by_field_name("left"), condition.child_by_field_name("right"))
            else {
                return false;
            };
            condition.kind() == "binary_expression"
                && matches!(operator, Some("==" | "<=" | ">="))
                && alike((left, *text), (right, *text))
        }
        ("assert_eq" | "debug_assert_eq", [x, y, ..]) => alike(*x, *y),
        _ => false,
    }
}

/// Whether the expressions `x` and `y`, each with the text it was parsed from, are written with the same tokens and
/// neither calls a fn or a macro, so that they are the same value whatever the code under test does.
fn alike((x, x_text): (Node, Text), (y, y_text): (Node, Text)) -> bool {
    !has_call(x, x_text) && !has_call(y, y_text) && tokens(x, x_text) == tokens(y, y_text)
}

/// The one expression in the parentheses of a macro argument parsed as [`macro_args`] wraps it; None when the
/// parentheses hold other than one.
fn wrapped_arg(tree: &Tree) -> Option<Node<'_>> {
    let function = named(tree.root_node()).into_iter().find(|n| n.kind() == "function_item")?;
    let body = named(function.child_by_field_name("body")?).into_iter().filter(|n| !n.is_extra()).collect::<Vec<_>>();
    let [statement] = body.as_slice() else { return None };
    let parens = statement.named_child(0).filter(|p| p.kind() == "parenthesized_expression")?;
    let inner: Vec<Node> = named(parens).into_iter().filter(|n| !n.is_extra()).collect();
    match inner.as_slice() {
        [expr] => Some(*expr),
        _ => None,
    }
}

/// The path of a macro call's `macro` field, `node`: the name its last segment gives.
fn macro_name(node: Node) -> Node {
    if node.kind() == "scoped_identifier" {
        node.child_by_field_name("name").unwrap_or(node)
    } else {
        node
    }
}

/// The patterns the parameters of `function`, a fn or a closure, bind their arguments to, in order; a `self`
/// parameter has none.
fn parameter_patterns<'t>(function: Node<'t>) -> Vec<Node<'t>> {
    let Some(params) = function.child_by_field_name("parameters") else { return vec![] };
    let closure = params.kind() == "closure_parameters";
    let pattern = |param: Node<'t>| match param.kind() {
        "parameter" => param.child_by_field_name("pattern"),
        // A closure's parameter without a type is its pattern.
        _ => closure.then_some(param),
    };
    named(params).into_iter().filter_map(pattern).collect()
}

/// The parts of the pattern of `arm`, a match arm, its guard left out.
fn arm_patterns(arm: Node) -> Vec<Node> {
    let Some(pattern) = arm.child_by_field_name("pattern") else { return vec![] };
    // A match_pattern: the pattern, then the guard as its `condition`.
    let guard = pattern.child_by_field_name("condition");
    named(pattern).into_iter().filter(|p| Some(*p) != guard).collect()
}

/// The identifiers `pattern` binds, in the order they are written: each identifier pattern in it but those that
/// start with an uppercase letter, which name a constant or a unit variant, such as `None`, rather than bind one.
fn pattern_names<'t>(pattern: Node<'t>, text: Text) -> Vec<Node<'t>> {
    let mut out = vec![];
    // Patterns still to read, the next one last.
    let mut pending = vec![pattern];
    while let Some(node) = pending.pop() {
        match node.kind() {
            "identifier" | "shorthand_field_identifier" => {
                if !unraw(text.of(node)).starts_with(char::is_uppercase) {
                    out.push(node);
                }
            }
            "scoped_identifier"
            | "scoped_type_identifier"
            | "generic_type"
            | "type_identifier"
            | "macro_invocation"
            | "range_pattern"
            | "const_block"
            | "field_identifier" => {}
            _ => pending.extend(sub_patterns(node).into_iter().rev()),
        }
    }
    out
}

/// The named children of `node`, a pattern, in order, but its `type`: the path of a tuple-struct or struct pattern,
/// which names a type, not a binding.
fn sub_patterns(node: Node) -> Vec<Node> {
    let mut out = vec![];
    let mut cursor = node.walk();
    if !cursor.goto_first_child() {
        return out;
    }
    loop {
        if cursor.node().is_named() && cursor.field_name() != Some("type") {
            out.push(cursor.node());
        }
        if !cursor.goto_next_sibling() {
            return out;
        }
    }
}

/// The first of `node`'s named children that is no comment, as what an `else` or a pair of parentheses holds.
pub fn first_held(node: Node) -> Option<Node> {
    named(node).into_iter().find(|child| !child.is_extra())
}

/// The attribute items right before the item `node`, in order: tree-sitter makes them its siblings.
pub fn preceding_attributes(node: Node) -> Vec<Node> {
    let mut out = vec![];
    let mut at = node.prev_sibling();
    while let Some(sibling) = at {
        match sibling.kind() {
            "attribute_item" => out.push(sibling),
            "line_comment" | "block_comment" => {}
            _ => break,
        }
        at = sibling.prev_sibling();
    }
    out.reverse();
    out
}

/// The items at the top of the file `root`, parsed from the whole file `text` whose line numbers `lines` gives, as
/// [`crate::read`] says, in the order they start.
pub fn top_items(root: Node, text: Text, lines: &Lines) -> Vec<model::Item> {
    let part_of_next = |n: &Node| matches!(n.kind(), "line_comment" | "block_comment" | "attribute_item");
    let items = named(root).into_iter().filter(|n| !part_of_next(n));
    items
        .map(|node| {
            let (attrs_line, _) = outer_attributes(node, text, lines);
            let code: Vec<&str> =
                preceding_attributes(node).into_iter().chain([node]).flat_map(|n| tokens(n, text)).collect();
            let preamble = match node.kind() {
                "use_declaration" | "extern_crate_declaration" => true,
                "mod_item" => node.child_by_field_name("body").is_none(),
                _ => false,
            };
            model::Item {
                lines: model::Lines {
                    first: attrs_line.unwrap_or(lines.line(text.start(node))),
                    last: lines.line(text.end(node).saturating_sub(1)),
                },
                digest: parse_tree::digest(&code.join(" ")),
                preamble,
            }
        })
        .collect()
}

/// The line of the first of the item `node`'s outer attributes, doc comments included, None when it has none; and
/// those attributes but the doc comments.
fn outer_attributes(node: Node, text: Text, lines: &Lines) -> (Option<u32>, Vec<Attr>) {
    let mut first = None;
    let mut at = node.prev_sibling();
    while let Some(sibling) = at {
        let doc = matches!(sibling.kind(), "line_comment" | "block_comment")
            && sibling.child_by_field_name("outer").is_some();
        match sibling.kind() {
            "attribute_item" => first = Some(sibling),
            "line_comment" | "block_comment" if doc => first = Some(sibling),
            "line_comment" | "block_comment" => {}
            _ => break,
        }
        at = sibling.prev_sibling();
    }
    let attrs = preceding_attributes(node).into_iter().filter_map(|item| attribute(item, text, lines)).collect();
    (first.map(|f| lines.line(text.start(f))), attrs)
}

/// The last segment of the attribute item `item`'s path, as `test` of `#[tokio::test]`; None for one the parser gives
/// no path.
pub fn attribute_name(item: Node, text: Text) -> Option<String> {
    let attribute = named(item).into_iter().find(|c| c.kind() == "attribute")?;
    path_segments(attribute.named_child(0)?, text).pop()
}

/// The attribute item `item`, an `attribute_item` or an `inner_attribute_item`, as an [`Attr`]; None for a `doc`
/// attribute or one the parser gives no path.
fn attribute(item: Node, text: Text, lines: &Lines) -> Option<Attr> {
    let attribute = named(item).into_iter().find(|c| c.kind() == "attribute")?;
    let path = path_segments(attribute.named_child(0)?, text).join("::");
    (path != "doc").then(|| Attr { path, text: text.of(item).into(), line: lines.line(text.start(item)) })
}

/// The attribute item `item` as the assertion [`Fn::expected_panic`] says, when it is a `#[should_panic]` naming the
/// message the panic must hold; None for any other attribute, a bare `#[should_panic]` included.
fn expected_panic(item: Node, text: Text, lines: &Lines) -> Option<Assertion> {
    let attribute = named(item).into_iter().find(|c| c.kind() == "attribute")?;
    if attribute.named_child(0).map(|p| text.of(p)) != Some("should_panic") {
        return None;
    }
    let message = match (attribute.child_by_field_name("value"), attribute.child_by_field_name("arguments")) {
        (Some(value), _) => Some(value),
        // `(` `expected` `=` message `)`, other arguments around it or none.
        (None, Some(arguments)) => {
            let tokens: Vec<Node> = children(arguments).into_iter().filter(|t| !t.is_extra()).collect();
            tokens.windows(3).find_map(|w| match w {
                [name, eq, message] if text.of(*name) == "expected" && text.of(*eq) == "=" => Some(*message),
                _ => None,
            })
        }
        (None, None) => None,
    }
    .filter(|m| matches!(m.kind(), "string_literal" | "raw_string_literal") && !is_empty_string(text.of(*m)))?;
    Some(Assertion {
        line: lines.line(text.start(item)),
        text: text.of(item).into(),
        shape: "should_panic(expected = $lit)".into(),
        literals: vec![text.of(message).into()],
        reads: vec![],
    })
}

/// Whether `literal`, a string literal as written, plain or raw, holds no character: `""`, `r""`, `r#""#`, or a plain
/// one whose every character is a backslash before a line's end or the whitespace after it, which Rust drops
/// ([the reference](https://doc.rust-lang.org/reference/tokens.html#string-literals)).
fn is_empty_string(literal: &str) -> bool {
    if let Some(raw) = literal.strip_prefix('r') {
        return raw.trim_matches('#') == "\"\"";
    }
    let Some(content) = literal.strip_prefix('"').and_then(|l| l.strip_suffix('"')) else { return false };
    let skipped = |part: &str| part.trim_start_matches([' ', '\t', '\n', '\r']).is_empty();
    let content = content.replace("\\\r\n", "\\\n");
    content.split("\\\n").enumerate().all(|(i, part)| part.is_empty() || (i > 0 && skipped(part)))
}

/// The segments of the path `node`, unraw, outermost first.
fn path_segments(node: Node, text: Text) -> Vec<String> {
    let mut out = vec![];
    let mut at = Some(node);
    while let Some(node) = at {
        if node.kind() == "scoped_identifier" {
            out.extend(node.child_by_field_name("name").map(|n| unraw(text.of(n)).to_string()));
            at = node.child_by_field_name("path");
        } else {
            out.push(unraw(text.of(node)).into());
            at = None;
        }
    }
    out.reverse();
    out
}

/// The syntax tree of the Rust source `source`; None where it is not UTF-8 or tree-sitter finds an error in it.
pub fn parse_whole(source: &[u8]) -> Option<Tree> {
    std::str::from_utf8(source).ok()?;
    let mut parser = Parser::new();
    parser.set_language(&tree_sitter_rust::LANGUAGE.into()).ok()?;
    parser.parse(source, None).filter(|tree| !tree.root_node().has_error())
}

/// Whether `body`, a file's or an inline module's, opens with `#![cfg(test)]`, making the whole of it test code.
pub fn opens_test_only(body: Node, text: Text) -> bool {
    named(body).into_iter().any(|n| n.kind() == "inner_attribute_item" && holds_only_under_test(n, text))
}

/// Whether the item `item` is compiled only under `cfg(test)` by what is written on it: a `cfg` before it that needs
/// `test`, or for an inline module one its body opens with. What holds it is not looked at, nor a `mod x;`'s file.
pub fn only_in_test_builds(item: Node, text: Text) -> bool {
    let body = item.child_by_field_name("body").filter(|_| item.kind() == "mod_item");
    preceding_attributes(item).into_iter().any(|a| holds_only_under_test(a, text))
        || body.is_some_and(|b| opens_test_only(b, text))
}

/// Whether the attribute item `item` is a `cfg` whose predicate holds only under `cfg(test)`: `test`, or an `all`
/// with such an argument.
pub fn holds_only_under_test(item: Node, text: Text) -> bool {
    let Some(attribute) = named(item).into_iter().find(|c| c.kind() == "attribute") else { return false };
    let path = attribute.named_child(0).map(|p| text.of(p));
    let arguments = attribute.child_by_field_name("arguments");
    match (path, arguments) {
        (Some("cfg"), Some(arguments)) => {
            let tokens: Vec<Node> = children(arguments).into_iter().filter(|t| !t.is_extra()).collect();
            // `(` predicate `)`
            match tokens.as_slice() {
                [_, inner @ .., _] => parse_meta(inner, text).is_some_and(|(needs, rest)| needs && rest.is_empty()),
                _ => false,
            }
        }
        _ => false,
    }
}

/// Reads one cfg predicate off the front of `tokens`, a token tree's tokens: whether it needs `test`, and the tokens
/// after it; None when they do not start with one, as syn's `Meta` reads it.
fn parse_meta<'n, 't>(tokens: &'n [Node<'t>], text: Text) -> Option<(bool, &'n [Node<'t>])> {
    let (name, rest) = tokens.split_first()?;
    if name.kind() != "identifier" {
        return None;
    }
    let name = text.of(*name);
    match rest.split_first() {
        Some((list, rest)) if list.kind() == "token_tree" => {
            if name != "all" {
                return Some((false, rest));
            }
            let inner: Vec<Node> = children(*list).into_iter().filter(|t| !t.is_extra()).collect();
            let mut args = inner.get(1..inner.len().saturating_sub(1)).unwrap_or_default();
            let mut needs = false;
            while !args.is_empty() {
                let (arg_needs, after) = parse_meta(args, text)?;
                needs |= arg_needs;
                args = match after.split_first() {
                    Some((comma, after)) if comma.kind() == "," => after,
                    None => after,
                    Some(_) => return None,
                };
            }
            Some((needs, rest))
        }
        Some((eq, rest)) if eq.kind() == "=" => {
            let (_, rest) = rest.split_first()?;
            Some((false, rest))
        }
        _ => Some((name == "test", rest)),
    }
}

/// The tokens of `node` as written, comments left out and each literal one token.
pub fn tokens<'t>(node: Node, text: Text<'t>) -> Vec<&'t str> {
    let mut out = vec![];
    let mut pending = vec![node];
    while let Some(node) = pending.pop() {
        if node.is_extra() && matches!(node.kind(), "line_comment" | "block_comment") {
            continue;
        }
        if node.child_count() == 0 || is_literal(node) {
            out.push(text.of(node));
            continue;
        }
        pending.extend(children(node).into_iter().rev());
    }
    out
}

/// `node`'s tokens, as [`tokens`] gives them, written with a space only between two that would otherwise run into
/// one word: `Workflow<'a>`, `fmt::Display`, `dyn Trait`.
fn compact_tokens(node: Node, text: Text) -> String {
    let word = |c: char| c.is_alphanumeric() || c == '_';
    let mut out = String::new();
    for token in tokens(node, text) {
        if out.chars().next_back().is_some_and(word) && token.chars().next().is_some_and(word) {
            out.push(' ');
        }
        out.push_str(token);
    }
    out
}

/// Appends the tokens of `node`, a token tree or an expression, to `tokens`, each literal in it, at any depth, as
/// `$lit`, and each literal's text to `literals`. `true` and `false` are words, as Rust's tokens have them, not
/// literals.
fn blank_literals(node: Node, text: Text, tokens: &mut Vec<String>, literals: &mut Vec<String>) {
    for token in children(node) {
        if token.is_extra() {
            continue;
        }
        if is_literal(token) && token.kind() != "boolean_literal" {
            literals.push(text.of(token).into());
            tokens.push("$lit".into());
        } else if token.child_count() == 0 || is_literal(token) {
            tokens.push(text.of(token).into());
        } else {
            blank_literals(token, text, tokens, literals);
        }
    }
}

/// The names the token tree `tree`, an assertion's arguments, reads, each once, in the order they are written: each
/// identifier at any depth but a field's or a method's, after a `.`. The last name of a path counts, so `super::N`
/// reads `N`; so do its other names, which name modules or types and no constant.
fn reads(tree: Node, text: Text) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    let mut after_dot = false;
    let mut pending = vec![tree];
    while let Some(node) = pending.pop() {
        if node.kind() == "token_tree" {
            pending.extend(children(node).into_iter().rev());
            continue;
        }
        let name = unraw(text.of(node));
        if node.kind() == "identifier" && !after_dot && !out.iter().any(|n| n == name) {
            out.push(name.into());
        }
        after_dot = node.kind() == ".";
    }
    out
}

/// Whether the expression `node` calls a fn or a macro, as [`Items::constants`] tells a call.
fn has_call(node: Node, text: Text) -> bool {
    let mut pending = vec![node];
    while let Some(node) = pending.pop() {
        match node.kind() {
            "macro_invocation" => return true,
            "call_expression" if !constructor(node, text) => return true,
            _ => {}
        }
        pending.extend(named(node));
    }
    false
}

/// Whether the call expression `node` calls a constructor, as [`Items::constants`] tells one: its callee is a path,
/// as `Some` or `Shape::Circle`, turbofish arguments or not, whose last name starts with a capital. A method's call is
/// none, whatever its receiver.
fn constructor(node: Node, text: Text) -> bool {
    let mut callee = node.child_by_field_name("function");
    if let Some(generic) = callee.filter(|c| c.kind() == "generic_function") {
        callee = generic.child_by_field_name("function");
    }
    let name = callee.and_then(|c| match c.kind() {
        "identifier" => Some(c),
        "scoped_identifier" => c.child_by_field_name("name"),
        _ => None,
    });
    name.is_some_and(|name| text.of(name).starts_with(|c: char| c.is_uppercase()))
}

fn is_literal(node: Node) -> bool {
    node.kind().ends_with("_literal")
}

/// `name` without the `r#` of a raw identifier.
pub fn unraw(name: &str) -> &str {
    name.strip_prefix("r#").unwrap_or(name)
}
