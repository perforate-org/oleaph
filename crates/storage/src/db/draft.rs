//! Transactions being built, before they go into the log.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Bound;

use crate::command::two_phase::Part;
use crate::command::txn::{KeyRange, ReadOnly, ReadSet, Transaction, WriteBatch};
use crate::lifetime::Ends;
use crate::span::{SpaceId, Span, Spans};
use crate::state::{KvStateOn, Medium};
use crate::telling::Telling;
use crate::version::Unreadable;
use crate::version::Version;

/// A key and its value, as a transaction reads them.
pub type KeyValue = (Vec<u8>, Vec<u8>);

/// A transaction being built: its read version, what it read so far, and
/// the writes it holds back until it commits.
///
/// Reads see the transaction's own writes first, then the state at the
/// read version. A database or a replica hands each read the state to
/// read from, so the same draft works on either.
///
/// ```
/// use oleaph_storage::{Command, Draft, Finished, KvState, Sure as _, Version, WriteBatch};
///
/// let mut state = KvState::default();
/// let _ = state.apply(Version::new(1), Command::Kv(WriteBatch::new().put("n", "1"))).sure();
///
/// let mut draft = Draft::new(state.version());
/// assert_eq!(draft.get(&state, b"n").sure()?, Some(b"1".to_vec()));
/// draft.put("n", "2");
/// assert_eq!(draft.get(&state, b"n").sure()?, Some(b"2".to_vec()), "its own write");
/// let Finished::Writes(transaction) = draft.finish() else {
///     panic!("it writes");
/// };
/// assert_eq!(transaction.read_at(), Version::new(1));
/// # Ok::<(), oleaph_storage::Unreadable>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Draft {
    read_at: Version,
    reads: ReadSet,
    writes: BTreeMap<Vec<u8>, Option<(Vec<u8>, Ends)>>,
    /// What it tells if it commits. Boxed, as drafts live in futures that
    /// grow with them.
    telling: Option<Box<Telling>>,
}

impl Draft {
    /// A transaction that reads the state at `read_at`.
    #[must_use]
    pub const fn new(read_at: Version) -> Self {
        Self {
            read_at,
            reads: ReadSet::new(BTreeSet::new(), Vec::new()),
            writes: BTreeMap::new(),
            telling: None,
        }
    }

    /// The version its reads see.
    #[must_use]
    pub const fn read_at(&self) -> Version {
        self.read_at
    }

    /// The value of `key`: the transaction's own write of it, or else its
    /// value in `state` at the read version.
    ///
    /// # Errors
    ///
    /// When the medium of `state` fails; inside, when `state` cannot read
    /// the read version.
    pub fn get<M: Medium>(
        &mut self,
        state: &KvStateOn<M>,
        key: &[u8],
    ) -> Result<Result<Option<Vec<u8>>, Unreadable>, M::Error> {
        if let Some(written) = self.written(key) {
            return Ok(Ok(written.map(<[u8]>::to_vec)));
        }
        let view = match state.view(self.read_at) {
            Ok(view) => view,
            Err(unreadable) => return Ok(Err(unreadable)),
        };
        let value = view.get(key)?.map(Cow::into_owned);
        self.note_read(key);
        Ok(Ok(value))
    }

    /// The transaction's own write of `key`, if it made one: `Some(None)`
    /// when it removes the key. A read of a key it wrote needs no state.
    #[must_use]
    pub fn written(&self, key: &[u8]) -> Option<Option<&[u8]>> {
        self.writes
            .get(key)
            .map(|written| written.as_ref().map(|(value, _)| value.as_slice()))
    }

    /// Notes that the transaction read `key` at its read version, from a
    /// state it does not hold: a client reads a shard remotely.
    pub fn note_read(&mut self, key: &[u8]) {
        self.reads.add_key(key);
    }

    /// Notes that the transaction scanned the keys between `start` and
    /// `end` at its read version, from a state it does not hold: a client
    /// scans a shard remotely. A prepared part locks every key there,
    /// even one written after.
    pub fn note_range(&mut self, start: Bound<&[u8]>, end: Bound<&[u8]>) {
        self.reads.add_range(KeyRange::new(start, end));
    }

