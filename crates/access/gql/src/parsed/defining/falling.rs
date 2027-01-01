//! What falls with something that a statement takes away.

use leaph_sql::schema::OnExisting;

use super::{IndexChange, TableChange, Target, emptied, plain};
use crate::catalog::Catalog;
use crate::catalog::name::Name;
use crate::catalog::table::undeclared::{Caller, Reliance, Sort, Thing};
use crate::catalog::table::{Rows, Undeclared};

/// How many things are looked for at most that need one.
const MOST: usize = 4_096;

/// What a statement takes away, and what needs that.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fallout {
    of: Taken,
    needs: Vec<Reliance>,
}

/// What there is to say of a statement that did as it was told.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Remark {
    /// Some of it was done already, as this says of the names in it.
    Skipped(Undeclared, Target),
    /// More went than it says.
    Fell(Fallout),
}

/// What a statement takes away.
#[derive(Debug, Clone, PartialEq, Eq)]
#[expect(clippy::exhaustive_enums, reason = "there is no fourth")]
pub enum Taken {
    /// This.
    One(Thing),
    /// Several things.
    Several,
    /// All rows of some tables, which stay.
    Rows,
}

impl Fallout {
    /// What is taken away.
    #[must_use]
    pub const fn of(&self) -> &Taken {
        &self.of
    }

    /// What needs that, or something that does, each after what it needs.
    #[must_use]
    pub fn needs(&self) -> &[Reliance] {
        &self.needs
    }

    /// That tables which need one another go with the rows of others, as `needs` says.
    pub(super) const fn of_rows(needs: Vec<Reliance>) -> Self {
        Self {
            of: Taken::Rows,
            needs,
        }
    }

    /// What needs what the statement `named` takes away by the numbers of `catalog`.
    pub(super) fn new(named: Vec<TableChange>, catalog: &Catalog) -> Self {
        let of = match named.as_slice() {
            [one] => subject(one, catalog).map_or(Taken::Several, Taken::One),
            _ => Taken::Several,
        };
        let mut falling = Falling {
            catalog: catalog.clone(),
            waiting: named.clone(),
            named,
            needs: Vec::new(),
        };
        while let Some(next) = falling.waiting.pop() {
            falling.take(&next);
        }
        Self {
            of,
            needs: falling.needs,
        }
    }
}

/// What was found so far to need what a statement takes away.
struct Falling {
    /// What there is without what went.
    catalog: Catalog,
    /// What the statement takes away by itself.
    named: Vec<TableChange>,
    /// That of it which nobody took yet, the next one last.
    waiting: Vec<TableChange>,
    needs: Vec<Reliance>,
}

impl Falling {
    /// Takes away what `change` does, and all that needs it first.
    fn take(&mut self, change: &TableChange) {
        let Some(on) = needed(change, &self.catalog) else {
            return;
        };
        for _ in 0..MOST {
            let why = match change.taken(&self.catalog) {
                Ok(next) => {
                    self.catalog = next;
                    return;
                }
                Err(why) => why,
            };
            let mut waiting = self.waiting.iter();
            let first = waiting.position(|other| other.goes_first(&why, &self.catalog));
            if let Some(first) = first {
                let first = self.waiting.remove(first);
                self.take(&first);
            } else if self.release(change, &on, &why).is_none() {
                return;
            }
        }
    }

