//! Tables of a graph held in memory, one step after another as whoever
//! keeps a graph on shards takes them.

use oleaph_gql::{
    Carriers, Catalog, Changes, Column, Mark, Otherwise, Parsed, Part, Phase, Rows, Sharing, Table,
    TableChange, Text, Undeclared, Unfit, adapt, ends_from, fill, fill_edges, numbered_edges,
};

use super::edited::{changed, learn, now};
use super::{Failed, Held};

/// Declares, changes or drops the table that the SQL `text` says. When it
/// comes to nothing, the graph is as it was, and only the names are learnt.
pub(super) fn define(held: &mut Held, text: &str) -> Result<(), Failed> {
    let defining = match Parsed::of(Text::sql(text)) {
        Err(Unfit::Defining(defining)) => defining,
        Err(unfit) => return Err(unfit.into()),
        Ok(_) => return Err(Failed::Undefined),
    };
    let definition = defining.definition(&held.catalog).map_err(Unfit::from)?;
    learn(held, &definition.names().map_err(Unfit::from)?);
    let mut after = held.clone();
    let change = definition.change(&after.catalog).map_err(Unfit::from)?;
    let (done, otherwise) = match change {
        TableChange::Make(rows, table, otherwise) => (make(&mut after, rows, &table), otherwise),
        TableChange::Widen(rows, column) => (widen(&mut after, rows, column), Otherwise::Fails),
        TableChange::Narrow {
            rows,
            column: Some(column),
            otherwise,
            ..
        } => (narrow(&mut after, rows, &column), otherwise),
        TableChange::Narrow {
            name, otherwise, ..
        } => (Err(Undeclared::NoColumn(name).into()), otherwise),
        TableChange::Drop(rows, otherwise) => (drop_table(&mut after, rows), otherwise),
        TableChange::Missing(name, otherwise) => (Err(Undeclared::Missing(name).into()), otherwise),
    };
    match (done, otherwise) {
        (
            Err(Failed::Undeclared(
                Undeclared::Exists(_) | Undeclared::Missing(_) | Undeclared::NoColumn(_),
            )),
            Otherwise::Holds,
        ) => {}
        (done, _) => {
            done?;
            *held = after;
        }
    }
    Ok(())
}

fn make(held: &mut Held, rows: Rows, table: &Table) -> Result<(), Failed> {
    held.catalog = held.catalog.declare(rows, table)?;
    settle(held, rows, table.columns())
}

fn widen(held: &mut Held, rows: Rows, column: Column) -> Result<(), Failed> {
    held.catalog = held.catalog.widen(rows, &column)?;
    settle(held, rows, &[column])
}

/// Has the table of `rows` hold, whose `columns` are new.
fn settle(held: &mut Held, rows: Rows, columns: &[Column]) -> Result<(), Failed> {
    for column in columns {
        if column.sharing() == Sharing::One {
            index(held, rows, column)?;
        }
    }
    let catalog = &held.catalog;
    let adapted = match rows {
        Rows::Nodes(_) => now(adapt(&*held, (catalog, rows), Part::Nodes(&held.nodes))),
        Rows::Edges(label) => {
            let ends = now(ends_from(&*held, label, &held.nodes))?;
            let ends: Vec<_> = ends.into_iter().collect();
            now(adapt(&*held, (catalog, rows), Part::Edges(&ends)))
        }
    };
    make_true(held, &adapted?.into_changes());
    held.catalog = held.catalog.settle(rows, since(&held.catalog, rows))?;
    held.mark = held.catalog.mark();
    Ok(())
}

/// Makes the index that keeps the values of `column` apart.
fn index(held: &mut Held, rows: Rows, column: &Column) -> Result<(), Failed> {
    let property = column.property();
    let called = held.catalog.constraint(rows, property)?;
    let by = (rows.carriers(), property);
    let (catalog, id) = held.catalog.index(&called, by, Sharing::One)?;
    let Some(building) = catalog.building(id)? else {
        held.catalog = catalog;
        return Ok(());
    };
    let changes = match rows.carriers() {
        Carriers::Nodes(_) => now(fill(&*held, building, &held.nodes))?,
        carriers @ (Carriers::Edges(_) | Carriers::EdgesAt(..)) => {
            let edges = now(numbered_edges(&*held, carriers, &held.nodes))?;
            now(fill_edges(&*held, (&held.catalog, building), &edges))?
        }
    };
    make_true(held, &changes);
    held.catalog = catalog.advance(id, Phase::Ready)?;
    Ok(())
}

fn narrow(held: &mut Held, rows: Rows, column: &Column) -> Result<(), Failed> {
    held.catalog = held.catalog.narrow(rows, column.property())?;
    unindex(held, rows);
    Ok(())
}

fn drop_table(held: &mut Held, rows: Rows) -> Result<(), Failed> {
    held.catalog = held.catalog.leave(rows)?;
    let is_occupied = match rows {
        Rows::Nodes(label) => held.nodes_of(label) > 0,
        Rows::Edges(label) => !now(ends_from(&*held, label, &held.nodes))?.is_empty(),
    };
    if is_occupied {
        return Err(Undeclared::Occupied(held.catalog.called(rows)).into());
    }
    held.catalog = held.catalog.undeclare(rows, since(&held.catalog, rows))?;
    unindex(held, rows);
    Ok(())
}

/// Has the indexes of the table of `rows` that are to go gone.
fn unindex(held: &mut Held, rows: Rows) {
    for id in held.catalog.leaving(rows) {
        held.catalog = held.catalog.advance(id, Phase::Gone).unwrap();
    }
    held.entries = held.wanted_entries();
    held.mark = held.catalog.mark();
}

fn make_true(held: &mut Held, changes: &Changes) {
    *held = changed(held, changes).0;
}

/// The mark that tells what the table of `rows` is at.
fn since(catalog: &Catalog, rows: Rows) -> Mark {
    catalog.table(rows).unwrap().since()
}
