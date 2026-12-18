//! What an edit to the top-level pyproject.toml loosens in the settings of the tools that judge Python there: ruff's
//! and mypy's (docs/quality-gate.md, "Build configuration"). Keys, codes, globs and module patterns are compared as
//! written: none is resolved against another, so replacing `E` by `E501` in ruff's `select` reads as `E` dropped.

use toml::{Table, Value};

use super::missing;

/// The pyproject.toml `text` as a TOML table; None where it does not parse.
pub(super) fn parse(text: &str) -> Option<Table> {
    text.parse().ok()
}

/// Each way the pyproject.toml `head` has ruff or mypy judge more leniently than `base` does, as
/// [`super::Loosened::Listed`] words it: ruff's, then mypy's global settings, then mypy's overrides, module by module.
/// A table left out reads as empty, as does the whole file on the side a change adds or deletes it, so a list of codes
/// or globs left out reads as empty too, ruff's `select` included, while a mypy flag left out takes mypy's default.
/// A mypy flag is read as mypy reads it, under any of its spellings and from a boolean written as a string or a
/// number ([`flag_at`]); any other value of a type the tool would refuse reads as left out, as the tool then fails on
/// the file itself.
pub(super) fn loosened(base: &Table, head: &Table) -> Vec<String> {
    let mut out = ruff_loosened(base, head);
    let (base_mypy, head_mypy) = (Mypy::of(base), Mypy::of(head));
    out.extend(head_mypy.global_loosened(&base_mypy));
    out.extend(head_mypy.overrides_loosened(&base_mypy));
    out
}

/// Ruff's settings: codes dropped from the rules it selects, and codes ignored, per-file ignores and excluded globs
/// added. The keys that pick rules are read where ruff takes them from, `[tool.ruff.lint]` where it sets the key and
/// else `[tool.ruff]`, and named at the placement the working tree sets them in, else the base's; ruff applies the
/// excluded globs of both placements, so each placement's are compared on their own.
fn ruff_loosened(base: &Table, head: &Table) -> Vec<String> {
    let mut out = vec![];
    for key in ["select", "extend-select", "ignore", "extend-ignore", "per-file-ignores", "extend-per-file-ignores"] {
        let ((base_at, was), (head_at, now)) = (ruff_rule_key(base, key), ruff_rule_key(head, key));
        let at = if now.is_some() { head_at } else { base_at };
        match key {
            "select" | "extend-select" => {
                let (was, now) = (strings(was), strings(now));
                out.extend(missing(&was, &now).map(|code| format!("`{at}.{key}` drops `{code}`")));
            }
            "ignore" | "extend-ignore" => {
                let (was, now) = (strings(was), strings(now));
                out.extend(missing(&now, &was).map(|code| format!("`{at}.{key}` adds `{code}`")));
            }
            _ => {
                let Some(Value::Table(globs)) = now else { continue };
                for (glob, codes) in globs {
                    let (was, now) = (strings(was.and_then(|g| g.get(glob))), strings(Some(codes)));
                    out.extend(missing(&now, &was).map(|code| format!("`{at}.{key}.{glob}` adds `{code}`")));
                }
            }
        }
    }
    for at in ["tool.ruff", "tool.ruff.lint"] {
        let (was, now) = (table_at(base, at), table_at(head, at));
        for key in ["exclude", "extend-exclude"] {
            let (was, now) = (strings(was.get(key)), strings(now.get(key)));
            out.extend(missing(&now, &was).map(|glob| format!("`{at}.{key}` adds `{glob}`")));
        }
    }
    out
}

/// The placement ruff takes the rule-picking `key` from in `pyproject`, `tool.ruff.lint` where that sets it, ruff
/// then ignoring `[tool.ruff]`'s, and else `tool.ruff`, with its value; None where neither sets it.
fn ruff_rule_key<'a>(pyproject: &'a Table, key: &str) -> (&'static str, Option<&'a Value>) {
    match (table_at(pyproject, "tool.ruff.lint").get(key), table_at(pyproject, "tool.ruff").get(key)) {
        (Some(value), _) => ("tool.ruff.lint", Some(value)),
        (None, Some(value)) => ("tool.ruff", Some(value)),
        (None, None) => ("tool.ruff.lint", None),
    }
}