    /// The entries between `start` and `end` in key order, with the
    /// transaction's own writes laid over the state at the read version.
    ///
    /// # Errors
    ///
    /// When the medium of `state` fails; inside, when `state` cannot read
    /// the read version.
    pub fn range<M: Medium>(
        &mut self,
        state: &KvStateOn<M>,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
    ) -> Result<Result<Vec<KeyValue>, Unreadable>, M::Error> {
        let range = KeyRange::new(start, end);
        let view = match state.view(self.read_at) {
            Ok(view) => view,
            Err(unreadable) => return Ok(Err(unreadable)),
        };
        let entries: Vec<KeyValue> = view
            .range(start, end)
            .map(|entry| entry.map(|(key, value)| (key.to_vec(), value.to_vec())))
            .collect::<Result<_, _>>()?;
        Ok(Ok(self.scanned(range, entries)))
    }

    /// The entries of `state` between `start` and `end` that are in `held`,
    /// the keys of its shard: as [`Draft::range`] reads each span of them.
    ///
    /// # Errors
    ///
    /// As [`Draft::range`].
    pub fn range_in<M: Medium>(
        &mut self,
        held: &Spans,
        state: &KvStateOn<M>,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
    ) -> Result<Result<Vec<KeyValue>, Unreadable>, M::Error> {
        let mut entries = Vec::new();
        let asked = Span::between(start, end).map(Spans::from);
        for span in held.within(&asked.unwrap_or_default()).iter() {
            let (from, to) = (Bound::Included(span.start()), span.end().bound());
            match self.range(state, from, to)? {
                Ok(found) => entries.extend(found),
                Err(unreadable) => return Ok(Err(unreadable)),
            }
        }
        Ok(Ok(entries))
    }

    /// The entries `scanned` between `start` and `end` at its read
    /// version, from a state it does not hold, with the transaction's own
    /// writes laid over them, in key order: a client scans a shard
    /// remotely. It notes the scan as [`Draft::note_range`] does.
    pub fn scan(
        &mut self,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
        scanned: impl IntoIterator<Item = KeyValue>,
    ) -> Vec<KeyValue> {
        self.scanned(KeyRange::new(start, end), scanned)
    }

    /// The entries `scanned` of `range`, with the transaction's own writes
    /// laid over them, once it notes the range as read.
    fn scanned(
        &mut self,
        range: KeyRange,
        scanned: impl IntoIterator<Item = KeyValue>,
    ) -> Vec<KeyValue> {
        let mut entries: BTreeMap<Vec<u8>, Vec<u8>> = scanned
            .into_iter()
            .filter(|(key, _)| range.contains(key))
            .collect();
        for (key, written) in self.writes.iter().filter(|(key, _)| range.contains(key)) {
            match written {
                Some((value, _)) => drop(entries.insert(key.clone(), value.clone())),
                None => drop(entries.remove(key)),
            }
        }
        self.reads.add_range(range);
        entries.into_iter().collect()
    }

    /// Sets `key` to `value`, lasting, when the transaction commits.
    pub fn put(&mut self, key: impl Into<Vec<u8>>, value: impl Into<Vec<u8>>) {
        self.put_for(key, value, Ends::Never);
    }

    /// Sets `key` to `value`, which ends as `ends` says, when the
    /// transaction commits.
    pub fn put_for(
        &mut self,
        key: impl Into<Vec<u8>>,
        value: impl Into<Vec<u8>>,
        ends: impl Into<Ends>,
    ) {
        drop(
            self.writes
                .insert(key.into(), Some((value.into(), ends.into()))),
        );
    }

    /// Removes `key` when the transaction commits.
    pub fn delete(&mut self, key: impl Into<Vec<u8>>) {
        drop(self.writes.insert(key.into(), None));
    }

    /// Tells `telling` when the transaction commits, in place of what it was
    /// to tell before.
    pub fn tell(&mut self, telling: Telling) {
        self.telling = Some(Box::new(telling));
    }

    /// The key that it tells something at when it commits, if it does.
    #[must_use]
    pub fn told_at(&self) -> Option<&[u8]> {
        self.telling.as_deref().map(Telling::home)
    }

    /// Has all that it read be as it was since `at` too, if that is earlier
    /// than its read version: some of it was read elsewhere, as of then.
    pub fn stand_since(&mut self, at: Version) {
        self.read_at = self.read_at.min(at);
    }

    /// Writes and tells nothing after all, as if it had only read.
    pub fn forget_writes(&mut self) {
        self.writes.clear();
        self.telling = None;
    }

