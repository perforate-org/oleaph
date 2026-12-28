//! What the log told of since it was last applied.

use std::collections::BTreeMap;

use crate::rows::key::Key;
use crate::rows::value::Kind;
use crate::rows::{Row, Told};
use crate::seen::snapshot::{Snapshot, TransactionId};
use crate::seen::touched::Touched;
use crate::table::{Table, Telling};
use crate::trouble::Trouble;
use crate::wire::change::{Cell, Change, Layout};
use crate::wire::log::{Lsn, Sent};

/// How many documents a batch changes at most, and about how many bytes of
/// the log it is of.
const FULL: (usize, usize) = (2000, 4 << 20);

/// What becomes of a document.
#[derive(Debug)]
pub(super) enum Fate {
    /// There is none.
    Gone,
    /// It is of this row, whose key is this.
    Row(Key, Row),
    /// The row of this key changed, and only the database says to what.
    Unsaid(Key),
}

/// What was gathered.
#[derive(Debug)]
pub(super) struct Gathered {
    start: Start,
    fates: BTreeMap<String, Fate>,
    changes: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Start {
    #[default]
    AsItWas,
    Emptied,
}

impl Gathered {
    /// Whether nothing of what was there before is left.
    pub(super) fn is_emptied(&self) -> bool {
        self.start == Start::Emptied
    }

    /// How many changes it is of.
    pub(super) const fn changes(&self) -> u64 {
        self.changes
    }

    /// What becomes of each document that was changed, by its id.
    pub(super) fn into_fates(self) -> BTreeMap<String, Fate> {
        self.fates
    }
}

/// Reads the log.
#[derive(Debug)]
pub(super) struct Batch {
    /// Whether the table was emptied before the rest.
    start: Start,
    fates: BTreeMap<String, Fate>,
    changes: u64,
    /// How long the messages were.
    bytes: usize,
    /// How rows are laid out in the log.
    columns: Vec<(String, Kind)>,
    telling: Telling,
    /// The layout that was last told, if it is not as the table was when it
    /// was looked at, nor looked at since.
    strange: Option<Layout>,
    /// The transaction whose changes are told.
    open: Option<TransactionId>,
    /// Up to where the database sent all there is, if nothing came since.
    reached: Option<Lsn>,
}

impl Batch {
    /// An empty one.
    pub(super) const fn new() -> Self {
        Self {
            start: Start::AsItWas,
            fates: BTreeMap::new(),
            changes: 0,
            bytes: 0,
            // Rows come after their layout.
            columns: Vec::new(),
            telling: Telling::Keys,
            strange: None,
            open: None,
            reached: None,
        }
    }

    pub(super) fn is_full(&self) -> bool {
        let (documents, bytes) = FULL;
        self.fates.len() >= documents || self.bytes >= bytes
    }

    /// Takes out what was gathered.
    pub(super) fn empty(&mut self) -> Gathered {
        self.bytes = 0;
        Gathered {
            start: std::mem::take(&mut self.start),
            fates: std::mem::take(&mut self.fates),
            changes: std::mem::take(&mut self.changes),
        }
    }

    /// Up to where the log has nothing that was not gathered.
    pub(super) const fn reached(&self) -> Option<Lsn> {
        self.reached
    }

    /// Whether rows came that are laid out as the table was not when it was
    /// last looked at.
    pub(super) const fn is_laid_out_otherwise(&self) -> bool {
        self.strange.is_some()
    }

    /// The table was looked at, and is `table`.
    pub(super) fn lay_out(&mut self, table: &Table) {
        if let Some(layout) = self.strange.take() {
            (self.columns, self.telling) = table.laid_out(&layout);
        } else {
            // Until the log says how, only the keys of its rows are sure.
            self.telling = Telling::Keys;
        }
    }

