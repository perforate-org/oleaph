//! Tables of a graph held in memory, one step after another as whoever
//! keeps a graph on shards takes them.

use std::collections::BTreeMap;
use std::time::Duration;

use oleaph_gql::{
    Alteration, Binds, By, Carriers, Catalog, Changes, Column, Condition, Definition, Dependents,
    Draft, Finds, IndexChange, IndexExtent, IndexId, IndexKey, IndexPart, Key, Labeled, Mark, More,
    Name, Named, Occasion, Otherwise, Parsed, Part, Phase, Recounting, Reference, Relabelling,
    Renaming, Room, Rows, Table, TableChange, Text, Undeclared, Unfit, Unindexed, Value, Wanted,
    Whereabouts, adapt, adopted, ends_from, fill, fill_edges, numbered_edges, taught, triggered,
    unenumerated, untaught, untriggered,
};

use super::edited::{changed, edit, learn, now};
use super::{Failed, Held};

/// When a table is changed, and by whom.
pub(super) fn occasion() -> Occasion {
    let by = Value::Text("ann".to_owned());
    Occasion::new(Duration::from_secs(1_767_225_600), Some(&by))
}

/// Declares, changes or drops the table that the SQL `text` says. When it
/// comes to nothing, the graph is as it was, and only the names are learnt.
pub(super) fn define(held: &mut Held, text: &str) -> Result<(), Failed> {
    let defining = match Parsed::of(&Text::sql(text)) {
        Err(Unfit::Defining(defining)) => defining,
        Err(unfit) => return Err(unfit.into()),
        Ok(_) => return Err(Failed::Undefined),
    };
    let definition = Definition::of(&defining, &held.catalog).map_err(Unfit::from)?;
    learn(held, &definition.names().map_err(Unfit::from)?);
    let mut after = held.clone();
    let together = definition.together(&held.catalog)?;
    for change in &together {
        one(&mut after, change, &together)?;
    }
    if together.is_empty() {
        for piece in definition.pieces() {
            let change = piece.change(&after.catalog)?;
            one(&mut after, &change, &[])?;
        }
    }
    *held = after;
    Ok(())
}

/// Makes the indexes, or has them gone, that the GQL `text` says.
pub(super) fn index_as(held: &mut Held, text: &str) -> Result<(), Failed> {
    let changes = match Parsed::gql(text) {
        Err(Unfit::Indexing(changes)) => changes,
        Err(unfit) => return Err(unfit.into()),
        Ok(_) => return Err(Failed::Undefined),
    };
    for change in changes {
        if let IndexChange::Make { of, by, beside, .. } = &change {
            let by = by.iter().filter_map(|wanted| match &wanted.key {
                IndexKey::Property(name) => Some(name),
                IndexKey::Computed(_) => None,
            });
            let named = by.chain(beside).cloned().map(Named::Property);
            learn(held, &named.chain([of.named()]).collect::<Vec<_>>());
        }
        one(held, &TableChange::Index(change), &[])?;
    }
    Ok(())
}

/// Asks again what fills the table that the SQL `text` says: how many statements that
/// took. It is not to fail once it began.
pub(super) fn refresh(held: &mut Held, text: &str) -> Result<usize, Failed> {
    let Err(Unfit::Defining(defining)) = Parsed::of(&Text::sql(text)) else {
        return Err(Failed::Undefined);
    };
    let refill = Definition::of(&defining, &held.catalog)
        .map_err(Unfit::from)?
        .refill(&held.catalog);
    let refill = refill.ok_or(Failed::Undefined)?;
    held.catalog = refill.begun(&held.catalog)?;
    let begun = held.catalog.clone();
    let (answers, _) = edit(held, &refill.queries(&begun), &BTreeMap::new())?;
    let steps = refill.steps([answers[0].rows(), answers[1].rows()], &begun);
    for (step, given) in &steps {
        let _done = edit(held, std::slice::from_ref(step), given)?;
    }
    // Nobody else saw the name of the query.
    let asked = held
        .catalog
        .views()
        .find(|(name, _)| name.as_str().starts_with("refreshed"));
    let asked = asked.unwrap().0.clone();
    held.catalog = refill.done(&held.catalog.unshow(&asked)?)?;
    Ok(steps.len())
}

