//! The names that code reaches by a module's path though the module defines them nowhere, followed from module to
//! module over a whole tree: what a front end's `re_exports` lists for the doc-names check.

use std::collections::{BTreeMap, BTreeSet};

/// A name by its parts, outermost first, as `["Report", "render"]` for a method within its module.
pub type NameParts = Vec<String>;

/// The names one module of a tree has, each by its parts within the module.
#[derive(Debug, Default)]
pub struct ModuleNames {
    /// Those of its definitions that other modules can take.
    pub defined: BTreeSet<NameParts>,
    /// Those it binds without defining them, as by an import.
    pub bound: BTreeSet<NameParts>,
    /// The first parts of the names no take brings into it, as an item of its own has that name whether or not others
    /// can take it.
    pub hiding: BTreeSet<String>,
}

/// A statement by which the module `into` takes names of the module `from`, as a glob import does; `M` is what the
/// front end tells modules apart by.
pub struct Take<'a, M> {
    /// The module it reads.
    pub from: M,
    /// The module it stands in.
    pub into: M,
    /// What each name of `from` is called in `into`.
    pub taken_as: TakenAs<'a>,
}

/// The name in the taking module of what the module read has by the name given, None where the statement leaves it
/// out. It never has more parts than the name given, nor a part from anywhere but that name and the statement.
pub type TakenAs<'a> = Box<dyn Fn(&[String]) -> Option<NameParts> + 'a>;

/// Adds to each module's [`ModuleNames::bound`] every name `takes` brings into it that it does not define or hide,
/// those the module read has only by a take of its own included; modules that take from each other get each other's. A
/// take from or into a module `modules` does not hold brings nothing.
pub fn follow_takes<M: Ord>(modules: &mut BTreeMap<M, ModuleNames>, takes: &[Take<M>]) {
    // Ends, as names only get added and, by TakenAs, only finitely many can be.
    let mut grew = true;
    while grew {
        grew = false;
        for Take { from, into, taken_as } in takes {
            let Some(source) = modules.get(from) else { continue };
            let brought: Vec<NameParts> =
                source.defined.iter().chain(&source.bound).filter_map(|name| taken_as(name)).collect();
            let Some(target) = modules.get_mut(into) else { continue };
            for name in brought {
                let hidden = name.first().is_some_and(|first| target.hiding.contains(first));
                grew |= !hidden && !target.defined.contains(&name) && target.bound.insert(name);
            }
        }
    }
}