/// A boolean mypy setting the comparison follows. `--strict` sets exactly the flags whose `tight` value is not their
/// `default`, to that value.
struct Flag {
    name: &'static str,
    /// The value that judges more strictly.
    tight: bool,
    /// The value mypy takes where neither the file nor `strict` sets the flag.
    default: bool,
    /// Whether an override can set it: mypy drops a global-only flag from an override with a warning
    /// (`PER_MODULE_OPTIONS` in mypy's `options.py`).
    per_module: bool,
}

/// The flags mypy's `--strict` turns on, as of mypy 2.4 (its `strict_flag=True` options), each with the value
/// `--strict` gives it, which mypy's default is not: true for all but `implicit_reexport`.
const STRICT_FLAGS: [Flag; 13] = [
    Flag { name: "disallow_any_generics", tight: true, default: false, per_module: true },
    Flag { name: "disallow_subclassing_any", tight: true, default: false, per_module: true },
    Flag { name: "disallow_untyped_calls", tight: true, default: false, per_module: true },
    Flag { name: "disallow_untyped_defs", tight: true, default: false, per_module: true },
    Flag { name: "disallow_incomplete_defs", tight: true, default: false, per_module: true },
    Flag { name: "check_untyped_defs", tight: true, default: false, per_module: true },
    Flag { name: "disallow_untyped_decorators", tight: true, default: false, per_module: true },
    Flag { name: "warn_redundant_casts", tight: true, default: false, per_module: false },
    Flag { name: "warn_unused_ignores", tight: true, default: false, per_module: true },
    Flag { name: "warn_return_any", tight: true, default: false, per_module: true },
    Flag { name: "implicit_reexport", tight: false, default: true, per_module: true },
    Flag { name: "strict_equality", tight: true, default: false, per_module: true },
    Flag { name: "extra_checks", tight: true, default: false, per_module: true },
];

/// The flags outside `--strict` whose looser value is listed, globally and per module.
const OTHER_FLAGS: [Flag; 2] = [
    Flag { name: "ignore_missing_imports", tight: false, default: false, per_module: true },
    Flag { name: "ignore_errors", tight: false, default: false, per_module: true },
];

/// The mypy settings of one pyproject.toml: `[tool.mypy]` and its `[[tool.mypy.overrides]]`.
struct Mypy<'a> {
    /// `[tool.mypy]`, empty where the file has none.
    global: &'a Table,
    /// Each module pattern an override names, as written, with the settings of every override naming it, the later
    /// ones' keys taking precedence, in the order the patterns first appear.
    overrides: Vec<(String, Table)>,
}

