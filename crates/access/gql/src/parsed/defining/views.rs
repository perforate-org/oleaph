//! Views as statements declare them and drop them.

pub(super) mod functions;
pub(crate) mod series;
pub(crate) mod triggers;

use std::collections::{BTreeMap, BTreeSet};

use leaph_sql::SqlError;
use leaph_sql::schema::{CreateView, Dropped, OnView};

use super::{TableChange, Unmade, dependents, missing, name};
use crate::catalog::Catalog;
use crate::catalog::name::{Name, Path};
use crate::catalog::table::view::{Instead, Regard, Virtual};
use crate::catalog::table::{Table, Undeclared};
use crate::parsed::shape::Shape;
use crate::parsed::views::{calls, read, sources, types};
use crate::parsed::{Parsed, Text, Unfit};
use crate::plan::lower::Refused;

/// What `create` makes.
pub(super) fn made(create: &CreateView, catalog: &Catalog) -> Result<TableChange, Unmade> {
    let called = name(create.name())?;
    let query = create.query();
    let (view, shape) = read_by(query, catalog)?;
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
    let instead = instead(create.there());
    let view = view.reading(columns);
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

/// What becomes of one that is there, as `there` says.
fn instead(there: OnView) -> Instead {
    if there == OnView::Replace {
        Instead::Goes
    } else {
        Instead::Stays
    }
}

/// The view that `query` is, whose columns have no names yet, and what it gives.
pub(super) fn read_by(query: &str, catalog: &Catalog) -> Result<(Virtual, Shape), Unmade> {
    let parsed = Parsed::sql(query)?;
    let shape = parsed.shape(catalog)?;
    if parsed.asks_beside(catalog) {
        let what = "a view that asks the system beside its tables".to_owned();
        return Err(Unfit::from(Refused::Unsupported(what)).into());
    }
    let read = read(&Text::sql(query)).map_err(Unfit::from)?;
    let path = Path::default();
    let (types, calls) = (types(&read, &path), calls(&read, &path, catalog));
    let view = Virtual::new(query, Vec::new(), known(&read, catalog)?);
    let view = view.typed(types).calling(calls);
    Ok((view, shape))
}

/// What `query` names, with the columns that each has by `catalog`.
fn known(
    query: &leaph_sql::Parsed,
    catalog: &Catalog,
) -> Result<BTreeMap<Name, Vec<(Name, Regard)>>, Unmade> {
    let regarded = |column: Name| {
        let is_read = query.mentions().has_column(column.as_str());
        let regard = if is_read {
            Regard::Read
        } else {
            Regard::Passed
        };
        (column, regard)
    };
    let mut known = BTreeMap::new();
    for source in sources(query, &Path::default()) {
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

/// What `drop` drops with the view `name`.
pub(super) const fn dropped(name: Name, drop: &Dropped) -> TableChange {
    let dependents = dependents(drop.dependents());
    TableChange::Unshow(name, dependents, missing(drop.missing()))
}
