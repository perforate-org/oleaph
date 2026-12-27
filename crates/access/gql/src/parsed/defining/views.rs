//! Views as statements declare them and drop them.

use std::collections::{BTreeMap, BTreeSet};

use leaph_sql::SqlError;
use leaph_sql::schema::{CreateView, DropView, OnView};

use super::{TableChange, Unmade, dependents, missing, name};
use crate::catalog::Catalog;
use crate::catalog::name::Name;
use crate::catalog::table::view::{Instead, Regard, Virtual};
use crate::catalog::table::{Table, Undeclared};
use crate::parsed::views::{read, sources, types};
use crate::parsed::{Parsed, Unfit};

/// What `create` makes.
pub(super) fn made(create: &CreateView, catalog: &Catalog) -> Result<TableChange, Unmade> {
    let called = name(create.name())?;
    let query = create.query();
    let shape = Parsed::sql(query)?.shape(catalog)?;
    let (given, all) = (create.columns(), shape.columns.len());
    if given.len() > all {
        let names = given.len();
        let columns = all;
        return Err(Unfit::from(SqlError::ColumnNames { columns, names }).into());
    }
    let own = shape.columns.iter().skip(given.len());
    let columns = given.iter().chain(own.map(|column| &column.name));
    let columns = columns.map(|column| name(column));
    let columns = columns.collect::<Result<Vec<_>, _>>()?;
    let mut names = BTreeSet::new();
    if let Some(twice) = columns.iter().find(|column| !names.insert(*column)) {
        return Err(Unfit::from(SqlError::DuplicateColumn(twice.to_string())).into());
    }
    let types = types(&read(query).map_err(Unfit::from)?);
    let sources = known(query, catalog)?;
    let instead = if create.there() == OnView::Replace {
        Instead::Goes
    } else {
        Instead::Stays
    };
    let view = Virtual::new(query, columns, sources).typed(types);
    if instead == Instead::Goes
        && let Some((there, before)) = catalog.view(&called)
    {
        let before = Parsed::sql(before.query())?.shape(catalog)?;
        let mut each = before.columns.iter().zip(&shape.columns);
        if each.any(|(was, now)| was.value_type != now.value_type) {
            return Err(Undeclared::Reshaped(there.clone()).into());
        }
    }
    Ok(TableChange::Show(called, Box::new(view), instead))
}

/// What `query` names, with the columns that each has by `catalog`.
fn known(query: &str, catalog: &Catalog) -> Result<BTreeMap<Name, Vec<(Name, Regard)>>, Unmade> {
    let parsed = read(query).map_err(Unfit::from)?;
    let regarded = |column: Name| {
        let is_read = parsed.mentions().has_column(column.as_str());
        let regard = if is_read {
            Regard::Read
        } else {
            Regard::Passed
        };
        (column, regard)
    };
    let mut known = BTreeMap::new();
    for source in sources(&parsed) {
        let view = catalog.view(&source).map(|(_, view)| view.columns());
        let table = catalog.rows_called(&source);
        let table = table.and_then(|rows| catalog.table(rows));
        let columns: Vec<_> = match (view, table) {
            (Some(columns), _) => columns.to_vec(),
            (None, Some(table)) => properties(table, catalog).collect(),
            (None, None) => return Err(Undeclared::Missing(source).into()),
        };
        let _none = known.insert(source, columns.into_iter().map(regarded).collect());
    }
    Ok(known)
}

/// What the columns of `table` are called.
fn properties(table: &Table, catalog: &Catalog) -> impl Iterator<Item = Name> {
    let columns = table.columns().iter();
    columns.map(|column| catalog.property_called(column.property()))
}

/// What `drop` drops.
pub(super) fn dropped(drop: &DropView) -> Result<TableChange, Unmade> {
    let (name, missing) = (name(drop.name())?, missing(drop.missing()));
    Ok(TableChange::Unshow(
        name,
        dependents(drop.dependents()),
        missing,
    ))
}