/// Makes `change`, and what is in its way go if it says so or if that is
/// `together` with it.
fn one(held: &mut Held, change: &TableChange, together: &[TableChange]) -> Result<(), Failed> {
    loop {
        let done = once(held, change);
        let mut others = together.iter();
        if let Err(Failed::Undeclared(why)) = &done
            && let Some(first) = others.find(|other| other.goes_first(why, &held.catalog))
        {
            one(held, first, together)?;
            continue;
        }
        match (done, change.dependents()) {
            (Err(Failed::Undeclared(Undeclared::Referred(rows, name))), dependents)
                if dependents == Dependents::Go
                    || together.iter().any(|other| other.is_of_table(rows)) =>
            {
                unbind(held, rows, &name)?;
            }
            (Err(Failed::Undeclared(Undeclared::Numbering(name))), Dependents::Go) => {
                held.catalog = held.catalog.unnumber(&name);
            }
            (Err(Failed::Undeclared(why)), Dependents::Go) => {
                let Some(gone) = change.needing(&why, &held.catalog) else {
                    return Err(why.into());
                };
                one(held, &gone, &[])?;
            }
            (done, _) => return done,
        }
    }
}

/// Has the sequence that `recounting` is of count as that says.
fn recount(held: &mut Held, recounting: &Recounting) -> Result<(), Failed> {
    turn(held, |catalog| Ok(recounting.done(catalog)?.0))
}

/// Makes `change`, unless something else is in its way.
fn once(held: &mut Held, change: &TableChange) -> Result<(), Failed> {
    let before = held.clone();
    let (done, otherwise) = tried(held, change);
    let is_fine = match &done {
        Err(Failed::Undeclared(why)) => change.is_fine(why),
        Err(Failed::Unindexed(Unindexed::Named(_) | Unindexed::Unknown(_))) => {
            otherwise == Otherwise::Holds
        }
        _ => false,
    };
    if is_fine {
        *held = before;
        return Ok(());
    }
    done
}