    /// The first key it writes, in key order, if it writes any.
    #[must_use]
    pub fn first_write(&self) -> Option<&[u8]> {
        self.writes.keys().next().map(Vec::as_slice)
    }

    /// This shard's part of a transaction across shards, whose keys are
    /// keys of `space`, to prepare: what it read and writes here,
    /// which may be nothing written. Its reads must be checked even then,
    /// since the other shards read at other versions.
    #[must_use]
    pub fn into_part(self, space: SpaceId) -> Part {
        let Self {
            read_at,
            reads,
            writes,
            telling,
        } = self;
        let transaction = Transaction::new(read_at, reads, batch(writes));
        Part::new(space, transaction.telling(telling.map(|telling| *telling)))
    }

    /// The transaction to commit: one to log when it writes or tells,
    /// otherwise one to confirm where it read.
    #[must_use]
    pub fn finish(self) -> Finished {
        let read_only = self.writes.is_empty() && self.telling.is_none();
        let transaction = Transaction::new(self.read_at, self.reads, batch(self.writes));
        let transaction = transaction.telling(self.telling.map(|telling| *telling));
        if read_only {
            Finished::Reads(ReadOnly::new(transaction))
        } else {
            Finished::Writes(transaction)
        }
    }
}

/// A finished [`Draft`]: what committing it takes.
#[derive(Debug, Clone, PartialEq, Eq)]
#[expect(
    clippy::exhaustive_enums,
    reason = "a transaction writes or it does not; callers handle both"
)]
pub enum Finished {
    /// It writes or tells: the transaction to put in the log.
    Writes(Transaction),
    /// It only read: nothing to log, but it commits only once confirmed.
    Reads(ReadOnly),
}

/// `writes`, each a value or a removal, as one batch.
fn batch(writes: BTreeMap<Vec<u8>, Option<(Vec<u8>, Ends)>>) -> WriteBatch {
    writes
        .into_iter()
        .fold(WriteBatch::new(), |batch, (key, value)| match value {
            Some((value, ends)) => batch.put_for(key, value, ends),
            None => batch.delete(key),
        })
}

#[cfg(test)]
mod tests {
    use crate::Sure as _;
    use std::ops::Bound::{Excluded, Included, Unbounded};

    use super::{Draft, Finished};
    use crate::across::{Deadline, Moments, Primary, TxnId};
    use crate::command::Command;
    use crate::command::two_phase::Prepare;
    use crate::command::txn::WriteBatch;
    use crate::outcome::{Abort, Outcome};
    use crate::span::SpaceId;
    use crate::state::KvState;
    use crate::version::Version;

    fn state() -> KvState {
        let mut state = KvState::default();
        let _outcome = state
            .apply(
                Version::new(1),
                Command::Kv(WriteBatch::new().put("a", "1").put("b", "2").put("c", "3")),
            )
            .sure();
        state
    }

    #[test]
    fn reads_see_their_own_writes_over_the_state() {
        let state = state();
        let mut draft = Draft::new(state.version());
        draft.put("b", "9");
        draft.delete("c");
        draft.put("d", "4");
        assert_eq!(
            draft.get(&state, b"a").sure(),
            Ok(Some(b"1".to_vec())),
            "state"
        );
        assert_eq!(draft.get(&state, b"c").sure(), Ok(None), "own delete");
        let entries = draft
            .range(&state, Excluded(b"a"), Unbounded)
            .sure()
            .unwrap();
        assert_eq!(
            entries,
            [
                (b"b".to_vec(), b"9".to_vec()),
                (b"d".to_vec(), b"4".to_vec())
            ],
            "overlay"
        );
        let outside = draft
            .range(&state, Unbounded, Excluded(b"b"))
            .sure()
            .unwrap();
        assert_eq!(outside, [(b"a".to_vec(), b"1".to_vec())], "writes outside");
        let Finished::Writes(transaction) = draft.finish() else {
            panic!("it writes");
        };
        assert_eq!(transaction.read_at(), Version::new(1), "read version");
        assert_eq!(transaction.reads().keys().len(), 1, "own writes not read");
        assert_eq!(transaction.reads().ranges().len(), 2, "ranges");
        assert_eq!(transaction.writes().ops().len(), 3, "writes");
    }

