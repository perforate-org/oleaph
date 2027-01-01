//! What the rows of a table are declared to meet.

use leaph_sql::schema::{
    Binding, Constraint, DomainChange, Formula, Rule, SchemaChange, TableChange as Altered,
};
use leaph_sql::{Lowered, SqlError};
use oleaph_data::PropertyId;

use super::free;
use super::{Schema, name, plain, refused};
use crate::catalog::Catalog;
use crate::catalog::index::Index;
use crate::catalog::name::{Name, Path};
use crate::catalog::source::Clause;
use crate::catalog::source::Source;
use crate::catalog::table::alteration::Alteration;
use crate::catalog::table::column::Under;
use crate::catalog::table::constraint::condition::{Binds, Condition};
use crate::catalog::table::constraint::key::Key;
use crate::catalog::table::constraint::reference::Reference;
use crate::catalog::table::{Column, More, Need, Rows, Table};
use crate::parsed::Unfit;
use crate::parsed::text::Text;
use crate::parsed::views::{self, by, spelt};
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
        let names = names.map(|name| plain(name, catalog));
        Self {
            catalog,
            table: catalog.called(rows),
            taken: names.collect(),
        }
    }

    /// The conditions among `constraints`.
    pub(super) fn all(mut self, constraints: &[Constraint]) -> Result<Vec<Condition>, Refused> {
        let mut conditions = Vec::new();
        for constraint in constraints {
            if let Rule::Check(check) = constraint.rule() {
                let condition = self.one(constraint, check)?;
                self.taken.push(condition.name().clone());
                conditions.push(condition);
            }
        }
        Ok(conditions)
    }

    /// What `constraint` declares, which says `check`.
    fn one(&self, constraint: &Constraint, check: &Formula) -> Result<Condition, Refused> {
        let called = if let Some(called) = constraint.name() {
            name(called)?
        } else {
            let of = match check.columns() {
                [column] => column,
                _ => "",
            };
            let is_taken = |name: &Name| self.taken.contains(name);
            let table = plain(&self.table, self.catalog);
            free(&[table.as_str(), of, "check"], is_taken)?
        };
        let says = clause(check, self.catalog)?;
        Ok(Condition::new(called, says, binds(constraint)?))
    }
}

/// The rows that `constraint` is to bind.
pub(super) fn binds(constraint: &Constraint) -> Result<Binds, Refused> {
    match constraint.binds() {
        Binding::All => Ok(Binds::All),
        Binding::Written => Ok(Binds::Written),
        _ => Err(refused("a constraint of these rows")),
    }
}

/// What `formula` says of a row, by the names in `catalog`.
pub(super) fn clause(formula: &Formula, catalog: &Catalog) -> Result<Clause, Refused> {
    of_columns(formula, |column| {
        let property = catalog.property(column);
        property.ok_or_else(|| refused("a column whose name has no number"))
    })
}

/// What `formula` says of a row, where each column that it names is for what `property`
/// says.
pub(super) fn of_columns(
    formula: &Formula,
    property: impl Fn(&Name) -> Result<PropertyId, Refused>,
) -> Result<Clause, Refused> {
    let unread = || refused("an expression of columns that GQL has no words for");
    let says = Source::new(formula.value()).ok_or_else(unread)?;
    let reads = formula.columns().iter().map(|column| {
        let column = name(column)?;
        let property = property(&column)?;
        Ok((column, property))
    });
    let reads = reads.collect::<Result<_, Refused>>()?;
    let written = formula.written().to_owned();
    let named = views::read(&Text::sql(format!("SELECT {written}")));
    let named = named.map_err(|_| unread())?;
    let types = views::types(&named, &Path::default()).into_iter().collect();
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
) -> Result<Alteration, Unfit> {
    let property = alteration.after().property();
    if !alteration.is_worked() && alteration.before().kind() == alteration.after().kind() {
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
        let says = says.map_err(|why| why.map_or_else(|| unread().into(), Unfit::Spoiling))?;
        let says = clause(&says, &after).map_err(|_| unread())?;
        Ok([before.clone(), before.saying(says)])
    });
    let saying = saying.collect::<Result<_, Unfit>>()?;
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
    let formula = checked(&table, before.written(), catalog).ok()?;
    clause(&formula, catalog).ok()
}

/// What `sql` changes, by what `catalog` has.
fn change(sql: &str, catalog: &Catalog) -> Result<SchemaChange, Option<SqlError>> {
    let parsed = by(&Text::sql(sql), catalog)?;
    let lowered = parsed.lower(&Schema::new(catalog))?;
    if let Lowered::Schema(change) = lowered {
        Ok(change)
    } else {
        Err(None)
    }
}

/// All that `query` means by what `catalog` has; `None` when that is nothing.
pub(super) fn meaning(query: &str, catalog: &Catalog) -> Option<String> {
    let parsed = by(&Text::sql(query), catalog).ok()?;
    let lowered = parsed.lower(&Schema::new(catalog)).ok()?;
    Some(format!("{lowered:?}"))
}

/// What is `written` so, a condition or anything else, of a row of the table called
/// `table` in `catalog`.
///
/// # Errors
///
/// What is wrong with it, if that is known.
fn checked(table: &Name, written: &str, catalog: &Catalog) -> Result<Formula, Option<SqlError>> {
    let sql = format!(
        "ALTER TABLE {} ADD CHECK ({written}\n)",
        spelt(table, catalog)
    );
    let SchemaChange::AlterTable(alter) = change(&sql, catalog)? else {
        return Err(None);
    };
    let [Altered::AddConstraint(constraint)] = alter.changes() else {
        return Err(None);
    };
    let Rule::Check(check) = constraint.rule() else {
        return Err(None);
    };
    Ok(check.clone())
}

/// How the column for `property` goes by the domain called `name` in `catalog`.
pub(super) fn under(
    catalog: &Catalog,
    name: &Name,
    property: PropertyId,
) -> Result<Under, Refused> {
    let domains = catalog.domains();
    let mut chain = domains.chain(name).into_iter();
    let is_ruled = chain.any(|of| of.need() == Need::Required || !of.checks().is_empty());
    let rules = is_ruled.then(|| {
        let formula = kept(catalog, name);
        let formula = formula.ok_or_else(|| refused("a rule of a domain that nothing reads"))?;
        // It is of the value alone, whatever that is called.
        of_columns(&formula, |_| Ok(property))
    });
    let said = domains.said(name).unwrap_or_default();
    Ok(Under::new(
        (name.clone(), said),
        rules.transpose()?,
        domains.preset(name),
    ))
}

/// As [`under`], where what cannot be is of no matter.
pub(super) fn confined(catalog: &Catalog, name: &Name, property: PropertyId) -> Option<Under> {
    under(catalog, name, property).ok()
}

/// What is never false, and fails for a value that does not keep to the rules of the domain
/// called `name` in `catalog`.
fn kept(catalog: &Catalog, name: &Name) -> Option<Formula> {
    let of = spelt(name, catalog);
    let sql = format!("ALTER DOMAIN {of} ADD CHECK ((VALUE::{of} IS NULL) IS NOT NULL)");
    let SchemaChange::AlterDomain(alter) = change(&sql, catalog).ok()? else {
        return None;
    };
    let DomainChange::AddCheck(check) = alter.change() else {
        return None;
    };
    Some(check.holds().clone())
}
