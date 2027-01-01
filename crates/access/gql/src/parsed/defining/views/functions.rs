//! Functions as statements declare them and drop them, and what calls one that is there.

use std::collections::BTreeSet;

use leaph_sql::schema::{CreateFunction, DropFunction, Signature};
use leaph_sql::{Param, Routine};

use super::{Unmade, known};
use crate::catalog::Catalog;
use crate::catalog::index::Phase;
use crate::catalog::name::{Name, Path};
use crate::catalog::table::column::preset::Filling;
use crate::catalog::table::domain::{Check, Domain};
use crate::catalog::table::undeclared::Caller;
use crate::catalog::table::view::routine::{Callee, Function};
use crate::catalog::table::view::{Instead, Virtual, taught, untaught as without};
use crate::catalog::table::{Rows, Undeclared};
use crate::parsed::defining::conditions::{again, meaning};
use crate::parsed::defining::{TableChange, dependents, missing, name, refused};
use crate::parsed::views::{calls, read, types};
use crate::parsed::{Parsed, Shape, Text, Unfit};

/// What `create` makes.
pub(in crate::parsed::defining) fn made(
    create: &CreateFunction,
    catalog: &Catalog,
) -> Result<TableChange, Unmade> {
    let routine = create.routine();
    let kinds = || routine.params().iter().map(Param::value_type);
    let callee = Callee::new(name(routine.name())?, kinds());
    let callee = callee.ok_or_else(|| refused("a function of values of these types"))?;
    let text = Text::sql(routine.query()).typed(kinds().cloned().map(Some));
    let parsed = Parsed::of(&text)?;
    if parsed.asks_beside(catalog) {
        return Err(refused("a function that asks the system beside its tables").into());
    }
    let query = read(&text).map_err(Unfit::from)?;
    let path = Path::default();
    let (mut named, mut called) = (types(&query, &path), calls(&query, &path, catalog));
    for default in routine.params().iter().filter_map(Param::default) {
        let default = read(&Text::sql(format!("SELECT {default}"))).map_err(Unfit::from)?;
        named.append(&mut types(&default, &path));
        called.append(&mut calls(&default, &path, catalog));
    }
    let query = Virtual::new(routine.query(), Vec::new(), known(&query, catalog)?);
    let query = query.typed(named).calling(called);
    let said = (create.volatility(), create.written());
    let function = Function::new(routine, said, query);
    let function = function.ok_or_else(|| refused("a function of values of these types"))?;
    let instead = super::instead(create.there());
    let is_new = catalog.functions().all(|(other, _)| *other != callee);
    let next = taught(catalog, (&callee, &function), instead)?;
    // One that takes the place of another may call itself by now.
    let _shape = calling(routine, &probe(&next, (&callee, &function))?)?;
    if is_new && shaken(catalog, &next, callee.name()).is_some() {
        let what = "a function that something which is there would call from then on";
        return Err(refused(what).into());
    }
    Ok(TableChange::Teach(callee, Box::new(function), instead))
}

/// What a function is called that is only there to be tried.
const PROBE: &str = "\u{1}";

/// `next` with `function` by a name that no other has: more than one may fit a call of
/// its own.
fn probe(next: &Catalog, (callee, function): (&Callee, &Function)) -> Result<Catalog, Unmade> {
    let callee = callee.recalled(name(PROBE)?);
    Ok(taught(next, (&callee, function), Instead::Goes)?)
}

/// What a call of `routine` comes to by `probe`.
fn calling(routine: &Routine, probe: &Catalog) -> Result<Shape, Unfit> {
    let kinds = routine.params().iter().map(Param::value_type);
    let given = (1..=routine.params().len()).map(|nth| format!("${nth}"));
    let given = given.collect::<Vec<_>>().join(", ");
    let text = Text::sql(format!("SELECT \"{PROBE}\"({given})"));
    Parsed::of(&text.typed(kinds.cloned().map(Some)))?.shape(probe)
}

/// What the one of `functions` at `place` is called in `catalog`, and what is to become
/// of it.
pub(in crate::parsed::defining) fn dropped(
    drop: &DropFunction,
    place: usize,
    catalog: &Catalog,
) -> Result<TableChange, Unmade> {
    let signature = drop.functions().get(place);
    let signature = signature.ok_or_else(|| refused("a change of nothing"))?;
    let otherwise = missing(drop.missing());
    Ok(match meant(signature, catalog)? {
        Ok(callee) => TableChange::Unteach(callee, dependents(drop.dependents()), otherwise),
        Err(why) => TableChange::Astray(why, otherwise),
    })
}