    #[test]
    fn a_read_made_elsewhere_is_noted() {
        let mut draft = Draft::new(Version::new(3));
        draft.put("b", "9");
        draft.delete("c");
        assert_eq!(draft.written(b"a"), None, "not written");
        assert_eq!(draft.written(b"b"), Some(Some(b"9".as_slice())), "put");
        assert_eq!(draft.written(b"c"), Some(None), "deleted");
        draft.note_read(b"a");
        draft.put("e", "5");
        let scanned = [("b", "2"), ("c", "3"), ("d", "4"), ("f", "6")]
            .map(|(key, value)| (key.as_bytes().to_vec(), value.as_bytes().to_vec()));
        assert_eq!(
            draft.scan(Included(b"b"), Excluded(b"f"), scanned),
            [("b", "9"), ("d", "4"), ("e", "5")]
                .map(|(key, value)| (key.as_bytes().to_vec(), value.as_bytes().to_vec())),
            "a scan with the writes laid over it, in its range"
        );
        let Finished::Writes(transaction) = draft.finish() else {
            panic!("it writes");
        };
        assert_eq!(transaction.reads().keys().len(), 1, "the read noted");
        assert_eq!(transaction.reads().ranges().len(), 1, "the scan noted");
    }

    #[test]
    fn what_was_read_earlier_elsewhere_must_have_stood_since_then() {
        let mut draft = Draft::new(Version::new(3));
        draft.stand_since(Version::new(4));
        assert_eq!(draft.read_at(), Version::new(3), "it read earlier itself");
        draft.stand_since(Version::new(2));
        assert_eq!(draft.read_at(), Version::new(2), "the earlier of the two");
    }

    #[test]
    fn a_scan_made_elsewhere_locks_every_key_of_its_range() {
        let mut state = state();
        let mut draft = Draft::new(state.version());
        draft.note_range(Included(b"b"), Excluded(b"d"));
        draft.delete("b");
        let part = draft.into_part(SpaceId::DEFAULT);
        let id = TxnId::new(1);
        let primary = Primary::new(SpaceId::DEFAULT, "b");
        let prepare = Prepare::alone(id, primary, Deadline::from_millis(100), part).unwrap();
        assert_eq!(
            state
                .apply(Version::new(2), Command::Prepare(prepare))
                .sure(),
            Outcome::Prepared {
                version: Version::new(1),
                moments: Moments::past(Deadline::ZERO)
            },
            "prepared"
        );
        let Outcome::Aborted(Abort::Locked { key, .. }) = state
            .apply(
                Version::new(3),
                Command::Kv(WriteBatch::new().put("bb", "new")),
            )
            .sure()
        else {
            panic!("a key no one held before is locked too");
        };
        assert_eq!(key, b"bb", "the new key");
        assert_eq!(
            state
                .apply(
                    Version::new(4),
                    Command::Kv(WriteBatch::new().put("d", "4"))
                )
                .sure(),
            Outcome::Committed(Version::new(4)),
            "past the range"
        );
    }

    #[test]
    fn a_read_only_draft_is_confirmed_unless_what_it_read_changed() {
        let mut state = state();
        let mut draft = Draft::new(state.version());
        assert_eq!(draft.read_at(), Version::new(1), "read version");
        assert_eq!(
            draft.get(&state, b"a").sure(),
            Ok(Some(b"1".to_vec())),
            "read"
        );
        let Finished::Reads(read) = draft.finish() else {
            panic!("it only read");
        };
        assert_eq!(
            state.confirm(&read).sure(),
            Ok(Version::new(1)),
            "confirmed"
        );
        let _other = state
            .apply(
                Version::new(2),
                Command::Kv(WriteBatch::new().put("b", "0")),
            )
            .sure();
        assert_eq!(
            state.confirm(&read).sure(),
            Ok(Version::new(1)),
            "b not read"
        );
        let _a = state
            .apply(
                Version::new(3),
                Command::Kv(WriteBatch::new().put("a", "0")),
            )
            .sure();
        let conflict = Abort::Conflict {
            key: b"a".to_vec(),
            version: Version::new(3),
        };
        assert_eq!(state.confirm(&read).sure(), Err(conflict), "a changed");
    }

    #[test]
    fn reads_fail_where_the_state_cannot_look() {
        let state = state();
        let mut draft = Draft::new(Version::new(5));
        assert!(draft.get(&state, b"a").sure().is_err(), "ahead");
        assert!(
            draft.range(&state, Unbounded, Unbounded).sure().is_err(),
            "ahead"
        );
    }
}