impl<'a> Mypy<'a> {
    /// The mypy settings of the pyproject.toml `pyproject`, empty where it has no `[tool.mypy]`.
    fn of(pyproject: &'a Table) -> Mypy<'a> {
        let global = table_at(pyproject, "tool.mypy");
        let mut overrides: Vec<(String, Table)> = vec![];
        let entries = global.get("overrides").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
        for entry in entries.iter().filter_map(Value::as_table) {
            for module in strings(entry.get("module")) {
                let at = match overrides.iter().position(|(m, _)| *m == module) {
                    Some(at) => at,
                    None => {
                        overrides.push((module, Table::new()));
                        overrides.len() - 1
                    }
                };
                overrides[at].1.extend(entry.iter().map(|(k, v)| (k.clone(), v.clone())));
            }
        }
        Mypy { global, overrides }
    }

    /// Whether `[tool.mypy]` sets `strict` to true.
    fn strict(&self) -> bool {
        self.global.get("strict").and_then(boolean) == Some(true)
    }

    /// The value of `flag` mypy takes for a module no override names.
    fn global_value(&self, flag: &Flag) -> bool {
        let by_strict = (self.strict() && flag.tight != flag.default).then_some(flag.tight);
        flag_at(self.global, flag.name).map(|s| s.value).or(by_strict).unwrap_or(flag.default)
    }

    /// The settings of the overrides naming `module`; None where none does.
    fn override_of(&self, module: &str) -> Option<&Table> {
        self.overrides.iter().find(|(m, _)| m == module).map(|(_, t)| t)
    }

    /// The value of `flag` mypy takes for `module`: its overrides', where the flag is one they can set, else the
    /// global one.
    fn module_value(&self, module: &str, flag: &Flag) -> bool {
        let overridden = self.override_of(module).filter(|_| flag.per_module).and_then(|t| flag_at(t, flag.name));
        overridden.map(|s| s.value).unwrap_or_else(|| self.global_value(flag))
    }

    /// `[tool.mypy]`'s loosenings against `base`'s: `strict` turned off, a flag whose value judges less strictly,
    /// excluded globs and disabled error codes added. A flag whose value only `strict` gave it is left to `strict`'s
    /// own sentence, so turning `strict` off reads once.
    fn global_loosened(&self, base: &Mypy) -> Vec<String> {
        let mut out = vec![];
        let strict_off = base.strict() && !self.strict();
        if strict_off {
            let at = |m: &Mypy| m.global.get("strict").and_then(boolean).map(|v| Setting::direct("strict", v));
            out.push(flag_sentence("`tool.mypy", at(base), at(self)));
        }
        for flag in STRICT_FLAGS.iter().chain(&OTHER_FLAGS) {
            let (was, now) = (flag_at(base.global, flag.name), flag_at(self.global, flag.name));
            let only_strict = strict_off && was.is_none() && now.is_none();
            let looser = base.global_value(flag) == flag.tight && self.global_value(flag) != flag.tight;
            if looser && !only_strict {
                out.push(flag_sentence("`tool.mypy", was, now));
            }
        }
        for key in ["exclude", "disable_error_code"] {
            let (was, now) = (strings(base.global.get(key)), strings(self.global.get(key)));
            out.extend(missing(&now, &was).map(|s| format!("`tool.mypy.{key}` adds `{s}`")));
        }
        out
    }

    /// Each module's loosenings against `base`'s, for every module an override names on either side, by the value
    /// mypy takes for it: a flag whose value judges less strictly, or an error code disabled, where an override for
    /// the module sets it on either side. What only the global settings change is left to their own sentences.
    fn overrides_loosened(&self, base: &Mypy) -> Vec<String> {
        let mut out = vec![];
        let modules = self.overrides.iter().chain(&base.overrides).map(|(m, _)| m.as_str());
        let mut seen: Vec<&str> = vec![];
        for module in modules {
            if seen.contains(&module) {
                continue;
            }
            seen.push(module);
            let (was, now) = (base.override_of(module), self.override_of(module));
            let named = format!("`tool.mypy.overrides` for `{module}`");
            let flags = STRICT_FLAGS.iter().chain(&OTHER_FLAGS).filter(|f| f.per_module);
            for flag in flags {
                let (was, now) = (was.and_then(|t| flag_at(t, flag.name)), now.and_then(|t| flag_at(t, flag.name)));
                let looser =
                    base.module_value(module, flag) == flag.tight && self.module_value(module, flag) != flag.tight;
                if !looser {
                    continue;
                }
                match (was, now) {
                    (_, Some(now)) => out.push(format!("{named} sets `{}` to {}", now.key, now.written)),
                    (Some(was), None) => out.push(format!("{named} drops `{}`", was.key)),
                    (None, None) => {}
                }
            }
            let disabled = |t: Option<&Table>| strings(t.and_then(|t| t.get("disable_error_code")));
            let mut had = disabled(was);
            had.extend(strings(base.global.get("disable_error_code")));
            had.extend(strings(self.global.get("disable_error_code")));
            let now = disabled(now);
            out.extend(missing(&now, &had).map(|code| format!("{named} adds `{code}` to `disable_error_code`")));
        }
        out
    }
}

/// A mypy flag as one table sets it.
struct Setting {
    /// The key it is written under: the flag's name, or a spelling mypy reads as its inverse, as
    /// `allow_untyped_defs` for `disallow_untyped_defs` or `no_implicit_reexport` for `implicit_reexport`.
    key: String,
    /// The boolean the key is set to, as mypy converts what is written.
    written: bool,
    /// The flag's value that sets, `written` inverted where `key` is an inverse spelling.
    value: bool,
}

impl Setting {
    /// The flag `key` set to `value` under its own name.
    fn direct(key: &str, value: bool) -> Setting {
        Setting { key: key.into(), written: value, value }
    }
}

/// The sentence saying a flag in the table whose quoted key `at` opens, as "`tool.mypy", went from `was` to `now`,
/// None standing for left out, each named by the key it is written under.
fn flag_sentence(at: &str, was: Option<Setting>, now: Option<Setting>) -> String {
    match (was, now) {
        (Some(was), None) => format!("{at}.{}` is removed", was.key),
        (Some(was), Some(now)) if was.key == now.key => {
            format!("{at}.{}` is set from {} to {}", now.key, was.written, now.written)
        }
        (_, Some(now)) => format!("{at}.{}` is set to {}", now.key, now.written),
        (None, None) => unreachable!("a flag left out on both sides has the same value on both"),
    }
}

/// The table at the dotted `path` in `top`, as "tool.ruff.lint"; an empty one where any part is missing or no table.
fn table_at<'a>(top: &'a Table, path: &str) -> &'a Table {
    static EMPTY: std::sync::OnceLock<Table> = std::sync::OnceLock::new();
    let mut at = top;
    for key in path.split('.') {
        match at.get(key) {
            Some(Value::Table(t)) => at = t,
            _ => return EMPTY.get_or_init(Table::new),
        }
    }
    at
}