/// What comes of making `change`, and what is to be done where it is done already.
fn tried(held: &mut Held, change: &TableChange) -> (Result<(), Failed>, Otherwise) {
    match change {
        TableChange::Make(rows, table, otherwise) => (make(held, *rows, table), *otherwise),
        TableChange::Widen(rows, column, more, otherwise) => {
            (widen(held, *rows, (column, more)), *otherwise)
        }
        TableChange::Narrow(rows, column, _, otherwise) => {
            (narrow(held, *rows, column), *otherwise)
        }
        TableChange::Alter(rows, altered) => (alter(held, *rows, altered), Otherwise::Fails),
        TableChange::Bind(rows, key) => (bind(held, *rows, key, None), Otherwise::Fails),
        TableChange::Refer(rows, reference) => (refer(held, *rows, reference), Otherwise::Fails),
        TableChange::Require(rows, condition) => {
            (require(held, *rows, condition), Otherwise::Fails)
        }
        TableChange::Prove(rows, name) => (prove(held, *rows, name), Otherwise::Fails),
        TableChange::Adopt(rows, key, index) => {
            (bind(held, *rows, key, Some(index)), Otherwise::Fails)
        }
        TableChange::Unbind(rows, name, _, otherwise) => (unbind(held, *rows, name), *otherwise),
        TableChange::Drop(rows, dependents, otherwise) => {
            (drop_table(held, *rows, *dependents), *otherwise)
        }
        TableChange::Index(change) => reindexed(held, change),
        TableChange::Count(name, separate, otherwise) => (
            turn(held, |catalog| catalog.count(name, separate)),
            *otherwise,
        ),
        TableChange::Own(name, owner) => {
            let next = turn(held, |catalog| catalog.own(name, *owner));
            (next, Otherwise::Fails)
        }
        // Rows are changed with the names, which only a site does.
        TableChange::Empty(..) | TableChange::Blank(_) => {
            (Err(Failed::Undefined), Otherwise::Fails)
        }
        TableChange::Recount(recounting) => (recount(held, recounting), Otherwise::Fails),
        // It keeps no numbers.
        TableChange::Restart(..) => (Ok(()), Otherwise::Fails),
        TableChange::Uncount(name, _, otherwise) => {
            (turn(held, |catalog| catalog.uncount(name)), *otherwise)
        }
        TableChange::Remark(subject, text) => {
            let next = turn(held, |catalog| catalog.remark(subject, text.as_deref()));
            (next, Otherwise::Fails)
        }
        TableChange::Show(name, view, instead) => {
            let next = turn(held, |catalog| catalog.show(name, view, *instead));
            (next, Otherwise::Fails)
        }
        TableChange::Fill(rows, view, openness) => {
            let next = |catalog: &Catalog| catalog.fill(*rows, view)?.open(*rows, *openness);
            (turn(held, next), Otherwise::Fails)
        }
        TableChange::Unshow(name, _, otherwise) => {
            (turn(held, |catalog| catalog.unshow(name)), *otherwise)
        }
        TableChange::Teach(callee, function, instead) => {
            let next = |catalog: &Catalog| taught(catalog, (callee, function), *instead);
            (turn(held, next), Otherwise::Fails)
        }
        TableChange::Unteach(callee, _, otherwise) => {
            (turn(held, |catalog| untaught(catalog, callee)), *otherwise)
        }
        TableChange::Trigger(rows, trigger, instead) => {
            let next = |catalog: &Catalog| triggered(catalog, (*rows, trigger), *instead);
            (turn(held, next), Otherwise::Fails)
        }
        TableChange::Untrigger(rows, name, _, otherwise) => (
            turn(held, |catalog| untriggered(catalog, *rows, name)),
            *otherwise,
        ),
        TableChange::Enumerate(name, labels) => {
            let next = turn(held, |catalog| catalog.enumerate(name, labels));
            (next, Otherwise::Fails)
        }
        TableChange::Confine(name, domain) => {
            let next = turn(held, |catalog| catalog.confine(name, domain));
            (next, Otherwise::Fails)
        }
        TableChange::Rename(change) => (rename(held, change), Otherwise::Fails),
        TableChange::Relabel(change) => (relabel(held, change), change.otherwise()),
        TableChange::Unenumerate(name, _, otherwise) => (
            turn(held, |catalog| unenumerated(catalog, name)),
            *otherwise,
        ),
        TableChange::House(name, otherwise) => {
            (turn(held, |catalog| catalog.house(name)), *otherwise)
        }
        TableChange::Unhouse(name, _, otherwise) => {
            (turn(held, |catalog| catalog.unhouse(name)), *otherwise)
        }
        TableChange::Astray(error, otherwise) => (Err(error.clone().into()), *otherwise),
    }
}

/// What comes of making or dropping an index, and what is to be done where that is done already.
fn reindexed(held: &mut Held, change: &IndexChange) -> (Result<(), Failed>, Otherwise) {
    match change {
        IndexChange::Make {
            name,
            of,
            by,
            beside,
            only,
            finds,
            otherwise,
        } => {
            let (of, by) = numbered(&held.catalog, of, (by, beside));
            let extent = IndexExtent::from(by).only(only.clone());
            (index(held, name, (of, extent), *finds), *otherwise)
        }
        IndexChange::Drop {
            name,
            finds,
            otherwise,
        } => (drop_index(held, name, *finds), *otherwise),
    }
}

/// Has an enumerated type be as `change` says, and the rows that have its labels.
fn relabel(held: &mut Held, change: &Relabelling) -> Result<(), Failed> {
    turn(held, |catalog| change.begun(catalog))?;
    for (rows, altered) in change.columns(&held.catalog) {
        alter(held, rows, &altered)?;
    }
    turn(held, |catalog| change.done(catalog))
}

/// What an index is to be of, by the numbers of `catalog`.
pub(super) fn numbered(
    catalog: &Catalog,
    of: &Labeled,
    (by, beside): (&[Wanted], &[Name]),
) -> (Carriers, By<IndexPart>) {
    let by = by.iter().map(|one| one.sorted(catalog).unwrap());
    let beside = beside.iter().map(|one| catalog.property(one).unwrap());
    (
        of.carriers(catalog).unwrap(),
        By::new(by).unwrap().keeping(beside).unwrap(),
    )
}

