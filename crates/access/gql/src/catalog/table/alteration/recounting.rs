//! A sequence that counts otherwise from some point on.
//!
//! How far one came goes by its steps, so that one of other steps is another
//! sequence, which goes on from the last number of the one before. Whoever asks
//! that for a number hears that it is gone.

use leaph_gql::ast::ValueType;
use leaph_sql::schema::Steps;

use crate::catalog::Catalog;
use crate::catalog::mark::Mark;
use crate::catalog::name::Name;
use crate::catalog::source::Source;
use crate::catalog::table::comment::Subject;
use crate::catalog::table::rows::Owner;
use crate::catalog::table::sequence::{Resume, Sequence};
use crate::catalog::table::{Tables, Undeclared};

/// How the sequence of a name is to count.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Recounting {
    name: Name,
    kind: Option<Source<ValueType>>,
    steps: Steps,
    restart: Option<i64>,
}

impl Recounting {
    /// The one called `name` by `steps`, with numbers of the type `kind` if that is
    /// given, from `restart` on, or else after the last that it gave.
    pub(crate) fn new(
        (name, kind): (Name, Option<Source<ValueType>>),
        steps: Steps,
        restart: Option<i64>,
    ) -> Self {
        Self {
            name,
            kind,
            steps,
            restart,
        }
    }

    /// The catalog after `held`, in which it does, with the sequence that was there and the
    /// one in its place.
    ///
    /// # Errors
    ///
    /// [`Undeclared::NoSequence`], and [`Undeclared::Busy`] while its table is
    /// changed.
    pub fn done(&self, held: &Catalog) -> Result<(Catalog, [Sequence; 2]), Undeclared> {
        let none = || Undeclared::NoSequence(self.name.clone());
        let of = |catalog: &Catalog| catalog.sequence(self.name.as_str()).ok_or_else(none);
        let before = of(held)?;
        let next = self.counted(held, &before)?;
        let now = of(&next)?;
        Ok((next, [before, now]))
    }

    /// The catalog after `held`, in which the sequence that was `before` counts as it says.
    fn counted(&self, held: &Catalog, before: &Sequence) -> Result<Catalog, Undeclared> {
        if let Some(column) = before.column() {
            let by = (self.steps, held.mark().next());
            let tables = |tables: &_| in_column(tables, (&self.name, column), by);
            // Whoever writes a row has to know of it.
            return held.recolumned((column.0, [column.1; 2]), tables, Clone::clone);
        }
        let by = (self.steps, held.version().saturating_add(1));
        let tables = |tables: &_| by_itself(tables, (&self.name, self.kind.as_ref()), by);
        let it = &Subject::Sequence(self.name.clone());
        held.turned([it, it], tables, |indexes| Ok(indexes.clone()))
    }

    /// What is to be kept of the second of two sequences, where this was `kept` of the
    /// first.
    ///
    /// # Errors
    ///
    /// The number that it would go on from, when the second never has that.
    pub fn kept(&self, [before, now]: [&Sequence; 2], kept: i64) -> Result<i64, i64> {
        match self.restart {
            None => before.onto(now, kept),
            Some(first) if now.admits(first) => Ok(now.kept(first, Resume::With)),
            Some(first) => Err(first),
        }
    }
}

/// `tables`, where the sequence called `name`, which is there by itself, counts by `steps` from
/// the catalog of `version` on, and has numbers of the type `kind` if that is given.
fn by_itself(
    tables: &Tables,
    (name, kind): (&Name, Option<&Source<ValueType>>),
    (steps, version): (Steps, u64),
) -> Result<Tables, Undeclared> {
    let none = || Undeclared::NoSequence(name.clone());
    let held = tables.sequence_named(name).ok_or_else(none)?;
    let (name, separate) = tables.separate_named(name).ok_or_else(none)?;
    let mut next = tables.counting(name, &separate.stepping(kind, steps), version);
    let now = next.sequence_named(name);
    next.recount(held, now);
    Ok(next)
}

/// `tables`, where the sequence of a column, which is called `name`, counts by `steps` from the
/// catalog that comes with `since` on. The table of the column comes to be another.
fn in_column(
    tables: &Tables,
    (name, (rows, property)): (&Name, Owner),
    (steps, since): (Steps, Mark),
) -> Result<Tables, Undeclared> {
    let mut table = tables.settled_one(rows, name)?.clone();
    let mut both = None;
    for column in &mut table.columns {
        if column.property() == property {
            let next = column.clone().stepping(steps, since);
            both = Some([std::mem::replace(column, next.clone()), next]);
        }
    }
    table.since = since;
    let next = tables.having(rows, table);
    let both = both.ok_or_else(|| Undeclared::NoSequence(name.clone()))?;
    next.counting_on(rows, both.each_ref())
}