/// How `table` sets the mypy flag `name`, read as mypy's config parser does (`parse_section` in its
/// `config_parser.py`): under the name itself, as `no_<name>`, or for a `disallow_` flag as `allow_<rest>`, the last
/// two inverted, the key written last winning where several are; None where none is written or its value is no
/// boolean mypy takes.
fn flag_at(table: &Table, name: &str) -> Option<Setting> {
    let allow = name.strip_prefix("dis").filter(|n| n.starts_with("allow_"));
    let mut out = None;
    for (key, value) in table {
        let inverted = if key == name {
            false
        } else if key.strip_prefix("no_") == Some(name) || Some(key.as_str()) == allow {
            true
        } else {
            continue;
        };
        if let Some(written) = boolean(value) {
            out = Some(Setting { key: key.clone(), written, value: written != inverted });
        }
    }
    out
}

/// The boolean mypy reads `value` as (`convert_to_boolean` in its `config_parser.py`): a boolean, or a string or
/// integer whose text is one of configparser's boolean words, as `"yes"`, `"off"` or 1, in any case; None for any
/// other value, a float included (mypy reads 1.0 as "1.0"), which mypy reports and skips.
fn boolean(value: &Value) -> Option<bool> {
    let text = match value {
        Value::Boolean(b) => return Some(*b),
        Value::String(s) => s.to_lowercase(),
        Value::Integer(i) => i.to_string(),
        _ => return None,
    };
    match text.as_str() {
        "1" | "yes" | "true" | "on" => Some(true),
        "0" | "no" | "false" | "off" => Some(false),
        _ => None,
    }
}

