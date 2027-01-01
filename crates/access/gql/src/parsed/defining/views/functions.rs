//! Functions as statements declare them and drop them, and what calls one that is there.

use std::collections::{BTreeMap, BTreeSet};

use leaph_sql::schema::{CreateFunction, DropFunction, Signature, Volatility};
use leaph_sql::{Language, Param, Parsed as Read, Routine, Row};

use super::{Unmade, known, properties};
use crate::catalog::Catalog;
use crate::catalog::index::Phase;
use crate::catalog::name::{Name, Path};
use crate::catalog::source::{Callee, Clause};
use crate::catalog::table::constraint::trigger;
use crate::catalog::table::domain::{Check, Domain};
use crate::catalog::table::preset::Filling;
use crate::catalog::table::undeclared::Caller;
use crate::catalog::table::view::routine::Function;
use crate::catalog::table::view::{Instead, Regard, Virtual, taught, untaught as without};
use crate::catalog::table::{Rows, Table, Undeclared};
use crate::parsed::defining::conditions::{again, meaning};
use crate::parsed::defining::{TableChange, dependents, missing, name, refused};
use crate::parsed::views::{calls, read, reading, types};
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
    let said = (create.volatility(), create.written());
    // What one of triggers does is for each of those to say, by the table that it is of.
    let is_called = *routine.returns().row() != Row::Trigger;
    let virtually = if is_called {
        asking((&callee, routine), said, catalog)?
    } else {
        Virtual::new(routine.query(), Vec::new(), BTreeMap::new())
    };
    let function = Function::new(routine, said, virtually);
    let function = function.ok_or_else(|| refused("a function of values of these types"))?;
    let instead = super::instead(create.there());
    let is_new = catalog.functions().all(|(other, _)| *other != callee);
    let next = taught(catalog, (&callee, &function), instead)?;
    if is_called {
        // One that takes the place of another may call itself by now.
        let _shape = calling(routine, &probe(&next, (&callee, &function))?)?;
    }
    if is_new && shaken(catalog, &next, callee.name()).is_some() {
        let what = "a function that something which is there would call from then on";
        return Err(refused(what).into());
    }
    Ok(TableChange::Teach(callee, Box::new(function), instead))
}

/// What `routine`, which `callee` is to tell from the others of `catalog`, asks.
fn asking(
    (callee, routine): (&Callee, &Routine),
    said: (Volatility, &str),
    catalog: &Catalog,
) -> Result<Virtual, Unmade> {
    let query = reads((callee, routine), said, catalog)?;
    let path = Path::default();
    let (mut of, mut needs) = (types(&query, &path), calls(&query, &path, catalog));
    for default in routine.params().iter().filter_map(Param::default) {
        let default = read(&Text::sql(format!("SELECT {default}"))).map_err(Unfit::from)?;
        of.append(&mut types(&default, &path));
        needs.append(&mut calls(&default, &path, catalog));
    }
    let mut known = known(&query, catalog)?;
    if let Row::Table(table) = routine.returns().row() {
        // Whoever is not to see all that it gives is not told of it.
        let table = name(table)?;
        let rows = catalog.rows_called(&table);
        let rows = rows.and_then(|rows| catalog.table(rows));
        let rows = rows.ok_or_else(|| Undeclared::Missing(table.clone()))?;
        let columns = properties(rows, catalog).map(|column| (column, Regard::Read));
        let _before = known.insert(table, columns.collect());
    }
    let virtually = Virtual::new(routine.query(), Vec::new(), known);
    Ok(virtually.typed(of).calling(needs))
}

/// What `routine`, which `callee` is to tell from the others of `catalog`, says it does.
fn reads(
    (callee, routine): (&Callee, &Routine),
    said: (Volatility, &str),
    catalog: &Catalog,
) -> Result<Read, Unmade> {
    let (read, asks_beside) = match routine.language() {
        Language::Sql => {
            let kinds = routine.params().iter().map(Param::value_type);
            let text = Text::sql(routine.query()).typed(kinds.cloned().map(Some));
            let asks_beside = Parsed::of(&text)?.asks_beside(catalog);
            (read(&text), asks_beside)
        }
        // Steps are no query by themselves, and a call of them is one.
        Language::Plpgsql => {
            let text = call(routine);
            let steps = Virtual::new(routine.query(), Vec::new(), BTreeMap::new());
            let function = Function::new(routine, said, steps);
            let function =
                function.ok_or_else(|| refused("a function of values of these types"))?;
            let probe = probe(catalog, (callee, &function))?;
            let asks_beside = Parsed::of(&text)?.asks_beside(&probe);
            let own = name(PROBE)?;
            let mut own = probe.routines(&own).map(|(_, one)| one);
            (reading(&text, own.next().as_ref()), asks_beside)
        }
    };
    if asks_beside {
        return Err(refused("a function that asks the system beside its tables").into());
    }
    Ok(read.map_err(Unfit::from)?)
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
    Parsed::of(&call(routine))?.shape(probe)
}