/// Has the catalog of `held` be the `next` one.
fn turn(
    held: &mut Held,
    next: impl FnOnce(&Catalog) -> Result<Catalog, Undeclared>,
) -> Result<(), Failed> {
    held.catalog = next(&held.catalog)?;
    Ok(())
}

fn rename(held: &mut Held, change: &Renaming) -> Result<(), Failed> {
    match change.moving(&held.catalog)? {
        None => turn(held, |catalog| change.done(catalog)),
        // Rows are changed with the name, which only a site does.
        Some(_) => Err(Failed::Undefined),
    }
}

fn make(held: &mut Held, rows: Rows, table: &Table) -> Result<(), Failed> {
    held.catalog = held.catalog.declare(rows, table)?;
    settle(held, rows, table.keys())
}

fn widen(held: &mut Held, rows: Rows, (column, more): (&Column, &More)) -> Result<(), Failed> {
    held.catalog = held.catalog.widen(rows, (column, &occasion()), more)?;
    settle(held, rows, &more.keys)
}

fn refer(held: &mut Held, rows: Rows, reference: &Reference) -> Result<(), Failed> {
    held.catalog = held.catalog.refer(rows, reference)?;
    settle(held, rows, &[])
}

fn require(held: &mut Held, rows: Rows, condition: &Condition) -> Result<(), Failed> {
    held.catalog = held.catalog.require(rows, condition)?;
    settle(held, rows, &[])
}

fn prove(held: &mut Held, rows: Rows, name: &Name) -> Result<(), Failed> {
    held.catalog = held.catalog.prove(rows, name, Binds::All)?;
    settle(held, rows, &[])
}

fn alter(held: &mut Held, rows: Rows, altered: &Alteration) -> Result<(), Failed> {
    held.catalog = held.catalog.alter(rows, altered)?;
    if held.catalog.table(rows).is_some_and(Table::is_settled) {
        held.mark = held.catalog.mark();
        return Ok(());
    }
    settle(held, rows, &[])
}

fn bind(held: &mut Held, rows: Rows, key: &Key, there: Option<&Name>) -> Result<(), Failed> {
    let table = held.catalog.table(rows);
    let lax = table.into_iter().flat_map(|table| table.lax(key));
    let lax: Vec<_> = lax
        .map(|column| Alteration::new([column.clone(), column.required()]))
        .collect();
    for altered in &lax {
        alter(held, rows, altered)?;
    }
    if let Some(index) = there {
        held.catalog = adopted(&held.catalog, (rows, key), index)?;
        held.mark = held.catalog.mark();
        return Ok(());
    }
    match held.catalog.bind(rows, key) {
        Ok(_) | Err(Undeclared::Unkept(_)) => {}
        Err(error) => return Err(error.into()),
    }
    let of = (rows.carriers(), key.by().clone());
    index(held, key.name(), of, key.sharing())?;
    held.catalog = held.catalog.bind(rows, key)?;
    held.mark = held.catalog.mark();
    Ok(())
}

fn unbind(held: &mut Held, rows: Rows, name: &Name) -> Result<(), Failed> {
    held.catalog = held.catalog.unbind(rows, name)?;
    unindex(held, &held.catalog.leaving(rows));
    serve(held)
}

fn drop_index(held: &mut Held, name: &Name, finds: Option<Finds>) -> Result<(), Failed> {
    let id = held.catalog.index_called(name, finds);
    let id = id.ok_or_else(|| Unindexed::Unknown(name.clone()))?;
    held.catalog.is_free(id, name)?;
    held.catalog = held.catalog.release(id, name)?;
    let released = held.catalog.indexes().get(id);
    if released.is_some_and(|index| index.phase() < Phase::Leaving) {
        return Ok(());
    }
    unindex(held, &[id]);
    serve(held)
}

