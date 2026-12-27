//! What the rows of a table are declared to meet.

use leaph_sql::Lowered;
use leaph_sql::schema::{Check, Constraint, Rule, SchemaChange, TableChange as Altered};

use super::keys::free;
use super::{Schema, name, refused};
use crate::catalog::Catalog;
use crate::catalog::name::Name;
use crate::catalog::table::alteration::Alteration;
use crate::catalog::table::condition::{Clause, Condition};
use crate::catalog::table::key::Key;
use crate::catalog::table::reference::Reference;
use crate::catalog::table::source::Source;
use crate::catalog::table::{More, Rows, Table};
use crate::parsed::views::{self, by};
use crate::plan::lower::{self, Refused};

/// Someone who declares what the rows of a table meet.
pub(super) struct Requiring<'c> {
    catalog: &'c Catalog,
    /// What the table is called.
    table: Name,
    /// The names that are taken.
    taken: Vec<Name>,
}

impl<'c> Requiring<'c> {
    /// One of the table of `rows`, which is to have `more` as well as what `held`
    /// has.
    pub(super) fn new(catalog: &'c Catalog, rows: Rows, more: &More, held: Option<&Table>) -> Self {
        let held = held.into_iter();
        let keys = held.clone().flat_map(Table::keys).chain(&more.keys);
        let references = held.clone().flat_map(Table::references);
        let references = references.chain(&more.references);
        let conditions = held.flat_map(Table::conditions);
        let names = keys.map(Key::name);
        let names = names.chain(references.map(Reference::name));
        let names = names.chain(conditions.map(Condition::name));
        Self {
            catalog,
            table: catalog.called(rows),
            taken: names.cloned().collect(),
        }
    }

    /// The conditions among `constraints`.
    pub(super) fn all(mut self, constraints: &[Constraint]) -> Result<Vec<Condition>, Refused> {
        let mut conditions = Vec::new();
        for constraint in constraints {
            if let Rule::Check(check) = constraint.rule() {
                let condition = self.one(constraint.name(), check)?;
                self.taken.push(condition.name().clone());
                conditions.push(condition);
            }
        }
        Ok(conditions)
    }

    /// What `check` says, which is to be `called` so.
    fn one(&self, called: Option<&str>, check: &Check) -> Result<Condition, Refused> {
        let called = if let Some(called) = called {
            name(called)?
        } else {
            let of = match check.columns() {
                [column] => column,
                _ => "",
            };
            let is_taken = |name: &Name| self.taken.contains(name);
            free(&[self.table.as_str(), of, "check"], is_taken)?
        };
        condition(called, check, self.catalog)
    }
}

/// What `check` says, `called` so.
fn condition(called: Name, check: &Check, catalog: &Catalog) -> Result<Condition, Refused> {
    let unread = || refused("a condition that GQL has no words for");
    let says = Source::new(check.condition()).ok_or_else(unread)?;
    let reads = check.columns().iter().map(|column| {
        let column = name(column)?;
        let property = catalog.property(&column);
        let property = property.ok_or_else(|| refused("a column whose name has no number"))?;
        Ok((column, property))
    });
    let reads = reads.collect::<Result<_, Refused>>()?;
    let written = check.written().to_owned();
    let named = views::read(&alone(&called, &written));
    let named = named.map_err(|_| unread())?;
    let types = views::types(&named).into_iter().collect();
    let clause = Clause::new(says, written, reads).typed(types);
    // One that says when it is, or who asks, would be another each time.
    match lower::clause(&clause) {
        Err(Refused::Parameter(_)) => Err(refused("a condition of who asks or when")),
        Err(refused) => Err(refused),
        Ok(_) => Ok(Condition::new(called, clause)),
    }
}

/// `alteration` of `table`, which is that of `rows` in `catalog`, with what its
/// conditions say once the column is of its new type: what is written in them
/// means something else then.
pub(super) fn retyped(
    alteration: Alteration,
    (rows, table): (Rows, &Table),
    catalog: &Catalog,
) -> Result<Alteration, Refused> {
    let property = alteration.after().property();
    let mut conditions = table.conditions().iter();
    if alteration.before().kind() == alteration.after().kind()
        || !conditions.any(|condition| condition.says().has(property))
    {
        return Ok(alteration);
    }
    let Ok(after) = catalog.alter(rows, &alteration) else {
        // Whoever makes it is told why it cannot be.
        return Ok(alteration);
    };
    let reads = table.conditions().iter();
    let reads = reads.filter(|condition| condition.says().has(property));
    let saying = reads.map(|before| {
        let unread = || refused(&format!("a type that {} does not go with", before.name()));
        let says = again(&after, rows, before).ok_or_else(unread)?;
        Ok([before.clone(), says])
    });
    let saying = saying.collect::<Result<_, Refused>>()?;
    Ok(alteration.saying(saying))
}

/// The statement that says of the table called `table` that its rows meet what is
/// `written`.
fn alone(table: &Name, written: &str) -> String {
    let table = table.as_str().replace('"', "\"\"");
    format!("ALTER TABLE \"{table}\" ADD CHECK ({written}\n)")
}

/// `condition` of the table of `rows`, as it is written, by the types that
/// `catalog` has now.
pub(super) fn again(catalog: &Catalog, rows: Rows, before: &Condition) -> Option<Condition> {
    let check = read(&catalog.called(rows), before.says().written(), catalog)?;
    condition(before.name().clone(), &check, catalog).ok()
}

/// The condition that is `written` so of the table called `table` in `catalog`.
fn read(table: &Name, written: &str, catalog: &Catalog) -> Option<Check> {
    let sql = alone(table, written);
    let parsed = by(&sql, catalog).ok()?;
    let Lowered::Schema(SchemaChange::AlterTable(alter)) =
        parsed.lower(&Schema::new(catalog)).ok()?
    else {
        return None;
    };
    let [Altered::AddConstraint(constraint)] = alter.changes() else {
        return None;
    };
    let Rule::Check(check) = constraint.rule() else {
        return None;
    };
    Some(check.clone())
}
