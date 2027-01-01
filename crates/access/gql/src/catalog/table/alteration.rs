//! What a column of a table becomes, and what of tables is called otherwise.

pub(crate) mod recounting;
pub(crate) mod remaking;
pub(crate) mod renaming;
pub(crate) mod step;
#[cfg(test)]
pub(crate) mod tests;

use oleaph_data::{PropertyId, Record};

use super::constraint::condition::Condition;
use super::constraint::trigger;
use super::rows::Owner;
use super::sequence::Sequence;
use super::{Column, Rows, Tables, Undeclared};
use crate::catalog::Catalog;
use crate::catalog::index::by::By;
use crate::catalog::mark::Mark;
use crate::catalog::name::Name;
use crate::catalog::source::Clause;

/// A column as it is and as it is to be, with the conditions that say
/// something else once it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Alteration {
    before: Face,
    after: Face,
    /// What rows have in it from then on, by what they had in all columns.
    by: Option<Clause>,
}

/// One side of an alteration.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Face {
    column: Column,
    conditions: Vec<Condition>,
}

impl Alteration {
    /// The one in which the first of two columns is to be the second, and no
    /// condition says anything else of it.
    #[must_use]
    pub fn new([before, after]: [Column; 2]) -> Self {
        let plain = |column| Face {
            column,
            conditions: Vec::new(),
        };
        Self {
            before: plain(before),
            after: plain(after),
            by: None,
        }
    }

    /// It, where rows come to have what `by` says of what they have before.
    pub(crate) fn worked(self, by: Clause) -> Self {
        let by = Some(by);
        Self { by, ..self }
    }

    /// What rows come to have in the column, if that is not what they have as it is.
    pub(crate) const fn by(&self) -> Option<&Clause> {
        self.by.as_ref()
    }

    /// Whether rows are to have something else in the column first than as it is.
    #[must_use]
    pub const fn is_worked(&self) -> bool {
        self.by.is_some()
    }

    /// It, where the first of each two `conditions` is to be the second as well.
    pub(crate) fn saying(mut self, conditions: Vec<[Condition; 2]>) -> Self {
        for [before, after] in conditions {
            self.before.conditions.push(before);
            self.after.conditions.push(after);
        }
        self
    }

    /// The one that takes it back.
    #[must_use]
    pub fn back(&self) -> Self {
        Self {
            before: self.after.clone(),
            after: self.before.clone(),
            by: None,
        }
    }

    /// The column as it is.
    #[must_use]
    pub const fn before(&self) -> &Column {
        &self.before.column
    }

    /// The column as it is to be.
    #[must_use]
    pub const fn after(&self) -> &Column {
        &self.after.column
    }

    /// The conditions that are to be in place of those of the same names.
    pub(super) fn conditions(&self) -> &[Condition] {
        &self.after.conditions
    }
}

/// A column of a table that is called otherwise. What rows have in it lies under
/// a property that goes by its name, so that it is to lie under another.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Moving {
    rows: Rows,
    from: PropertyId,
    to: PropertyId,
}

impl Moving {
    /// That of the column `of` some rows to the property `to`.
    pub(crate) const fn new((rows, from): Owner, to: PropertyId) -> Self {
        Self { rows, from, to }
    }

    /// The rows of the table.
    #[must_use]
    pub const fn rows(self) -> Rows {
        self.rows
    }

    /// The property of the column before, and the one now.
    pub(crate) const fn properties(self) -> [PropertyId; 2] {
        [self.from, self.to]
    }

    /// The sequence of the column's own in the first of two catalogs, and in the
    /// second, where it is so.
    #[must_use]
    pub fn sequences(self, [held, now]: [&Catalog; 2]) -> Option<[Sequence; 2]> {
        let own = |catalog: &Catalog, property| {
            let column = catalog.table(self.rows)?.column(property)?;
            column.sequence(self.rows)
        };
        Some([own(held, self.from)?, own(now, self.to)?])
    }

    /// What goes `by` some properties of the rows, now.
    pub(crate) fn by(self, by: &By) -> By {
        By::over(by, |property| self.under(*property))
    }

    /// What is under `property` of a row, now.
    fn under(self, property: PropertyId) -> PropertyId {
        if property == self.from {
            self.to
        } else {
            property
        }
    }

    /// The same of any rows, which may be others.
    fn by_of(self, (rows, by): (Rows, &By)) -> By {
        if rows == self.rows {
            self.by(by)
        } else {
            by.clone()
        }
    }

    /// What a row keeps now that kept `record`; `None` when that is the same.
    pub(crate) fn record(self, record: &Record) -> Option<Record> {
        let value = record.get(self.from)?;
        // It takes no more than before.
        record.without(self.from).with(self.to, value).ok()
    }
}

/// `tables`, where the key, the reference or the condition with the first of
/// `names` in the table of `rows`, called `table`, has the second.
///
/// # Errors
///
/// [`Undeclared::Missing`], [`Undeclared::Busy`], [`Undeclared::NoKey`] and
/// [`Undeclared::KeyExists`].
pub(in crate::catalog) fn recalled(
    tables: &Tables,
    (rows, table): (Rows, &Name),
    [name, now]: [&Name; 2],
) -> Result<Tables, Undeclared> {
    let mut next = tables.settled_one(rows, table)?.clone();
    if next.has(now) {
        return Err(Undeclared::KeyExists(now.clone()));
    }
    if !next.has(name) {
        return Err(Undeclared::NoKey(name.clone()));
    }
    for key in &mut next.keys {
        if key.name() == name {
            *key = key.called(now.clone());
        }
    }
    for reference in &mut next.references {
        if reference.name() == name {
            *reference = reference.called(now.clone());
        }
    }
    for condition in &mut next.conditions {
        if condition.name() == name {
            *condition = condition.called(now.clone());
        }
    }
    Ok(tables.having(rows, next))
}

/// `tables` from the catalog of `since` on, where a column of one, called `table`,
/// is as `moving` says: also in the keys, the references of all tables, and the
/// sequences that belong to it. The conditions stay as they are.
///
/// # Errors
///
/// [`Undeclared::Missing`] and [`Undeclared::Busy`].
pub(in crate::catalog) fn moved(
    tables: &Tables,
    (moving, names): (Moving, ([&Name; 2], &Name)),
    since: Mark,
) -> Result<Tables, Undeclared> {
    let mut own = tables.settled_one(moving.rows(), names.1)?.clone();
    let [from, to] = moving.properties();
    let mut recalled = Vec::new();
    for column in &mut own.columns {
        if column.property() == from {
            let moved = column.moved(to, since);
            recalled.push([std::mem::replace(column, moved.clone()), moved]);
        }
    }
    for key in &mut own.keys {
        *key = key.over(moving.by(key.by()));
    }
    own.since = since;
    trigger::moved(&mut own, [from, to], names)?;
    let mut next = tables.having(moving.rows(), own);
    for (rows, other) in &mut next.held {
        for reference in &mut other.references {
            let named = Rows::Nodes(reference.to());
            let [by, key] = [(*rows, reference.by()), (named, reference.key())];
            *reference = reference.over(moving.by_of(by), moving.by_of(key));
        }
    }
    next.sequences = next
        .sequences
        .handed([from, to].map(|property| (moving.rows(), property)));
    recalled.iter().try_fold(next, |next, both| {
        next.counting_on(moving.rows(), both.each_ref())
    })
}