/// Has the table of `rows` hold, whose `keys` are new.
fn settle(held: &mut Held, rows: Rows, keys: &[Key]) -> Result<(), Failed> {
    for key in keys {
        let of = (rows.carriers(), key.by().clone());
        index(held, key.name(), of, key.sharing())?;
    }
    serve(held)?;
    let catalog = &held.catalog;
    let adapted = match rows {
        Rows::Nodes(_) => now(adapt(
            (&*held, &Room::default()),
            (catalog, rows),
            Part::Nodes(&held.nodes),
        )),
        Rows::Edges(label) => {
            let ends = now(ends_from((&*held, &Room::default()), label, &held.nodes))?;
            let ends: Vec<_> = ends.into_iter().collect();
            now(adapt(
                (&*held, &Room::default()),
                (catalog, rows),
                Part::Edges(&ends),
            ))
        }
    };
    let (changes, _staying) = adapted?.into_changes();
    make_true(held, &changes)?;
    held.catalog = held.catalog.settle(rows, since(&held.catalog, rows))?;
    held.mark = held.catalog.mark();
    Ok(())
}

/// Has an index find the rows that name others by each reference.
fn serve(held: &mut Held) -> Result<(), Failed> {
    for _ in 0..held.catalog.unserved().len() {
        let unserved = held.catalog.unserved().into_iter().next();
        if let Some((rows, reference)) = unserved.map(|(rows, one)| (rows, one.clone())) {
            let (catalog, id) = held.catalog.serve(rows, &reference)?;
            build(held, rows.carriers(), (&catalog, id))?;
        }
    }
    let is_done = held.catalog.unserved().is_empty();
    is_done.then_some(()).ok_or(Failed::Undefined)
}

/// Makes the index `name` of what `of` carry, by some properties.
fn index(
    held: &mut Held,
    name: &Name,
    (of, extent): (Carriers, impl Into<IndexExtent>),
    finds: impl Into<Finds>,
) -> Result<(), Failed> {
    let (catalog, id) = held.catalog.index(name, (of, extent), finds)?;
    build(held, of, (&catalog, id))
}

/// Has the index `id` of `catalog` hold all that `of` carry.
fn build(held: &mut Held, of: Carriers, (catalog, id): (&Catalog, IndexId)) -> Result<(), Failed> {
    let Some(building) = catalog.building(id)? else {
        held.catalog = catalog.clone();
        return Ok(());
    };
    let changes = match of {
        Carriers::Nodes(_) => now(fill(
            (&*held, &Room::default()),
            (catalog, building),
            &held.nodes,
        ))?,
        carriers @ (Carriers::Edges(_) | Carriers::EdgesAt(..)) => {
            let edges = now(numbered_edges(
                (&*held, &Room::default()),
                carriers,
                &held.nodes,
            ))?;
            now(fill_edges(
                (&*held, &Room::default()),
                (&held.catalog, building),
                &edges,
            ))?
        }
    };
    make_true(held, &changes)?;
    held.catalog = catalog.advance(id, Phase::Ready)?;
    held.mark = held.catalog.mark();
    unindex(held, &held.catalog.spared(of));
    Ok(())
}

fn narrow(held: &mut Held, rows: Rows, column: &Column) -> Result<(), Failed> {
    held.catalog = held.catalog.narrow(rows, column.property())?;
    unindex(held, &held.catalog.leaving(rows));
    serve(held)
}

fn drop_table(held: &mut Held, rows: Rows, dependents: Dependents) -> Result<(), Failed> {
    held.catalog = held.catalog.leave(rows)?;
    let mut draft = Draft::of(&*held, &held.catalog);
    now(draft.empty(&BTreeMap::from([(rows, Whereabouts::Graph)]), dependents))?;
    let changes = now(draft.conclude())?;
    make_true(held, &changes)?;
    held.catalog = held.catalog.undeclare(rows, since(&held.catalog, rows))?;
    unindex(held, &held.catalog.leaving(rows));
    serve(held)
}

/// Has the indexes `all` gone.
fn unindex(held: &mut Held, all: &[IndexId]) {
    for id in all {
        for phase in [Phase::Leaving, Phase::Gone] {
            held.catalog = held.catalog.advance(*id, phase).unwrap();
        }
        held.catalog = held.catalog.forget(*id).unwrap();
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
pub(super) fn since(catalog: &Catalog, rows: Rows) -> Mark {
    catalog.table(rows).unwrap().since()
}
