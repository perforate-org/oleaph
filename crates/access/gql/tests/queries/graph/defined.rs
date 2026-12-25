//! Tables of a graph held in memory, one step after another as whoever
//! keeps a graph on shards takes them.

use oleaph_gql::{
    By, Carriers, Catalog, Changes, Column, IndexChange, Key, Labeled, Mark, Name, Otherwise,
    Parsed, Part, Phase, Rows, Sharing, Table, TableChange, Text, Undeclared, Unfit, Unindexed,
    Wanted, adapt, ends_from, fill, fill_edges, numbered_edges,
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
        TableChange::Widen(rows, column, keys, otherwise) => {
            (widen(&mut after, rows, (&column, &keys)), otherwise)
        }
        TableChange::Narrow(rows, column, otherwise) => {
            (narrow(&mut after, rows, &column), otherwise)
        }
        TableChange::Bind(rows, key) => (bind(&mut after, rows, &key), Otherwise::Fails),
        TableChange::Unbind(rows, name, otherwise) => (unbind(&mut after, rows, &name), otherwise),
        TableChange::Drop(rows, otherwise) => (drop_table(&mut after, rows), otherwise),
        TableChange::Index(IndexChange::Make {
            name,
            of,
            by,
            sharing,
            otherwise,
        }) => {
            let of = numbered(&after.catalog, &of, &by);
            (index(&mut after, &name, (of.0, &of.1), sharing), otherwise)
        }
        TableChange::Index(IndexChange::Drop {
            name,
            sharing,
            otherwise,
        }) => (drop_index(&mut after, &name, sharing), otherwise),
        TableChange::Astray(error, otherwise) => (Err(error.into()), otherwise),
    };
    match (done, otherwise) {
        (
            Err(
                Failed::Undeclared(
                    Undeclared::Exists(_)
                    | Undeclared::Missing(_)
                    | Undeclared::ColumnExists(_)
                    | Undeclared::NoColumn(_)
                    | Undeclared::NoKey(_),
                )
                | Failed::Unindexed(Unindexed::Named(_) | Unindexed::Unknown(_)),
            ),
            Otherwise::Holds,
        ) => {}
        (done, _) => {
            done?;
            *held = after;
        }
    }
    Ok(())
}

/// What an index is to be of, by the numbers of `catalog`.
fn numbered(catalog: &Catalog, of: &Labeled, by: &[Wanted]) -> (Carriers, By) {
    let by = by.iter().map(|one| one.sorted(catalog).unwrap());
    (of.carriers(catalog).unwrap(), By::new(by).unwrap())
}

fn make(held: &mut Held, rows: Rows, table: &Table) -> Result<(), Failed> {
    held.catalog = held.catalog.declare(rows, table)?;
    settle(held, rows, table.keys())
}

fn widen(held: &mut Held, rows: Rows, (column, keys): (&Column, &[Key])) -> Result<(), Failed> {
    held.catalog = held.catalog.widen(rows, column, keys)?;
    settle(held, rows, keys)
}

fn bind(held: &mut Held, rows: Rows, key: &Key) -> Result<(), Failed> {
    match held.catalog.bind(rows, key) {
        Ok(_) | Err(Undeclared::Unkept(_)) => {}
        Err(error) => return Err(error.into()),
    }
    let of = (rows.carriers(), key.by());
    index(held, key.name(), of, Sharing::One)?;
    held.catalog = held.catalog.bind(rows, key)?;
    held.mark = held.catalog.mark();
    Ok(())
}

fn unbind(held: &mut Held, rows: Rows, name: &Name) -> Result<(), Failed> {
    held.catalog = held.catalog.unbind(rows, name)?;
    unindex(held, rows);
    Ok(())
}

fn drop_index(held: &mut Held, name: &Name, sharing: Option<Sharing>) -> Result<(), Failed> {
    let id = held.catalog.index_called(name, sharing);
    let id = id.ok_or_else(|| Unindexed::Unknown(name.clone()))?;
    held.catalog.is_free(id)?;
    for phase in [Phase::Leaving, Phase::Gone] {
        held.catalog = held.catalog.advance(id, phase)?;
    }
    held.catalog = held.catalog.forget(id)?;
    held.entries = held.wanted_entries();
    held.mark = held.catalog.mark();
    Ok(())
}

/// Has the table of `rows` hold, whose `keys` are new.
fn settle(held: &mut Held, rows: Rows, keys: &[Key]) -> Result<(), Failed> {
    for key in keys {
        let of = (rows.carriers(), key.by());
        index(held, key.name(), of, Sharing::One)?;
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
    make_true(held, &adapted?.into_changes())?;
    held.catalog = held.catalog.settle(rows, since(&held.catalog, rows))?;
    held.mark = held.catalog.mark();
    Ok(())
}

/// Makes the index `name` of what `of` carry, by some properties.
fn index(
    held: &mut Held,
    name: &Name,
    (of, by): (Carriers, &By),
    sharing: Sharing,
) -> Result<(), Failed> {
    let (catalog, id) = held.catalog.index(name, (of, by.clone()), sharing)?;
    let Some(building) = catalog.building(id)? else {
        held.catalog = catalog;
        return Ok(());
    };
    let changes = match of {
        Carriers::Nodes(_) => now(fill(&*held, building, &held.nodes))?,
        carriers @ (Carriers::Edges(_) | Carriers::EdgesAt(..)) => {
            let edges = now(numbered_edges(&*held, carriers, &held.nodes))?;
            now(fill_edges(&*held, (&held.catalog, building), &edges))?
        }
    };
    make_true(held, &changes)?;
    held.catalog = catalog.advance(id, Phase::Ready)?;
    held.mark = held.catalog.mark();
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

fn make_true(held: &mut Held, changes: &Changes) -> Result<(), Failed> {
    let (after, _, kept) = changed(held, changes);
    *held = after;
    Ok(kept?)
}

/// The mark that tells what the table of `rows` is at.
fn since(catalog: &Catalog, rows: Rows) -> Mark {
    catalog.table(rows).unwrap().since()
}