    /// Adds what was `sent`, and has `touched` know what it changed.
    /// Numbers of transactions are near those of `now`.
    pub(super) fn take(
        &mut self,
        sent: Sent,
        table: &Table,
        now: &Snapshot,
        touched: &mut Touched,
    ) -> Result<(), Trouble> {
        let message = match sent {
            Sent::Change(message) => message,
            Sent::Reached(at) => {
                // Within a transaction, it may be where that one ends.
                self.reached = self.open.is_none().then_some(at);
                return Ok(());
            }
        };
        self.reached = None;
        self.bytes = self.bytes.saturating_add(message.len());
        let change = Change::read(message);
        let change = change.ok_or(Trouble::Unexpected("a change laid out otherwise"))?;
        match change {
            Change::Begin(number) => self.open = Some(now.nearest(number)),
            Change::Commit(end) => {
                if let Some(transaction) = self.open.take() {
                    touched.end(transaction, end);
                }
            }
            Change::Layout(layout) if layout.table == table.id() => self.relate(layout, table),
            Change::Truncate(tables) if tables.contains(&table.id()) => {
                let transaction = self.transaction()?;
                touched.empty(transaction);
                self.fates.clear();
                self.start = Start::Emptied;
                self.count();
            }
            Change::Insert(id, new) if id == table.id() => {
                self.put(None, &new, table, touched)?;
            }
            Change::Update {
                table: id,
                old,
                new,
            } if id == table.id() => self.put(old.as_deref(), &new, table, touched)?,
            Change::Delete(id, old) if id == table.id() => {
                let key = table.key_of(&self.columns, &old)?;
                self.fate(key.id(), Fate::Gone, touched)?;
                self.count();
            }
            // Of other tables.
            Change::Layout(_)
            | Change::Truncate(_)
            | Change::Insert(..)
            | Change::Update { .. }
            | Change::Delete(..)
            | Change::Other => {}
        }
        Ok(())
    }

    fn relate(&mut self, layout: Layout, table: &Table) {
        (self.columns, self.telling) = table.laid_out(&layout);
        self.strange = (self.telling == Telling::Strange).then_some(layout);
    }

    fn transaction(&self) -> Result<TransactionId, Trouble> {
        self.open
            .ok_or(Trouble::Unexpected("a change of no transaction"))
    }

    const fn count(&mut self) {
        self.changes = self.changes.saturating_add(1);
    }

    fn fate(&mut self, id: String, fate: Fate, touched: &mut Touched) -> Result<(), Trouble> {
        touched.touch(id.clone(), self.transaction()?);
        let _before = self.fates.insert(id, fate);
        Ok(())
    }

    /// The row `new` is there, where `old` was if that is told.
    fn put(
        &mut self,
        old: Option<&[Cell]>,
        new: &[Cell],
        table: &Table,
        touched: &mut Touched,
    ) -> Result<(), Trouble> {
        let key = table.key_of(&self.columns, new)?;
        let id = key.id();
        let old = old.map(|old| table.key_of(&self.columns, old));
        let moved = old
            .transpose()?
            .map(|old| old.id())
            .filter(|old| *old != id);
        let mut row = Row::new(&self.columns, new);
        if moved.is_none()
            && let Some(Fate::Row(_, before)) = self.fates.get(&id)
        {
            row.fill(before);
        }
        let is_known = match self.fates.get(&id) {
            // What the document was is not what this row was.
            _ if moved.is_some() => row.told() == Told::Whole,
            Some(Fate::Unsaid(_) | Fate::Gone) => row.told() == Told::Whole,
            Some(Fate::Row(..)) | None => true,
        };
        let fate = if is_known && self.telling == Telling::Rows {
            Fate::Row(key, row)
        } else {
            Fate::Unsaid(key)
        };
        if let Some(moved) = moved {
            self.fate(moved, Fate::Gone, touched)?;
        }
        self.fate(id, fate, touched)?;
        self.count();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{Batch, FULL, Fate};

    #[test]
    fn a_batch_is_full_of_documents_or_of_bytes() {
        let mut batch = Batch::new();
        for id in 1..FULL.0 {
            let _none = batch.fates.insert(id.to_string(), Fate::Gone);
        }
        batch.bytes = FULL.1 - 1;
        assert!(!batch.is_full());
        batch.bytes = FULL.1;
        assert!(batch.is_full());
        batch.bytes = 0;
        let _none = batch.fates.insert("last".to_owned(), Fate::Gone);
        assert!(batch.is_full());
        batch.bytes = FULL.1;
        batch.count();
        batch.count();
        assert_eq!(batch.empty().changes(), 2);
        assert!(!batch.is_full());
        assert_eq!(batch.empty().changes(), 0);
    }
}