    /// Has what needs what `change` takes away, as `why` says, do without; `None` when it
    /// cannot. That is `on` for people.
    fn release(&mut self, change: &TableChange, on: &Thing, why: &Undeclared) -> Option<()> {
        if let Undeclared::Referred(rows, name) = why {
            if !self.named.iter().any(|named| named.is_of_table(*rows)) {
                let table = self.catalog.called(*rows);
                let what = Thing::Constraint(plain(name, &self.catalog), table);
                self.needing(what, on);
            }
            self.catalog = self.catalog.unbind(*rows, name).ok()?;
            return Some(());
        }
        if let Undeclared::Numbering(name) = why {
            return self.uncounted(name);
        }
        if let Undeclared::Housing(name, _) = why {
            self.emptied(name, on);
            return None;
        }
        let gone = change.needing(why, &self.catalog)?;
        if let (Undeclared::Speaking(_), TableChange::Drop(rows, ..)) = (why, change) {
            // It is the type of the rows that it goes by.
            self.goes(&gone, &Thing::Whole(Sort::Type, self.catalog.called(*rows)));
            self.take(&gone);
            return Some(());
        }
        if let (Undeclared::Calling(Caller::Default((rows, property))), TableChange::Alter(_, to)) =
            (why, &gone)
        {
            let column = self.catalog.property_called(*property);
            self.needing(Thing::Default(column, self.catalog.called(*rows)), on);
            self.catalog = self.catalog.alter(*rows, to).ok()?;
            return Some(());
        }
        if let (Undeclared::Calling(Caller::Rules(_, rule)), TableChange::Relabel(to)) =
            (why, &gone)
        {
            self.needing(Thing::Rule(rule.clone()), on);
            self.catalog = to.begun(&self.catalog).ok()?;
            return Some(());
        }
        self.goes(&gone, on);
        self.take(&gone);
        Some(())
    }

    /// Has the columns that count with the sequence called `name` do without; `None` when
    /// one has it for its own, which needs it for good.
    fn uncounted(&mut self, name: &Name) -> Option<()> {
        let sequence = Thing::Whole(Sort::Sequence, name.clone());
        for what in counting(name, &self.catalog) {
            self.needing(what, &sequence);
        }
        self.catalog = self.catalog.unnumber(name);
        counting(name, &self.catalog).is_empty().then_some(())
    }

    /// Takes away all that is in the schema called `name`, which is `on` for people.
    fn emptied(&mut self, name: &Name, on: &Thing) {
        let inner = emptied(&[name.to_string()], &self.catalog).unwrap_or_default();
        let inner = inner
            .into_iter()
            .filter(|one| !is_owned(one, &self.catalog));
        let inner: Vec<_> = inner.collect();
        for one in &inner {
            self.goes(one, on);
        }
        self.named.extend(inner.iter().cloned());
        for one in &inner {
            self.take(one);
        }
    }

    /// Notes that what `change` takes away goes for it needs what is `on`.
    fn goes(&mut self, change: &TableChange, on: &Thing) {
        if let Some(what) = subject(change, &self.catalog) {
            self.needing(what, on);
        }
    }

    /// Notes that `what` needs what is `on`, unless it is known to go already.
    fn needing(&mut self, what: Thing, on: &Thing) {
        if !self.needs.iter().any(|need| *need.what() == what) {
            self.needs.push(Reliance::new(what, on.clone()));
        }
    }
}

/// What `change` takes away of what `catalog` has, for people.
fn subject(change: &TableChange, catalog: &Catalog) -> Option<Thing> {
    Some(match change {
        TableChange::Drop(rows, ..) => Thing::Whole(sort(*rows, catalog)?, catalog.called(*rows)),
        TableChange::Narrow(rows, column, ..) => Thing::Column(
            catalog.property_called(column.property()),
            catalog.called(*rows),
        ),
        TableChange::Unbind(rows, name, ..) => {
            Thing::Constraint(plain(name, catalog), catalog.called(*rows))
        }
        TableChange::Astray(why, _) => {
            let Undeclared::Numbering(name) = why else {
                return None;
            };
            Thing::Whole(Sort::Sequence, name.clone())
        }
        TableChange::Uncount(name, ..) => Thing::Whole(Sort::Sequence, name.clone()),
        TableChange::Unshow(name, ..) => Thing::Whole(Sort::View, name.clone()),
        TableChange::Unteach(callee, ..) => Thing::Function(callee.clone()),
        TableChange::Untrigger(rows, name, ..) => {
            Thing::Trigger(name.clone(), catalog.called(*rows))
        }
        TableChange::Unenumerate(name, ..) => Thing::Whole(Sort::Type, name.clone()),
        TableChange::Unhouse(name, ..) => Thing::Whole(Sort::Schema, name.clone()),
        TableChange::Index(IndexChange::Drop { name, .. }) => {
            Thing::Whole(Sort::Index, name.clone())
        }
        TableChange::Make(..)
        | TableChange::Widen(..)
        | TableChange::Alter(..)
        | TableChange::Bind(..)
        | TableChange::Refer(..)
        | TableChange::Require(..)
        | TableChange::Prove(..)
        | TableChange::Adopt(..)
        | TableChange::Index(IndexChange::Make { .. })
        | TableChange::Count(..)
        | TableChange::Own(..)
        | TableChange::Restart(..)
        | TableChange::Recount(_)
        | TableChange::Show(..)
        | TableChange::Teach(..)
        | TableChange::Trigger(..)
        | TableChange::Fill(..)
        | TableChange::Blank(_)
        | TableChange::Enumerate(..)
        | TableChange::Confine(..)
        | TableChange::Relabel(_)
        | TableChange::Rename(_)
        | TableChange::House(..)
        | TableChange::Empty(..)
        | TableChange::Remark(..) => return None,
    })
}

