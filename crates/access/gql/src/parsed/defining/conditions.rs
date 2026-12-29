//! What the rows of a table are declared to meet.

use leaph_sql::Lowered;
use leaph_sql::schema::{
    Constraint, Formula, IndexKey, Rule, SchemaChange, TableChange as Altered,
};
use oleaph_data::PropertyId;

use super::free;
use super::{Schema, name, refused};
use crate::catalog::Catalog;
use crate::catalog::index::Index;
use crate::catalog::name::Name;
use crate::catalog::source::Clause;
use crate::catalog::source::Source;
use crate::catalog::table::alteration::Alteration;
use crate::catalog::table::condition::Condition;
use crate::catalog::table::key::Key;
use crate::catalog::table::reference::Reference;
use crate::catalog::table::{Column, More, Rows, Table};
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
    fn one(&self, called: Option<&str>, check: &Formula) -> Result<Condition, Refused> {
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
        Ok(Condition::new(called, clause(check, self.catalog)?))
    }
}

/// What `formula` says of a row, by the names in `catalog`.
pub(super) fn clause(formula: &Formula, catalog: &Catalog) -> Result<Clause, Refused> {
    let unread = || refused("an expression of columns that GQL has no words for");
    let says = Source::new(formula.value()).ok_or_else(unread)?;
    let reads = formula.columns().iter().map(|column| {
        let column = name(column)?;
        let property = catalog.property(&column);
        let property = property.ok_or_else(|| refused("a column whose name has no number"))?;
        Ok((column, property))
    });
    let reads = reads.collect::<Result<_, Refused>>()?;
    let written = formula.written().to_owned();
    let named = views::read(&format!("SELECT {written}"));
    let named = named.map_err(|_| unread())?;
    let types = views::types(&named).into_iter().collect();
    let clause = Clause::new(says, written, reads).typed(types);
    // One that says when it is, or who asks, would be another each time.
    match lower::clause(&clause) {
        Err(Refused::Parameter(_)) => Err(refused(
            "an expression of columns that says who asks or when",
        )),
        Err(refused) => Err(refused),
        Ok(_) => Ok(clause),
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
    if alteration.before().kind() == alteration.after().kind() {
        return Ok(alteration);
    }
    is_computed_of(property, (rows, table), catalog)?;
    let mut conditions = table.conditions().iter();
    if !conditions.any(|condition| condition.says().has(property)) {
        return Ok(alteration);
    }
    let Ok(after) = catalog.alter(rows, &alteration) else {
        // Whoever makes it is told why it cannot be.
        return Ok(alteration);
    };
    let reads = table.conditions().iter();
    let reads = reads.filter(|condition| condition.says().has(property));
    let called = after.called(rows);
    let saying = reads.map(|before| {
        let unread = || refused(&format!("a type that {} does not go with", before.name()));
        let says = checked(&called, before.says().written(), &after);
        let says = says.and_then(|formula| clause(&formula, &after).ok());
        Ok([before.clone(), before.saying(says.ok_or_else(unread)?)])
    });
    let saying = saying.collect::<Result<_, Refused>>()?;
    Ok(alteration.saying(saying))
}

/// Nothing, if no index of the table of `rows` and no column of it has values that
/// are computed of what it keeps under `property`.
fn is_computed_of(
    property: PropertyId,
    (rows, table): (Rows, &Table),
    catalog: &Catalog,
) -> Result<(), Refused> {
    let mut columns = table.columns().iter().filter_map(Column::computed);
    if columns.any(|clause| clause.has(property)) {
        return Err(refused(
            "another type of a column that others are computed of",
        ));
    }
    let mut indexes = catalog.each_index();
    let goes_by = |index: &Index| {
        let is_of = Rows::under(index.carriers()) == rows;
        is_of && index.clauses().any(|clause| clause.has(property))
    };
    if indexes.any(|(_, index)| goes_by(&index)) {
        return Err(refused(
            "another type of a column that an index has an expression of",
        ));
    }
    Ok(())
}

/// `clause` of the table of `rows`, as it is written, by what `catalog` has now.
pub(super) fn again(catalog: &Catalog, rows: Rows, before: &Clause) -> Option<Clause> {
    let table = catalog.called(rows);
    let formula = checked(&table, before.written(), catalog);
    let formula = formula.or_else(|| indexed(&table, before.written(), catalog))?;
    clause(&formula, catalog).ok()
}

/// What `sql` changes, by what `catalog` has.
fn change(sql: &str, catalog: &Catalog) -> Option<SchemaChange> {
    let parsed = by(sql, catalog).ok()?;
    let lowered = parsed.lower(&Schema::new(catalog)).ok()?;
    if let Lowered::Schema(change) = lowered {
        Some(change)
    } else {
        None
    }
}

/// `name` as SQL writes it, whatever it is.
fn quoted(name: &Name) -> String {
    format!("\"{}\"", name.as_str().replace('"', "\"\""))
}

/// What is `written` so of a row of the table called `table` in `catalog`,
/// whatever it comes to.
fn indexed(table: &Name, written: &str, catalog: &Catalog) -> Option<Formula> {
    let sql = format!("CREATE INDEX ON {} (({written}\n))", quoted(table));
    let SchemaChange::CreateIndex(create) = change(&sql, catalog)? else {
        return None;
    };
    let [column] = create.columns() else {
        return None;
    };
    if let IndexKey::Computed(formula) = column.key() {
        Some(formula.clone())
    } else {
        None
    }
}

/// The condition that is `written` so of the table called `table` in `catalog`.
fn checked(table: &Name, written: &str, catalog: &Catalog) -> Option<Formula> {
    let sql = format!("ALTER TABLE {} ADD CHECK ({written}\n)", quoted(table));
    let SchemaChange::AlterTable(alter) = change(&sql, catalog)? else {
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