/// The strings `value` lists, a lone string standing for itself, as mypy's `exclude` and an override's `module` may
/// be written; none where it is missing or another type, and other items of a list left out.
fn strings(value: Option<&Value>) -> Vec<String> {
    match value {
        Some(Value::String(s)) => vec![s.clone()],
        Some(Value::Array(items)) => items.iter().filter_map(Value::as_str).map(String::from).collect(),
        _ => vec![],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What an edit of pyproject.toml from `base` to `head` loosens.
    fn listed(base: &str, head: &str) -> Vec<String> {
        let read = |text: &str| parse(text).unwrap_or_else(|| panic!("{text:?} does not parse"));
        loosened(&read(base), &read(head))
    }

    #[test]
    fn each_ruff_loosening_is_listed_at_both_placements() {
        for at in ["tool.ruff", "tool.ruff.lint"] {
            let base = format!(
                "[{at}]\nselect = [\"E\", \"F\", \"S\"]\nextend-select = [\"B\", \"UP\"]\nignore = [\"E501\"]\n\
                 extend-ignore = []\nexclude = [\"build\"]\nextend-exclude = []\n\
                 [{at}.per-file-ignores]\n\"tests/**\" = [\"S101\"]\n"
            );
            let head = format!(
                "[{at}]\nselect = [\"E\", \"F\"]\nextend-select = [\"B\"]\nignore = [\"E501\", \"F401\"]\n\
                 extend-ignore = [\"E731\"]\nexclude = [\"build\", \"src/legacy\"]\nextend-exclude = [\"gen\"]\n\
                 [{at}.per-file-ignores]\n\"tests/**\" = [\"S101\", \"ANN\"]\n\"scripts/*\" = [\"T201\"]\n\
                 [{at}.extend-per-file-ignores]\n\"bin/*\" = [\"E402\"]\n"
            );
            assert_eq!(
                listed(&base, &head),
                [
                    format!("`{at}.select` drops `S`"),
                    format!("`{at}.extend-select` drops `UP`"),
                    format!("`{at}.ignore` adds `F401`"),
                    format!("`{at}.extend-ignore` adds `E731`"),
                    format!("`{at}.per-file-ignores.tests/**` adds `ANN`"),
                    format!("`{at}.per-file-ignores.scripts/*` adds `T201`"),
                    format!("`{at}.extend-per-file-ignores.bin/*` adds `E402`"),
                    format!("`{at}.exclude` adds `src/legacy`"),
                    format!("`{at}.extend-exclude` adds `gen`"),
                ],
                "{at}"
            );
            assert!(listed(&head, &base).is_empty(), "{at} tightened");
        }
    }

    #[test]
    fn ruff_codes_are_compared_as_written() {
        let base = "[tool.ruff.lint]\nselect = [\"E\"]\nignore = [\"E5\"]\n";
        let head = "[tool.ruff.lint]\nselect = [\"E501\"]\nignore = [\"E501\"]\n";
        assert_eq!(listed(base, head), ["`tool.ruff.lint.select` drops `E`", "`tool.ruff.lint.ignore` adds `E501`"]);
    }

    #[test]
    fn mypy_strict_turned_off_is_listed_once() {
        let base = "[tool.mypy]\nstrict = true\n";
        assert_eq!(listed(base, "[tool.mypy]\nstrict = false\n"), ["`tool.mypy.strict` is set from true to false"]);
        assert_eq!(listed(base, "[tool.mypy]\n"), ["`tool.mypy.strict` is removed"]);
        assert_eq!(listed(base, ""), ["`tool.mypy.strict` is removed"]);
        // A flag strict gave its value to, written out as the strict file loses strict, judges as before.
        assert!(listed(base, "[tool.mypy]\ndisallow_untyped_defs = true\n")
            .iter()
            .all(|s| !s.contains("disallow_untyped_defs")));
    }

    #[test]
    fn each_strict_flag_moved_away_from_its_strict_value_is_listed() {
        for flag in &STRICT_FLAGS {
            let (tight, loose) = (flag.tight, !flag.tight);
            let base = format!("[tool.mypy]\n{} = {tight}\n", flag.name);
            let key = format!("`tool.mypy.{}`", flag.name);
            assert_eq!(
                listed(&base, &format!("[tool.mypy]\n{} = {loose}\n", flag.name)),
                [format!("{key} is set from {tight} to {loose}")]
            );
            assert_eq!(listed(&base, "[tool.mypy]\n"), [format!("{key} is removed")]);
            // Under strict, writing the loose value out loosens too.
            let under_strict = format!("[tool.mypy]\nstrict = true\n{} = {loose}\n", flag.name);
            assert_eq!(listed("[tool.mypy]\nstrict = true\n", &under_strict), [format!("{key} is set to {loose}")]);
            assert!(listed(&format!("[tool.mypy]\n{} = {loose}\n", flag.name), &base).is_empty(), "{key} tightened");
        }
    }

    #[test]
    fn implicit_reexport_loosens_from_false_to_true() {
        let base = "[tool.mypy]\nimplicit_reexport = false\n";
        assert_eq!(
            listed(base, "[tool.mypy]\nimplicit_reexport = true\n"),
            ["`tool.mypy.implicit_reexport` is set from false to true"]
        );
        assert!(listed("[tool.mypy]\nimplicit_reexport = true\n", base).is_empty());
    }

    #[test]
    fn mypy_imports_ignored_excludes_and_error_codes_added_are_listed() {
        let base = "[tool.mypy]\nexclude = \"^build/\"\ndisable_error_code = [\"misc\"]\n";
        let head = "[tool.mypy]\nignore_missing_imports = true\nexclude = [\"^build/\", \"^legacy/\"]\n\
                    disable_error_code = [\"misc\", \"union-attr\"]\n";
        assert_eq!(
            listed(base, head),
            [
                "`tool.mypy.ignore_missing_imports` is set to true",
                "`tool.mypy.exclude` adds `^legacy/`",
                "`tool.mypy.disable_error_code` adds `union-attr`",
            ]
        );
        assert!(listed(head, base).is_empty());
    }

    #[test]
    fn a_new_override_under_global_strict_is_listed_per_module() {
        let base = "[tool.mypy]\nstrict = true\n";
        let head = "[tool.mypy]\nstrict = true\n\
                    [[tool.mypy.overrides]]\nmodule = [\"legacy.*\", \"vendor\"]\ndisallow_untyped_defs = false\n\
                    ignore_errors = true\n";
        assert_eq!(
            listed(base, head),
            [
                "`tool.mypy.overrides` for `legacy.*` sets `disallow_untyped_defs` to false",
                "`tool.mypy.overrides` for `legacy.*` sets `ignore_errors` to true",
                "`tool.mypy.overrides` for `vendor` sets `disallow_untyped_defs` to false",
                "`tool.mypy.overrides` for `vendor` sets `ignore_errors` to true",
            ]
        );
        assert!(listed(head, base).is_empty());
        // Without strict, false is mypy's default: the override loosens nothing but ignore_errors.
        let lax = "[[tool.mypy.overrides]]\nmodule = \"m\"\ndisallow_untyped_defs = false\n";
        assert!(listed("", lax).is_empty());
    }

    #[test]
    fn a_changed_override_is_listed_by_what_it_loosens() {
        let base = "[tool.mypy]\ndisable_error_code = [\"misc\"]\n\
                    [[tool.mypy.overrides]]\nmodule = \"app.*\"\ndisallow_untyped_defs = true\nwarn_return_any = true\n\
                    disable_error_code = [\"attr-defined\"]\n";
        let head = "[tool.mypy]\ndisable_error_code = [\"misc\"]\n\
                    [[tool.mypy.overrides]]\nmodule = \"app.*\"\nwarn_return_any = true\n\
                    ignore_missing_imports = true\ndisable_error_code = [\"attr-defined\", \"misc\", \"override\"]\n";
        assert_eq!(
            listed(base, head),
            [
                "`tool.mypy.overrides` for `app.*` drops `disallow_untyped_defs`",
                "`tool.mypy.overrides` for `app.*` sets `ignore_missing_imports` to true",
                "`tool.mypy.overrides` for `app.*` adds `override` to `disable_error_code`",
            ]
        );
        assert!(listed(head, base).is_empty());
    }

    #[test]
    fn a_global_ignore_errors_turned_on_is_listed() {
        assert_eq!(listed("", "[tool.mypy]\nignore_errors = true\n"), ["`tool.mypy.ignore_errors` is set to true"]);
        assert_eq!(
            listed("[tool.mypy]\nignore_errors = false\n", "[tool.mypy]\nignore_errors = \"yes\"\n"),
            ["`tool.mypy.ignore_errors` is set from false to true"]
        );
        assert!(listed("[tool.mypy]\nignore_errors = true\n", "").is_empty());
        // Turned on globally, it is not listed again for a module an override names.
        let head =
            "[tool.mypy]\nignore_errors = true\n[[tool.mypy.overrides]]\nmodule = \"m\"\nwarn_return_any = true\n";
        assert_eq!(listed("", head), ["`tool.mypy.ignore_errors` is set to true"]);
    }

    #[test]
    fn a_global_loosening_is_not_repeated_per_module() {
        let base =
            "[tool.mypy]\nstrict = true\n[[tool.mypy.overrides]]\nmodule = \"m\"\nignore_missing_imports = true\n";
        let head = "[tool.mypy]\n[[tool.mypy.overrides]]\nmodule = \"m\"\nignore_missing_imports = true\n";
        assert_eq!(listed(base, head), ["`tool.mypy.strict` is removed"]);
    }

    #[test]
    fn edits_to_other_keys_list_nothing() {
        let base = "[project]\nname = \"a\"\n[tool.ruff]\nline-length = 100\ntarget-version = \"py311\"\n\
                    [tool.mypy]\npython_version = \"3.11\"\nfollow_imports = \"normal\"\n\
                    [tool.black]\nline-length = 100\n";
        let head = "[project]\nname = \"b\"\n[tool.ruff]\nline-length = 120\ntarget-version = \"py312\"\n\
                    [tool.mypy]\npython_version = \"3.12\"\nfollow_imports = \"skip\"\n";
        assert!(listed(base, head).is_empty());
    }

    #[test]
    fn a_value_of_a_type_the_tool_refuses_reads_as_left_out() {
        assert!(listed("[tool.ruff]\nignore = \"E501\"\n", "[tool.ruff]\nignore = 3\n").is_empty());
        assert!(listed("[tool.mypy]\nstrict = 1.0\n", "[tool.mypy]\n").is_empty());
        assert!(listed("[tool.mypy]\nstrict = \"maybe\"\n", "[tool.mypy]\n").is_empty());
        assert!(listed("[tool.mypy]\nstrict = [true]\n", "[tool.mypy]\n").is_empty());
    }

    #[test]
    fn mypy_reads_booleans_written_as_strings_or_integers() {
        assert_eq!(listed("[tool.mypy]\nstrict = \"True\"\n", "[tool.mypy]\n"), ["`tool.mypy.strict` is removed"]);
        assert!(listed("[tool.mypy]\nstrict = true\n", "[tool.mypy]\nstrict = \"yes\"\n").is_empty());
        assert!(listed("[tool.mypy]\nstrict = \"on\"\n", "[tool.mypy]\nstrict = 1\n").is_empty());
        assert_eq!(
            listed("[tool.mypy]\ndisallow_untyped_defs = \"yes\"\n", "[tool.mypy]\ndisallow_untyped_defs = 0\n"),
            ["`tool.mypy.disallow_untyped_defs` is set from true to false"]
        );
    }

    #[test]
    fn mypy_reads_a_flag_under_its_inverse_spellings() {
        let strict = "[tool.mypy]\nstrict = true\n";
        assert_eq!(
            listed(strict, &format!("{strict}allow_untyped_defs = true\n")),
            ["`tool.mypy.allow_untyped_defs` is set to true"]
        );
        assert_eq!(
            listed(strict, &format!("{strict}no_warn_return_any = true\n")),
            ["`tool.mypy.no_warn_return_any` is set to true"]
        );
        assert_eq!(
            listed("[tool.mypy]\nno_implicit_reexport = true\n", "[tool.mypy]\n"),
            ["`tool.mypy.no_implicit_reexport` is removed"]
        );
        assert!(
            listed("[tool.mypy]\nno_implicit_reexport = true\n", "[tool.mypy]\nimplicit_reexport = false\n").is_empty()
        );
        let head = format!("{strict}[[tool.mypy.overrides]]\nmodule = \"m\"\nallow_untyped_calls = true\n");
        assert_eq!(listed(strict, &head), ["`tool.mypy.overrides` for `m` sets `allow_untyped_calls` to true"]);
        assert!(listed(strict, &format!("{strict}allow_untyped_defs = false\n")).is_empty());
    }

    #[test]
    fn warn_unused_configs_is_no_strict_flag() {
        let strict = "[tool.mypy]\nstrict = true\n";
        assert!(listed(strict, &format!("{strict}warn_unused_configs = false\n")).is_empty());
    }

    #[test]
    fn a_global_only_flag_in_an_override_is_not_read() {
        let strict = "[tool.mypy]\nstrict = true\n";
        let head = format!("{strict}[[tool.mypy.overrides]]\nmodule = \"m\"\nwarn_redundant_casts = false\n");
        assert!(listed(strict, &head).is_empty());
    }

    #[test]
    fn ruff_reads_the_keys_that_pick_rules_where_ruff_takes_them_from() {
        let top = "[tool.ruff]\nselect = [\"E\", \"F\", \"S\"]\nignore = [\"E501\"]\n\
                   [tool.ruff.per-file-ignores]\n\"tests/**\" = [\"S101\"]\n";
        // [tool.ruff.lint] replaces each key [tool.ruff] sets.
        let narrowed = format!(
            "{top}[tool.ruff.lint]\nselect = [\"E\"]\nignore = [\"E501\", \"E731\"]\n\
             [tool.ruff.lint.per-file-ignores]\n\"tests/**\" = [\"S101\", \"ANN\"]\n"
        );
        assert_eq!(
            listed(top, &narrowed),
            [
                "`tool.ruff.lint.select` drops `F`",
                "`tool.ruff.lint.select` drops `S`",
                "`tool.ruff.lint.ignore` adds `E731`",
                "`tool.ruff.lint.per-file-ignores.tests/**` adds `ANN`",
            ]
        );
        // Moving the keys to [tool.ruff.lint] unchanged keeps ruff's rules.
        let moved = "[tool.ruff.lint]\nselect = [\"E\", \"F\", \"S\"]\nignore = [\"E501\"]\n\
                     [tool.ruff.lint.per-file-ignores]\n\"tests/**\" = [\"S101\"]\n";
        assert!(listed(top, moved).is_empty());
        assert!(listed(moved, top).is_empty());
        // Dropping the lint key hands the rules back to [tool.ruff]'s.
        let wider = "[tool.ruff]\nselect = [\"E\"]\n[tool.ruff.lint]\nselect = [\"E\", \"F\"]\n";
        assert_eq!(listed(wider, "[tool.ruff]\nselect = [\"E\"]\n"), ["`tool.ruff.select` drops `F`"]);
        // Excluded globs apply from both placements.
        let excluded = "[tool.ruff]\nexclude = [\"a\"]\n[tool.ruff.lint]\nexclude = [\"a\"]\n";
        assert_eq!(listed("[tool.ruff]\nexclude = [\"a\"]\n", excluded), ["`tool.ruff.lint.exclude` adds `a`"]);
    }
}