/// What others need of what `change` takes away: the index of a key.
fn needed(change: &TableChange, catalog: &Catalog) -> Option<Thing> {
    if let TableChange::Unbind(_, name, ..) = change {
        return Some(Thing::Whole(Sort::Index, name.clone()));
    }
    subject(change, catalog)
}

/// What needs the sequence called `name` in `catalog`: the column that numbers its rows
/// with it by itself, and each that has its next number as default.
fn counting(name: &Name, catalog: &Catalog) -> Vec<Thing> {
    let Some(sequence) = catalog.sequence(name.as_str()) else {
        return Vec::new();
    };
    let tables = catalog.each_table();
    let columns = tables.flat_map(|(rows, table)| {
        let columns = table.columns().iter();
        columns.filter_map(move |column| {
            let called = || catalog.property_called(column.property());
            if column.sequence(rows) == Some(sequence) {
                Some(Thing::Column(called(), catalog.called(rows)))
            } else {
                let counts = column.counts_by(sequence);
                counts.then(|| Thing::Default(called(), catalog.called(rows)))
            }
        })
    });
    columns.collect()
}

/// Whether `change` takes a sequence of `catalog` away that goes with a column.
fn is_owned(change: &TableChange, catalog: &Catalog) -> bool {
    let TableChange::Uncount(name, ..) = change else {
        return false;
    };
    let mut free = catalog.separate();
    !free.any(|(other, separate)| other == name && separate.owner().is_none())
}

/// What there is to say where a statement that is to make a table called `name` leaves
/// what `catalog` has of that name, as `existing` says.
pub(super) fn kept(name: &str, existing: OnExisting, catalog: &Catalog) -> Option<Remark> {
    let name = Name::new(name).ok()?;
    let _there = sort_called(&name, catalog)?;
    let kept = Remark::Skipped(Undeclared::Exists(name), Target::Other);
    (existing == OnExisting::Keep).then_some(kept)
}

/// What sort of thing the table of `rows` is, if `catalog` has it.
fn sort(rows: Rows, catalog: &Catalog) -> Option<Sort> {
    let table = catalog.table(rows)?;
    Some(if table.openness().is_of_query() {
        Sort::Materialized
    } else {
        Sort::Table
    })
}

/// What sort of thing `catalog` has that is called `name`, of those of which only one
/// may have a name.
pub(super) fn sort_called(name: &Name, catalog: &Catalog) -> Option<Sort> {
    let table = catalog.rows_called(name);
    let view = || catalog.view(name).map(|_| Sort::View);
    let index = || catalog.index_called(name, None).map(|_| Sort::Index);
    let sequence = || catalog.sequence(name.as_str()).map(|_| Sort::Sequence);
    let table = table.and_then(|rows| sort(rows, catalog));
    table.or_else(view).or_else(index).or_else(sequence)
}
