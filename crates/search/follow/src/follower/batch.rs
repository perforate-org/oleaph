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
    use std::time::Duration;

    use super::{Batch, FULL, Fate, Lsn, Sent, Snapshot, Table, Touched};
    use crate::follower::is_due;
    use crate::table::goods;

    /// What the log says of `goods`, one message after another.
    struct Log {
        batch: Batch,
        table: Table,
        now: Snapshot,
        touched: Touched,
    }

    impl Log {
        /// One within a transaction, whose rows are laid out as the table is.
        fn new() -> Self {
            let mut log = Self {
                batch: Batch::new(),
                table: goods(&[("no", "integer")], &[]),
                now: "10:12:".parse().unwrap(),
                touched: Touched::default(),
            };
            log.take(b"B\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\x0b");
            log.take(&layout(7, b"raw"));
            log
        }

        fn take(&mut self, message: &[u8]) {
            self.send(Sent::Change(message.to_vec().into()));
        }

        fn send(&mut self, sent: Sent) {
            let took = self
                .batch
                .take(sent, &self.table, &self.now, &mut self.touched);
            took.unwrap();
        }

        /// The documents that were changed, each with what of it is known.
        fn fates(&mut self) -> Vec<(String, String)> {
            let fates = self.batch.empty().into_fates().into_iter();
            fates
                .map(|(id, fate)| {
                    let fate = match fate {
                        Fate::Gone => "gone".to_owned(),
                        Fate::Row(_, row) => format!("{:?}", row.told()),
                        Fate::Unsaid(_) => "unsaid".to_owned(),
                    };
                    (id, fate)
                })
                .collect()
        }
    }

    /// The layout of the table `id`, whose first column is `first`.
    fn layout(id: u8, first: &[u8]) -> Vec<u8> {
        let columns: [(&[u8], u8); 3] = [(first, 17), (b"shop", 25), (b"no", 23)];
        let mut told = [b"R\0\0\0", &[id][..], b"public\0goods\0d\0\x03"].concat();
        for (name, kind) in columns {
            told.extend([b"\0", name, b"\0\0\0\0", &[kind], b"\xff\xff\xff\xff"].concat());
        }
        told
    }

    /// A row numbered `no`, of a `shop` as it was if none is told.
    fn row(shop: Option<u8>, no: u8) -> Vec<u8> {
        let shop = shop.map(|letter| [b"t\0\0\0\x01", &[letter][..]].concat());
        [
            b"\0\x03n",
            &shop.unwrap_or_else(|| b"u".to_vec())[..],
            b"t\0\0\0\x01",
            &[no],
        ]
        .concat()
    }

    fn fated(fates: &[(&str, &str)]) -> Vec<(String, String)> {
        let owned = |&(id, fate): &(&str, &str)| (id.to_owned(), fate.to_owned());
        fates.iter().map(owned).collect()
    }

    #[test]
    fn a_row_is_known_unless_the_document_it_was_is_another() {
        let mut log = Log::new();
        log.take(&[b"U\0\0\0\x07N", &row(None, b'1')[..]].concat());
        for (shop, no) in [(None, b'3'), (Some(b'a'), b'5')] {
            let (old, new) = (row(None, no), row(shop, no + 1));
            log.take(&[b"U\0\0\0\x07K", &old[..], b"N", &new[..]].concat());
        }
        let wanted = [
            ("1", "InPart"),
            ("3", "gone"),
            ("4", "unsaid"),
            ("5", "gone"),
            ("6", "Whole"),
        ];
        assert_eq!(log.fates(), fated(&wanted));
    }

    #[test]
    fn what_is_of_another_table_is_left_out() {
        let mut log = Log::new();
        log.take(&layout(8, b"other"));
        assert!(!log.batch.is_laid_out_otherwise());
        let one = row(Some(b'a'), b'1');
        log.take(&[b"I\0\0\0\x08N", &one[..]].concat());
        log.take(&[b"U\0\0\0\x08N", &one[..]].concat());
        log.take(&[b"D\0\0\0\x08K", &one[..]].concat());
        log.take(b"T\0\0\0\x01\0\0\0\0\x08");
        let gathered = log.batch.empty();
        assert!(!gathered.is_emptied());
        assert_eq!((gathered.changes(), gathered.into_fates().len()), (0, 0));
        log.take(&[b"I\0\0\0\x07N", &one[..]].concat());
        assert_eq!(log.fates(), fated(&[("1", "Whole")]));
    }

    #[test]
    fn rows_are_known_as_the_table_was_looked_at() {
        let mut log = Log::new();
        let insert = [b"I\0\0\0\x07N", &row(Some(b'a'), b'1')[..]].concat();
        log.take(&layout(7, b"other"));
        assert!(log.batch.is_laid_out_otherwise());
        assert!(is_due(&log.batch, Duration::ZERO));
        log.take(&insert);
        assert_eq!(log.fates(), fated(&[("1", "unsaid")]));
        log.batch.lay_out(&log.table);
        assert!(!log.batch.is_laid_out_otherwise());
        log.take(&layout(7, b"raw"));
        log.take(&insert);
        assert_eq!(log.fates(), fated(&[("1", "Whole")]));
        // It was looked at again, and may be another than the log told of.
        log.batch.lay_out(&log.table);
        log.take(&insert);
        assert_eq!(log.fates(), fated(&[("1", "unsaid")]));
    }

    #[test]
    fn all_was_sent_once_no_transaction_is_open() {
        let mut log = Log::new();
        let at = Lsn::new(9);
        log.send(Sent::Reached(at));
        assert_eq!(log.batch.reached(), None);
        log.take(&[b"C", &[0; 25][..]].concat());
        log.send(Sent::Reached(at));
        assert_eq!(log.batch.reached(), Some(at));
        log.take(b"Y");
        assert_eq!(log.batch.reached(), None);
    }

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
