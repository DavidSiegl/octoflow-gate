//! A Rust test by the names cargo-nextest gives its runs: how the checks that run a changed test, or read its cases in a
//! report, tell them from other tests'.

use crate::junit::Case;

/// A Rust test in one Cargo target.
///
/// A macro, as rstest's, can run it once per parameter set, each a test named below its own name, as `adds::case_1`. A
/// module beside it can have its name too, and that module's tests are named the same way. The two are told apart by
/// the source: a name below the test's is a parameter set unless the tree holds a test of that name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RustTest {
    /// Its name: its path in the target, as `calc::tests::adds`, or that with the target's binary id before it, where
    /// the cases it is looked for in are named so.
    name: String,
    /// The names of the tree's other tests below its name, all of them of a module of its name; None when no macro may
    /// run it once per parameter set, so that nothing below its name is its own.
    others_below: Option<Vec<String>>,
}

impl RustTest {
    /// The test named `name`, `parametrized` as model::Test's, in a target whose tests by the source are `tests`,
    /// named as `name` is; those of other targets may be among them where the names tell the targets apart.
    pub fn new<'n>(name: String, parametrized: bool, tests: impl IntoIterator<Item = &'n String>) -> RustTest {
        let below = |other: &&String| is_below(other, &name);
        let others_below = parametrized.then(|| tests.into_iter().filter(below).cloned().collect());
        RustTest { name, others_below }
    }

    /// The nextest filter that runs it alone, in each of its parameter sets; its name must be its path in its target.
    pub fn filter(&self) -> String {
        let name = &self.name;
        let Some(others) = &self.others_below else { return format!("test(={name})") };
        let left_out: String = others.iter().map(|other| format!(" - test(={other}) - test(/^{other}::/)")).collect();
        format!("test(={name}) | (test(/^{name}::/){left_out})")
    }

    /// Those of `cases`, of a cargo-nextest report, that are its runs, a case's name being what `name_of` gives: the
    /// cases of its very name, or, when it has none, those of its parameter sets.
    pub fn cases<'c>(
        &self,
        cases: impl IntoIterator<Item = &'c Case> + Clone,
        name_of: impl Fn(&'c Case) -> &'c str,
    ) -> Vec<&'c Case> {
        let of_name: Vec<&Case> = cases.clone().into_iter().filter(|case| name_of(case) == self.name).collect();
        let Some(others) = self.others_below.as_ref().filter(|_| of_name.is_empty()) else { return of_name };
        let is_other = |case: &str| others.iter().any(|other| case == other || is_below(case, other));
        cases.into_iter().filter(|case| is_below(name_of(case), &self.name) && !is_other(name_of(case))).collect()
    }
}

/// Whether `name` goes on from `above` after `::`.
fn is_below(name: &str, above: &str) -> bool {
    name.strip_prefix(above).is_some_and(|rest| rest.starts_with("::"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::junit::{nextest_path, Outcome, Writer};

    fn test(name: &str, parametrized: bool, tests: &[&str]) -> RustTest {
        RustTest::new(name.into(), parametrized, &tests.iter().map(|t| t.to_string()).collect::<Vec<_>>())
    }

    #[test]
    fn a_test_s_cases_are_those_of_its_name_else_those_of_its_parameter_sets_and_never_a_module_s() {
        let names = [
            "c.t::adds::case_1",
            "c.t::adds::case_2",
            "c.t::adds::other",
            "c.t::adds::sets::case_1",
            "c.t::adds_more",
            "c.t::one",
            "c.t::one::case_1",
        ];
        let cases = names.map(|name| Case {
            name: name.into(),
            outcome: Outcome::Passed,
            detail: String::new(),
            time: None,
            writer: Writer::Unknown,
        });
        let of = |test: RustTest| -> Vec<&str> {
            test.cases(&cases, nextest_path).into_iter().map(|case| case.name.as_str()).collect()
        };
        let module = ["t::adds", "t::adds::other", "t::adds::sets", "t::adds_more"];
        assert_eq!(of(test("t::adds", true, &module)), ["c.t::adds::case_1", "c.t::adds::case_2"]);
        assert_eq!(of(test("t::adds", false, &module)), Vec::<&str>::new());
        assert_eq!(of(test("t::one", true, &[])), ["c.t::one"]);
        assert_eq!(of(test("t::none", true, &[])), Vec::<&str>::new());
    }

    #[test]
    fn the_filter_of_a_parametrized_test_leaves_out_the_tests_of_a_module_of_its_name() {
        assert_eq!(test("t::adds", false, &["t::adds::other"]).filter(), "test(=t::adds)");
        assert_eq!(test("t::adds", true, &["t::one"]).filter(), "test(=t::adds) | (test(/^t::adds::/))");
        assert_eq!(
            test("t::adds", true, &["t::adds::other"]).filter(),
            "test(=t::adds) | (test(/^t::adds::/) - test(=t::adds::other) - test(/^t::adds::other::/))"
        );
    }
}