/// The function of `catalog` that `signature` says, or why there is none.
pub(in crate::parsed::defining) fn meant(
    signature: &Signature,
    catalog: &Catalog,
) -> Result<Result<Callee, Undeclared>, Unmade> {
    let name = name(signature.name())?;
    if let Some(takes) = signature.takes() {
        let callee = Callee::new(name, takes);
        return Ok(Ok(
            callee.ok_or_else(|| refused("a function of values of these types"))?
        ));
    }
    let mut all = catalog.functions().map(|(callee, _)| callee);
    let mut all = all.by_ref().filter(|callee| *callee.name() == name);
    Ok(match (all.next(), all.next()) {
        (Some(one), None) => Ok(one.clone()),
        (None, _) => Err(Undeclared::Uncallable(name)),
        (Some(_), Some(_)) => Err(Undeclared::Several(name)),
    })
}

/// The next catalog after `held`, without the function that `callee` tells from the others.
///
/// # Errors
///
/// [`Undeclared::NoFunction`], and [`Undeclared::Calling`] when something calls it that
/// knows what it does only for as long as that is there.
pub fn untaught(held: &Catalog, callee: &Callee) -> Result<Catalog, Undeclared> {
    let next = without(held, callee)?;
    match shaken(held, &next, callee.name()) {
        Some(caller) => Err(Undeclared::Calling(caller)),
        None => Ok(next),
    }
}

/// The first of what `held` has that calls a function called `name`, and means something
/// else by it in `next`, or nothing. Other functions do not count: what one says means
/// what it does whenever it is called.
pub(in crate::parsed::defining) fn shaken(
    held: &Catalog,
    next: &Catalog,
    name: &Name,
) -> Option<Caller> {
    let is_other = |means: &dyn Fn(&Catalog) -> Option<String>| {
        let before = means(held);
        before.is_none() || before != means(next)
    };
    let names = |written: &str| names(written, name, held);
    let mut queries = held.queries();
    let query = queries.find(|(_, query)| {
        query.calls().any(|called| called == name)
            && is_other(&|catalog| meaning(query.query(), catalog))
    });
    if let Some((query, _)) = query {
        return Some(Caller::Query(query.clone()));
    }
    let clause = |rows: Rows, clause: &_| {
        is_other(&|catalog| again(catalog, rows, clause).map(|now| format!("{now:?}")))
    };
    for (rows, table) in held.each_table() {
        let mut rules = table.conditions().iter();
        let rule = rules.find(|rule| names(rule.says().written()) && clause(rows, rule.says()));
        if let Some(rule) = rule {
            return Some(Caller::Rule(rows, rule.name().clone()));
        }
        for column in table.columns() {
            let of = (rows, column.property());
            match column.own_filling() {
                Some(Filling::Computed(says)) if names(says.written()) && clause(rows, says) => {
                    return Some(Caller::Column(of));
                }
                Some(Filling::Written(_, written))
                    if names(written)
                        && is_other(&|catalog| meaning(&format!("SELECT {written}"), catalog)) =>
                {
                    return Some(Caller::Default(of));
                }
                _ => {}
            }
        }
    }
    let index = held.each_index().find(|(_, index)| {
        let rows = Rows::under(index.carriers());
        let mut clauses = index.clauses();
        index.phase() < Phase::Leaving
            && clauses.any(|says| names(says.written()) && clause(rows, says))
    });
    if let Some((_, index)) = index {
        return Some(Caller::Index(index.name().clone()));
    }
    for (domain, of) in held.confined() {
        let mut rules = of.checks().iter();
        let rule = rules.find(|rule| {
            rule.calls().contains(name) && is_other(&|catalog| ruling(of, rule, catalog))
        });
        if let Some(rule) = rule {
            return Some(Caller::Rules(domain.clone(), rule.name().clone()));
        }
        if let Some(Filling::Written(_, written)) = of.filling()
            && names(written)
            && is_other(&|catalog| meaning(&format!("SELECT {written}"), catalog))
        {
            return Some(Caller::Domain(domain.clone()));
        }
    }
    None
}

/// What the `rule` of `domain` comes to by `catalog`, for a value of that.
fn ruling(domain: &Domain, rule: &Check, catalog: &Catalog) -> Option<String> {
    let probe = catalog.confine(&Name::new(PROBE).ok()?, &domain.alone(vec![rule.clone()]));
    meaning(&format!("SELECT CAST(NULL AS \"{PROBE}\")"), &probe.ok()?)
}

/// Whether what is `written` so calls a function of `catalog` that is called `name`.
fn names(written: &str, name: &Name, catalog: &Catalog) -> bool {
    called(written, catalog).contains(name)
}

/// What the functions of `catalog` are called that what is `written` so calls.
pub(in crate::parsed::defining) fn called(written: &str, catalog: &Catalog) -> BTreeSet<Name> {
    let parsed = read(&Text::sql(format!("SELECT {written}")));
    parsed.map_or_else(
        |_| BTreeSet::new(),
        |parsed| calls(&parsed, &Path::default(), catalog),
    )
}
