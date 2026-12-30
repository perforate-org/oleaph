//! Sequences as statements declare them, change them and drop them.

use leaph_sql::SqlError;
use leaph_sql::schema::{
    AlterSequence, ColumnChange, CreateSequence, Dropped, Owner as Written, Recount, SequenceChange,
};

use super::{TableChange, Unfit, Unmade, column, dependents, existing, missing, name, refused};
use crate::catalog::Catalog;
use crate::catalog::name::Name;
use crate::catalog::source::Source;
use crate::catalog::table::alteration::recounting::Recounting;
use crate::catalog::table::rows::Owner;
use crate::catalog::table::sequence::{Separate, Sequence};
use crate::catalog::table::{Column, Rows, Undeclared};

/// What `create` makes.
pub(super) fn made(create: &CreateSequence, catalog: &Catalog) -> Result<TableChange, Unmade> {
    let owner = create.owner().map(|owner| owning(owner, catalog));
    let kind = Source::new(create.value_type());
    let separate = Separate::new(
        kind.ok_or_else(|| refused("a sequence of this type"))?,
        create.steps(),
        owner.transpose()?,
    );
    let otherwise = existing(create.existing());
    Ok(TableChange::Count(
        name(create.name())?,
        separate,
        otherwise,
    ))
}

/// What the change at `place` of those that `alter` makes comes to.
pub(super) fn altered(
    alter: &AlterSequence,
    place: usize,
    catalog: &Catalog,
) -> Result<TableChange, Unmade> {
    let name = name(alter.name())?;
    let Some(sequence) = catalog.sequence(alter.name()) else {
        let gone = Undeclared::NoSequence(name);
        return Ok(TableChange::Astray(gone, missing(alter.missing())));
    };
    match alter.changes().get(place) {
        Some(SequenceChange::Restart(first)) => {
            let first = first.unwrap_or_else(|| sequence.steps().start());
            Ok(TableChange::Restart(sequence, first))
        }
        Some(SequenceChange::Count(count)) => recounted((name, sequence), count, catalog),
        Some(SequenceChange::Owner(_)) if !sequence.is_kept() => {
            Err(refused("another owner of the sequence that a column has of its own").into())
        }
        Some(SequenceChange::Owner(owner)) => {
            let owner = owner.as_ref().map(|owner| owning(owner, catalog));
            Ok(TableChange::Own(name, owner.transpose()?))
        }
        _ => Err(refused("this change of a sequence").into()),
    }
}

/// What `drop` drops with the sequence `name`.
pub(super) fn dropped(
    name: Name,
    drop: &Dropped,
    catalog: &Catalog,
) -> Result<TableChange, Unmade> {
    let sequence = catalog.sequence(name.as_str());
    if sequence.is_some_and(|sequence| !sequence.is_kept()) {
        // It goes with its column alone.
        return Err(Undeclared::Numbering(name).into());
    }
    let dependents = dependents(drop.dependents());
    Ok(TableChange::Uncount(
        name,
        dependents,
        missing(drop.missing()),
    ))
}

/// What becomes of the sequence of `column` of the table of `rows`, if what `change` says is
/// of that alone.
pub(super) fn restarted(
    (rows, column): (Rows, &Column),
    change: &ColumnChange,
    catalog: &Catalog,
) -> Option<Result<TableChange, Unmade>> {
    let own = || {
        let own = column.sequence_name().zip(column.sequence(rows));
        let own = own.filter(|_| column::is_identity(column));
        own.ok_or_else(|| Unmade::from(refused(column::NO_IDENTITY)))
    };
    if let ColumnChange::Restart(first) = change {
        return Some(own().map(|(_, sequence)| {
            let first = first.unwrap_or_else(|| sequence.steps().start());
            TableChange::Restart(sequence, first)
        }));
    }
    let ColumnChange::Count(count) = change else {
        return None;
    };
    Some(own().and_then(|(name, sequence)| recounted((name.clone(), sequence), count, catalog)))
}

/// How the sequence called `name` counts from now on as `count` says.
fn recounted(
    (name, sequence): (Name, Sequence),
    count: &Recount,
    catalog: &Catalog,
) -> Result<TableChange, Unmade> {
    let mut separate = catalog.separate();
    let separate = separate.find(|(_, separate)| separate.sequence() == sequence);
    let of = sequence.column();
    let own = of.and_then(|(rows, property)| catalog.table(rows)?.column(property));
    let kind = separate.map(|(_, separate)| separate.kind());
    let kind = kind.or_else(|| own.map(Column::kind));
    let kind = kind.ok_or_else(|| Undeclared::NoSequence(name.clone()))?;
    let steps = count.steps(sequence.steps(), kind);
    let steps = steps.map_err(|why| Unfit::from(SqlError::Sequence(why)))?;
    let now = count.value_type().map(|now| {
        let now = Source::new(now);
        now.ok_or_else(|| refused("a sequence of this type"))
    });
    let now = now.transpose()?;
    let recounting = Recounting::new((name, now), steps, count.restart(steps));
    Ok(TableChange::Recount(Box::new(recounting)))
}

/// The column that `owner` names.
fn owning(owner: &Written, catalog: &Catalog) -> Result<Owner, Unmade> {
    let (table, column) = (name(owner.table())?, name(owner.column())?);
    if let Some(of) = catalog.column_called(&table, &column) {
        return Ok(of);
    }
    Err(match catalog.rows_called(&table) {
        Some(_) => Undeclared::NoColumn(column).into(),
        None => Undeclared::Missing(table).into(),
    })
}
