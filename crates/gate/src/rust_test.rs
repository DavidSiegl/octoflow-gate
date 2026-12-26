//! A Rust test by the names cargo-nextest gives its runs: how the checks that run a changed test, or read its cases in a
//! report, tell them from other tests'.

use std::collections::BTreeSet;

use crate::built_tests::{BesideModule, BuiltTests};

/// A Rust test in one Cargo target.
///
/// A macro, as rstest's, can run it once per parameter set, each a test named below its own name, as `adds::case_1`. A
/// module beside it can have its name too, and that module's tests are named the same way. The source tells the two
/// apart only in part, by the names of the tests it holds: it says neither which of them a build leaves out nor which a
/// macro makes. The tests of the build do ([`told_by_build`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RustTest {
    /// Its name: its path in the target, as `calc::tests::adds`, or that with the target's binary id before it, where
    /// the cases it is looked for in are named so.
    name: String,
    runs: Runs,
    /// Where it and a module of its name are written, when the source holds one, so that `runs` may take that module's
    /// tests for its own; else None.
    beside_module: Option<BesideModule>,
}

/// Which tests of its target are a [`RustTest`]'s runs.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Runs {
    /// The one of its name.
    Itself,
    /// The one of its name, or those below it, its parameter sets, but for these, the source's other tests below its
    /// name, all of them of a module of its name.
    Below { others: Vec<String> },
    /// Those of these names, which the build has.
    Built(BTreeSet<String>),
}

impl RustTest {
    /// The test named `name`, which a macro may run once per parameter set where `parametrized`, in a target whose
    /// tests by the source are `tests`, named as `name` is; those of other targets may be among them where the names
    /// tell the targets apart.
    pub fn new<'n>(name: String, parametrized: bool, tests: impl IntoIterator<Item = &'n String>) -> RustTest {
        let below = |other: &&String| is_below(other, &name);
        let runs = match parametrized {
            true => Runs::Below { others: tests.into_iter().filter(below).cloned().collect() },
            false => Runs::Itself,
        };
        RustTest { name, runs, beside_module: None }
    }

    /// The test, known to have a module of its name in the source, `places` saying where the two are written, so that
    /// [`told_by_build`] tells its runs by the build. Its name must be its path in its target.
    pub fn beside_module(self, places: BesideModule) -> RustTest {
        RustTest { beside_module: Some(places), ..self }
    }

    /// The nextest filter that runs it alone, in each of its parameter sets; its name must be its path in its target.
    pub fn filter(&self) -> String {
        let name = &self.name;
        match &self.runs {
            Runs::Itself => format!("test(={name})"),
            Runs::Below { others } => {
                let left_out: String =
                    others.iter().map(|other| format!(" - test(={other}) - test(/^{other}::/)")).collect();
                format!("test(={name}) | (test(/^{name}::/){left_out})")
            }
            Runs::Built(runs) if runs.is_empty() => "none()".to_string(),
            Runs::Built(runs) => runs.iter().map(|run| format!("test(={run})")).collect::<Vec<_>>().join(" | "),
        }
    }

    /// Those of `cases`, the cases of a cargo-nextest report or the tests of a build, that are its runs, a case's name
    /// being what `name_of` gives: by the source, the cases of its very name, or, when it has none, those of its
    /// parameter sets.
    pub fn cases<'c, C: Copy>(
        &self,
        cases: impl IntoIterator<Item = C> + Clone,
        name_of: impl Fn(C) -> &'c str,
    ) -> Vec<C> {
        let those = |is_run: &dyn Fn(&str) -> bool| -> Vec<C> {
            cases.clone().into_iter().filter(|&case| is_run(name_of(case))).collect()
        };
        if let Runs::Built(runs) = &self.runs {
            return those(&|case| runs.contains(case));
        }
        let of_name = those(&|case| case == self.name);
        let Runs::Below { others } = &self.runs else { return of_name };
        if !of_name.is_empty() {
            return of_name;
        }
        let is_other = |case: &str| others.iter().any(|other| case == other || is_below(case, other));
        those(&|case| is_below(case, &self.name) && !is_other(case))
    }
}

/// `tests`, tests of one target, in their order, the runs of each with a module of its name told by the target's build,
/// as `list` lists its tests; `list` is called only where there is such a test. The source's names tell them among the
/// built tests whose place does not say whose they are, and, when `list` errs, as they do every other test's.
pub fn told_by_build(tests: &[&RustTest], list: impl FnOnce() -> Result<BuiltTests, String>) -> Vec<RustTest> {
    let in_doubt = tests.iter().any(|t| t.beside_module.is_some());
    let built = in_doubt.then(list).and_then(Result::ok);
    let told = |t: &&RustTest| {
        let Some((built, places)) = built.as_ref().zip(t.beside_module.as_ref()) else { return (*t).clone() };
        let candidates = built.candidates(places);
        let paths: Vec<&str> = candidates.tests.iter().map(|test| test.path()).collect();
        let runs = if candidates.by_place { paths } else { t.cases(paths, |path| path) };
        RustTest { runs: Runs::Built(runs.into_iter().map(String::from).collect()), ..(*t).clone() }
    };
    tests.iter().map(told).collect()
}

/// Whether `name` goes on from `above` after `::`.
pub fn is_below(name: &str, above: &str) -> bool {
    name.strip_prefix(above).is_some_and(|rest| rest.starts_with("::"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::junit::{nextest_path, Case, Outcome, Writer};

    fn test(name: &str, parametrized: bool, tests: &[&str]) -> RustTest {
        RustTest::new(name.into(), parametrized, &tests.iter().map(|t| t.to_string()).collect::<Vec<_>>())
    }

    /// The test `name`, `runs` told to be its own by its target's build.
    fn built(name: &str, runs: &[&str]) -> RustTest {
        RustTest { runs: Runs::Built(runs.iter().map(|r| r.to_string()).collect()), ..test(name, true, &[]) }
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
            prefix: None,
        });
        let of = |test: RustTest| -> Vec<&str> {
            test.cases(&cases, nextest_path).into_iter().map(|case: &Case| case.name.as_str()).collect()
        };
        let module = ["t::adds", "t::adds::other", "t::adds::sets", "t::adds_more"];
        assert_eq!(of(test("t::adds", true, &module)), ["c.t::adds::case_1", "c.t::adds::case_2"]);
        assert_eq!(of(test("t::adds", false, &module)), Vec::<&str>::new());
        assert_eq!(of(test("t::one", true, &[])), ["c.t::one"]);
        assert_eq!(of(test("t::none", true, &[])), Vec::<&str>::new());
        let built = |runs: &[&str]| built("t::adds", runs);
        assert_eq!(of(built(&["t::adds::other"])), ["c.t::adds::other"]);
        assert_eq!(of(built(&[])), Vec::<&str>::new());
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

    #[test]
    fn the_filter_of_a_test_told_by_the_build_names_each_of_its_runs() {
        let built = |runs: &[&str]| built("adds", runs);
        assert_eq!(built(&["adds::case_1", "adds::case_2"]).filter(), "test(=adds::case_1) | test(=adds::case_2)");
        assert_eq!(built(&[]).filter(), "none()");
    }
}