/// What calls `routine` where it is only there to be tried.
fn call(routine: &Routine) -> Text {
    let kinds = routine.params().iter().map(Param::value_type);
    let given = (1..=routine.params().len()).map(|nth| format!("${nth}"));
    let given = given.collect::<Vec<_>>().join(", ");
    let call = format!("\"{PROBE}\"({given})");
    let gives_rows = routine.returns().value_type().is_none();
    let text = Text::sql(if gives_rows {
        format!("SELECT * FROM {call}")
    } else {
        format!("SELECT {call}")
    });
    text.typed(kinds.cloned().map(Some))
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
    let needs = shaken(held, &next, callee.name());
    needs.map_or(Ok(next), |by| Err(Undeclared::Calling(by)))
}

/// The first of what `held` has that calls a function called `name`, and means something
/// else by it in `next`, or nothing. Other functions do not count: what one says means
/// what it does whenever it is called.
pub(in crate::parsed::defining) fn shaken(
    held: &Catalog,
    next: &Catalog,
    name: &Name,
) -> Option<Caller> {
    let change = Change { held, next, name };
    let mut queries = held.queries();
    let query = queries.find(|(_, query)| {
        query.calls().any(|called| called == name)
            && change.is_felt(|catalog| meaning(query.query(), catalog))
    });
    let query = query.map(|(query, _)| Caller::Query(query.clone()));
    let index = || {
        let index = held.each_index().find(|(_, index)| {
            let rows = Rows::under(index.carriers());
            let mut clauses = index.clauses();
            index.phase() < Phase::Leaving && clauses.any(|says| change.is_in(rows, says))
        });
        index.map(|(_, index)| Caller::Index(index.name().clone()))
    };
    let table = || held.each_table().find_map(|of| change.of_table(of));
    let domain = || held.confined().find_map(|of| change.of_domain(of));
    let trigger = || {
        let calls = |catalog: &Catalog| {
            let mut routines = catalog.routines(name).map(|(_, routine)| routine);
            routines.any(|routine| *routine.returns().row() == Row::Trigger)
        };
        let (rows, trigger) = trigger::calling(held, name).filter(|_| !calls(next))?;
        Some(Caller::Trigger(rows, trigger.name().clone()))
    };
    let clause = query.or_else(table).or_else(index).or_else(domain);
    clause.or_else(trigger)
}

/// What a function that comes or goes may be to what there is.
struct Change<'c> {
    held: &'c Catalog,
    next: &'c Catalog,
    /// What the function is called.
    name: &'c Name,
}

impl Change<'_> {
    /// Whether what `means` something means something else by now, or nothing.
    fn is_felt(&self, means: impl Fn(&Catalog) -> Option<String>) -> bool {
        let before = means(self.held);
        before.is_none() || before != means(self.next)
    }

    /// Whether what is `written` calls one of that name.
    fn is_called(&self, written: &str) -> bool {
        called(written, self.held).contains(self.name)
    }

    /// Whether `clause` of `rows` calls it, and is another by that.
    fn is_in(&self, rows: Rows, clause: &Clause) -> bool {
        let means = |catalog: &Catalog| Some(format!("{:?}", again(catalog, rows, clause)?));
        self.is_called(clause.written()) && self.is_felt(means)
    }

    /// Whether the default that is `written` so does.
    fn is_default(&self, written: &str) -> bool {
        let means = |catalog: &Catalog| meaning(&format!("SELECT {written}"), catalog);
        self.is_called(written) && self.is_felt(means)
    }

    /// The first of `table` that does.
    fn of_table(&self, (rows, table): (Rows, &Table)) -> Option<Caller> {
        let mut rules = table.conditions().iter();
        if let Some(rule) = rules.find(|rule| self.is_in(rows, rule.says())) {
            return Some(Caller::Rule(rows, rule.name().clone()));
        }
        table.columns().iter().find_map(|column| {
            let of = (rows, column.property());
            match column.own_filling() {
                Some(Filling::Computed(says)) if self.is_in(rows, says) => Some(Caller::Column(of)),
                Some(Filling::Written(_, written)) if self.is_default(written) => {
                    Some(Caller::Default(of))
                }
                _ => None,
            }
        })
    }

    /// The first of the domain called `name` that does.
    fn of_domain(&self, (name, domain): (&Name, &Domain)) -> Option<Caller> {
        let mut rules = domain.checks().iter();
        let rule = rules.find(|rule| {
            rule.calls().contains(self.name)
                && self.is_felt(|catalog| ruling(domain, rule, catalog))
        });
        if let Some(rule) = rule {
            return Some(Caller::Rules(name.clone(), rule.name().clone()));
        }
        let Some(Filling::Written(_, written)) = domain.filling() else {
            return None;
        };
        let is_default = self.is_default(written);
        is_default.then(|| Caller::Domain(name.clone()))
    }
}

/// What the `rule` of `domain` comes to by `catalog`, for a value of that.
fn ruling(domain: &Domain, rule: &Check, catalog: &Catalog) -> Option<String> {
    let probe = catalog.confine(&Name::new(PROBE).ok()?, &domain.alone(vec![rule.clone()]));
    meaning(&format!("SELECT CAST(NULL AS \"{PROBE}\")"), &probe.ok()?)
}

/// What the functions of `catalog` are called that what is `written` so calls.
pub(in crate::parsed::defining) fn called(written: &str, catalog: &Catalog) -> BTreeSet<Name> {
    let parsed = read(&Text::sql(format!("SELECT {written}")));
    parsed.map_or_else(
        |_| BTreeSet::new(),
        |parsed| calls(&parsed, &Path::default(), catalog),
    )
}
