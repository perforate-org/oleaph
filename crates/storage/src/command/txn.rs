//! Writes, and transactions: writes made only if nothing read before them
//! changed.
//!
//! A [`WriteBatch`] changes keys whatever the state holds. A
//! [`Transaction`] reads at one version and writes at a later one, with a
//! check that nothing it read changed in between.
//!
//! A transaction reads a fixed version of the state, its *read version*,
//! and remembers what it read: each key, and each range it scanned. Its
//! writes wait in a [`Draft`](crate::Draft) until it commits. Committing appends one
//! [`Transaction`] command to the log, and applying that command checks
//! whether a command after the read version wrote any key it read or any
//! key in a range it scanned:
//!
//! - if none did, its writes apply at the command's version, as if the
//!   whole transaction ran at that one instant;
//! - if one did, it aborts with [`Abort::Conflict`](crate::Abort::Conflict) and writes nothing.
//!
//! This is optimistic concurrency control, and the result is serializable:
//! every committed transaction behaves as if it ran alone at its commit
//! version. The check runs where the command is applied, so every replica
//! that applies the same log decides the same way, and recovery replays
//! the same decisions.

use std::collections::BTreeSet;
use std::ops::Bound;

use oleaph_codec::{DecodeError, Order, Reader, put_bytes};

use crate::across::Deadline;
use crate::error::{Error, Result};
use crate::lifetime::Ends;
use crate::span::{Prefix, Reach, Span, Spans};
use crate::telling::Telling;
use crate::version::Version;

const OP_PUT: u8 = 1;
const OP_DELETE: u8 = 2;

/// One change to the key-value model.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum KvOp {
    /// Sets `key` to `value`, which ends as `ends` says.
    Put {
        /// The key.
        key: Vec<u8>,
        /// The new value.
        value: Vec<u8>,
        /// When the value ends.
        ends: Ends,
    },
    /// Removes `key`, if it is there.
    Delete {
        /// The key.
        key: Vec<u8>,
    },
}

impl KvOp {
    /// The key it changes.
    #[must_use]
    pub fn key(&self) -> &[u8] {
        match self {
            Self::Put { key, .. } | Self::Delete { key } => key,
        }
    }

    /// The value it gives the key; `None` when it removes it.
    #[must_use]
    pub fn value(&self) -> Option<&[u8]> {
        match self {
            Self::Put { value, .. } => Some(value),
            Self::Delete { .. } => None,
        }
    }
}

/// Changes that are applied together or not at all, in order.
///
/// ```
/// use oleaph_storage::WriteBatch;
///
/// let batch = WriteBatch::new().put("a", "1").delete("b");
/// assert_eq!(batch.ops().len(), 2);
/// ```
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WriteBatch {
    ops: Vec<KvOp>,
}

impl FromIterator<KvOp> for WriteBatch {
    fn from_iter<I: IntoIterator<Item = KvOp>>(iter: I) -> Self {
        Self {
            ops: iter.into_iter().collect(),
        }
    }
}

impl WriteBatch {
    /// An empty batch.
    #[must_use]
    pub const fn new() -> Self {
        Self { ops: Vec::new() }
    }

    /// Adds a write of `value` to `key`, lasting until it is overwritten
    /// or removed.
    #[must_use]
    pub fn put(self, key: impl Into<Vec<u8>>, value: impl Into<Vec<u8>>) -> Self {
        self.put_for(key, value, Ends::Never)
    }

    /// Adds a write of `value` to `key`, which ends as `ends` says.
    #[must_use]
    pub fn put_for(
        mut self,
        key: impl Into<Vec<u8>>,
        value: impl Into<Vec<u8>>,
        ends: impl Into<Ends>,
    ) -> Self {
        self.ops.push(KvOp::Put {
            key: key.into(),
            value: value.into(),
            ends: ends.into(),
        });
        self
    }

    /// Adds a removal of `key`.
    #[must_use]
    pub fn delete(mut self, key: impl Into<Vec<u8>>) -> Self {
        self.ops.push(KvOp::Delete { key: key.into() });
        self
    }

    /// The changes, in order.
    #[must_use]
    pub fn ops(&self) -> &[KvOp] {
        &self.ops
    }

    /// The keys it changes, from the first to the last.
    #[must_use]
    pub fn reach(&self) -> Option<Reach<'_>> {
        Reach::of(self.ops.iter().map(KvOp::key))
    }

    /// Whether it changes nothing.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.ops.is_empty()
    }

    /// Whether it sets no value.
    pub(crate) fn only_removes(&self) -> bool {
        let mut ops = self.ops.iter();
        ops.all(|op| matches!(op, KvOp::Delete { .. }))
    }

    /// Whether every value it sets lasts until it is overwritten or
    /// removed: none expires.
    #[must_use]
    pub fn lasts(&self) -> bool {
        self.ops.iter().all(|op| match op {
            KvOp::Put { ends, .. } => *ends == Ends::Never,
            KvOp::Delete { .. } => true,
        })
    }

    /// Whether every key it changes is in `held`.
    #[must_use]
    pub fn fits(&self, held: &Spans) -> bool {
        self.ops.iter().all(|op| held.contains(op.key()))
    }

    /// Its changes of keys in `held`.
    pub(crate) fn within(&self, held: &Spans) -> Self {
        let ops = self.ops.iter().filter(|op| held.contains(op.key()));
        Self {
            ops: ops.cloned().collect(),
        }
    }

    /// Its changes, of the keys of `area`.
    pub(crate) fn under(self, area: &Prefix) -> Self {
        self.into_ops().fold(Self::new(), |batch, op| match op {
            KvOp::Put { key, value, ends } => batch.put_for(area.key(&key), value, ends),
            KvOp::Delete { key } => batch.delete(area.key(&key)),
        })
    }

    /// Its changes, written at `now` whenever they are applied: a value
    /// that ends so long after it is written does so after `now`.
    pub(crate) fn counted_from(self, now: Deadline) -> Self {
        self.into_ops().fold(Self::new(), |batch, op| match op {
            KvOp::Put { key, value, ends } => batch.put_for(key, value, ends.counted_from(now)),
            KvOp::Delete { key } => batch.delete(key),
        })
    }

    /// Consumes the batch, yielding its changes in order.
    pub(crate) fn into_ops(self) -> impl Iterator<Item = KvOp> {
        self.ops.into_iter()
    }

    /// Appends `count u32 | (op u8 | key | rest)*`: put 1 with `end
    /// | value`, the end as [`Ends::encode`] writes it,
    /// delete 2 with nothing; keys and values length prefixed.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> Result<()> {
        let count = u32::try_from(self.ops.len()).map_err(|_| Error::BatchTooLarge)?;
        out.extend_from_slice(&count.to_le_bytes());
        for op in &self.ops {
            match op {
                KvOp::Put { key, value, ends } => {
                    out.push(OP_PUT);
                    put_bytes(out, key).map_err(Error::too_large)?;
                    ends.encode(out);
                    put_bytes(out, value).map_err(Error::too_large)?;
                }
                KvOp::Delete { key } => {
                    out.push(OP_DELETE);
                    put_bytes(out, key).map_err(Error::too_large)?;
                }
            }
        }
        Ok(())
    }

    /// Reads a batch written by [`WriteBatch::encode`].
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let mut ops = Vec::new();
        for _ in 0..reader.read::<u32>()? {
            let tag = reader.read::<u8>()?;
            let key = reader.bytes()?.to_vec();
            ops.push(match tag {
                OP_PUT => {
                    let ends = Ends::decode(reader)?;
                    KvOp::Put {
                        key,
                        value: reader.bytes()?.to_vec(),
                        ends,
                    }
                }
                OP_DELETE => KvOp::Delete { key },
                other => return Err(DecodeError::Tag(other)),
            });
        }
        Ok(Self { ops })
    }
}

/// A transaction as it goes into the log: what it read, at which version,
/// what it writes, and what it tells if it commits.
///
/// Only a [`Draft`](crate::Draft) and the log decoder make one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Transaction {
    read_at: Version,
    reads: ReadSet,
    writes: WriteBatch,
    /// Boxed, as transactions travel inside futures that grow with them.
    telling: Option<Box<Telling>>,
}

impl Transaction {
    pub(crate) const fn new(read_at: Version, reads: ReadSet, writes: WriteBatch) -> Self {
        Self {
            read_at,
            reads,
            writes,
            telling: None,
        }
    }

    /// The transaction, which tells `telling` too if it commits.
    pub(crate) fn telling(self, telling: Option<Telling>) -> Self {
        Self {
            telling: telling.map(Box::new),
            ..self
        }
    }

    /// What it tells if it commits.
    #[must_use]
    pub fn tells(&self) -> Option<&Telling> {
        self.telling.as_deref()
    }

    /// The version its reads saw.
    #[must_use]
    pub const fn read_at(&self) -> Version {
        self.read_at
    }

    /// What it writes when it commits.
    #[must_use]
    pub const fn writes(&self) -> &WriteBatch {
        &self.writes
    }

    /// Whether it does nothing: it neither writes, nor tells, nor checks a
    /// read.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.writes.is_empty() && self.reads.is_empty() && self.telling.is_none()
    }

    /// The first key it writes, or else the one it tells at, or one it reads
    /// or a range it scans starts at; `None` when it touches nothing, or only
    /// scans from the first key there is.
    #[must_use]
    pub fn first_key(&self) -> Option<&[u8]> {
        let written = self.writes.ops().first().map(KvOp::key);
        let told = || self.tells().map(Telling::home);
        let read = || self.reads.keys.first().map(Vec::as_slice);
        let scanned = || match self.reads.ranges.first()?.start() {
            Bound::Included(start) | Bound::Excluded(start) => Some(start),
            Bound::Unbounded => None,
        };
        written.or_else(told).or_else(read).or_else(scanned)
    }

    /// Whether every key it reads, writes or tells at, and every range it
    /// scans, is in `held`.
    #[must_use]
    pub fn fits(&self, held: &Spans) -> bool {
        let reads = self.reads.keys.iter().all(|key| held.contains(key));
        let scans = self
            .reads
            .ranges
            .iter()
            .all(|range| held.holds(range.start(), range.end()));
        let tells = self.tells().is_none_or(|telling| telling.fits(held));
        reads && scans && tells && self.writes.fits(held)
    }

    pub(crate) const fn reads(&self) -> &ReadSet {
        &self.reads
    }

    /// Whether it reads, scans, writes or tells at any key of `span`.
    pub(crate) fn touches(&self, span: &Span) -> bool {
        let mut written = self.writes.ops().iter().map(KvOp::key);
        let mut scanned = self.reads.ranges.iter();
        let mut told = self.tells().into_iter().map(Telling::home);
        written.any(|key| span.contains(key))
            || told.any(|home| span.contains(home))
            || self.reads.keys.iter().any(|key| span.contains(key))
            || scanned.any(|range| {
                Span::between(range.start(), range.end()).is_some_and(|range| range.overlaps(span))
            })
    }

    /// Whether it writes `key`.
    pub(crate) fn writes_key(&self, key: &[u8]) -> bool {
        self.writes.ops().iter().any(|op| op.key() == key)
    }

    /// Whether it read `key`, or scanned a range that holds it.
    pub(crate) fn read_key(&self, key: &[u8]) -> bool {
        self.reads.keys.contains(key) || self.reads.ranges.iter().any(|range| range.contains(key))
    }

    /// The same, of the keys of `area`.
    pub(crate) fn under(self, area: &Prefix) -> Option<Self> {
        let Self {
            read_at,
            reads,
            writes,
            telling,
        } = self;
        let telling = telling.map(|telling| telling.under(area));
        let under = Self::new(read_at, reads.under(area)?, writes.under(area));
        Some(under.telling(telling))
    }

    /// What it writes, and what it tells.
    pub(crate) fn into_parts(self) -> (WriteBatch, Option<Telling>) {
        (self.writes, self.telling.map(|telling| *telling))
    }

    /// Appends `read_at u64`, then the reads as [`ReadSet`] and the writes as
    /// [`WriteBatch`] encodes them, and what it tells as [`Telling::put`] does.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> Result<()> {
        out.extend_from_slice(&self.read_at.get().to_le_bytes());
        self.reads.encode(out)?;
        self.writes.encode(out)?;
        Telling::put(self.tells(), out)
    }

    /// Reads a transaction written by [`Transaction::encode`].
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let read_at = Version::new(reader.read()?);
        let reads = ReadSet::decode(reader)?;
        let writes = WriteBatch::decode(reader)?;
        let telling = Telling::read(reader)?;
        Ok(Self::new(read_at, reads, writes).telling(telling))
    }
}

/// A transaction that wrote nothing, so there is nothing to log.
///
/// Its reads all saw one version, but where transactions across shards
/// commit that alone does not make it serializable. One of them may have
/// committed at its primary, been read there by a transaction that then
/// wrote here, and not yet been told to this shard, which still holds its
/// part locked: a read here can see the later transaction's write but not
/// the earlier one's. [`KvState::confirm`](crate::KvState::confirm) checks for that as applying a
/// [`Transaction`] would, but on the replica's own state, with no log
/// entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadOnly(Transaction);

impl ReadOnly {
    pub(crate) const fn new(transaction: Transaction) -> Self {
        Self(transaction)
    }

    /// The version its reads saw.
    #[must_use]
    pub const fn read_at(&self) -> Version {
        self.0.read_at
    }

    pub(crate) const fn transaction(&self) -> &Transaction {
        &self.0
    }
}

/// What a transaction read: single keys, and ranges it scanned. A write
/// to a key in a scanned range conflicts even when the key was not there
/// at the read version, so a transaction never misses a row that appears
/// behind its back.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct ReadSet {
    keys: BTreeSet<Vec<u8>>,
    ranges: Vec<KeyRange>,
}

impl ReadSet {
    /// Nothing.
    pub(crate) const NONE: Self = Self::new(BTreeSet::new(), Vec::new());

    pub(crate) const fn new(keys: BTreeSet<Vec<u8>>, ranges: Vec<KeyRange>) -> Self {
        Self { keys, ranges }
    }

    /// Whether it read nothing.
    pub(crate) fn is_empty(&self) -> bool {
        self.keys.is_empty() && self.ranges.is_empty()
    }

    pub(crate) const fn keys(&self) -> &BTreeSet<Vec<u8>> {
        &self.keys
    }

    pub(crate) fn ranges(&self) -> &[KeyRange] {
        &self.ranges
    }

    /// What was read, of the keys of `area`.
    fn under(&self, area: &Prefix) -> Option<Self> {
        let keys = self.keys.iter().map(|key| area.key(key)).collect();
        // A range that holds no key says nothing, and needs no check.
        let ranges = self
            .ranges
            .iter()
            .filter_map(|range| Span::between(range.start(), range.end()))
            .map(|range| {
                let range = area.span(&range)?;
                let start = Bound::Included(range.start());
                Some(KeyRange::new(start, range.end().bound()))
            })
            .collect::<Option<_>>()?;
        Some(Self::new(keys, ranges))
    }

    pub(crate) fn add_key(&mut self, key: &[u8]) {
        let _new: bool = self.keys.insert(key.to_vec());
    }

    pub(crate) fn add_range(&mut self, range: KeyRange) {
        self.ranges.push(range);
    }

    /// Adds what `other` read.
    pub(crate) fn add(&mut self, other: &Self) {
        self.keys.extend(other.keys.iter().cloned());
        self.ranges.extend_from_slice(&other.ranges);
    }

    /// Appends `keys u32 | key* | ranges u32 | (start bound | end bound)*`. A
    /// bound is tag 0 unbounded, 1 with an included key, 2 with an excluded
    /// one; keys are length prefixed.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> Result<()> {
        let keys = u32::try_from(self.keys.len()).map_err(|_| Error::BatchTooLarge)?;
        out.extend_from_slice(&keys.to_le_bytes());
        for key in &self.keys {
            put_bytes(out, key).map_err(Error::too_large)?;
        }
        let ranges = u32::try_from(self.ranges.len()).map_err(|_| Error::BatchTooLarge)?;
        out.extend_from_slice(&ranges.to_le_bytes());
        for range in &self.ranges {
            put_bound(out, range.start())?;
            put_bound(out, range.end())?;
        }
        Ok(())
    }

    /// Reads what [`ReadSet::encode`] wrote.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let mut keys = BTreeSet::new();
        for _ in 0..reader.read::<u32>()? {
            let _new: bool = keys.insert(reader.bytes()?.to_vec());
        }
        let mut ranges = Vec::new();
        for _ in 0..reader.read::<u32>()? {
            let start = bound(reader)?;
            let end = bound(reader)?;
            ranges.push(KeyRange::new(start, end));
        }
        Ok(Self::new(keys, ranges))
    }
}

/// Whether `BTreeMap::range` accepts the bounds: it panics when start is
/// after end, or when both exclude the same key.
pub(crate) fn is_ordered(start: Bound<&[u8]>, end: Bound<&[u8]>) -> bool {
    match (start, end) {
        (Bound::Excluded(start), Bound::Excluded(end)) => start < end,
        (
            Bound::Included(start) | Bound::Excluded(start),
            Bound::Included(end) | Bound::Excluded(end),
        ) => start <= end,
        (Bound::Unbounded, _) | (_, Bound::Unbounded) => true,
    }
}

/// The keys between two bounds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct KeyRange {
    start: Bound<Vec<u8>>,
    end: Bound<Vec<u8>>,
}

impl KeyRange {
    pub(crate) fn new(start: Bound<&[u8]>, end: Bound<&[u8]>) -> Self {
        Self {
            start: start.map(<[u8]>::to_vec),
            end: end.map(<[u8]>::to_vec),
        }
    }

    pub(crate) fn start(&self) -> Bound<&[u8]> {
        self.start.as_ref().map(Vec::as_slice)
    }

    pub(crate) fn end(&self) -> Bound<&[u8]> {
        self.end.as_ref().map(Vec::as_slice)
    }

    /// What is left of it `from` a bound on, in `order`.
    pub(crate) fn onward(&self, order: Order, from: Bound<&[u8]>) -> Self {
        match order {
            Order::Ascending => Self::new(from, self.end()),
            Order::Descending => Self::new(self.start(), from),
        }
    }

    /// Whether it starts no later than it ends, as [`is_ordered`] says.
    pub(crate) fn is_ordered(&self) -> bool {
        is_ordered(self.start(), self.end())
    }

    pub(crate) fn contains(&self, key: &[u8]) -> bool {
        let after_start = match self.start() {
            Bound::Included(start) => key >= start,
            Bound::Excluded(start) => key > start,
            Bound::Unbounded => true,
        };
        let before_end = match self.end() {
            Bound::Included(end) => key <= end,
            Bound::Excluded(end) => key < end,
            Bound::Unbounded => true,
        };
        after_start && before_end
    }
}

const BOUND_UNBOUNDED: u8 = 0;
const BOUND_INCLUDED: u8 = 1;
const BOUND_EXCLUDED: u8 = 2;

fn put_bound(out: &mut Vec<u8>, bound: Bound<&[u8]>) -> Result<()> {
    let (tag, key) = match bound {
        Bound::Unbounded => (BOUND_UNBOUNDED, None),
        Bound::Included(key) => (BOUND_INCLUDED, Some(key)),
        Bound::Excluded(key) => (BOUND_EXCLUDED, Some(key)),
    };
    out.push(tag);
    key.map_or(Ok(()), |key| put_bytes(out, key).map_err(Error::too_large))
}

fn bound<'a>(reader: &mut Reader<'a>) -> Result<Bound<&'a [u8]>, DecodeError> {
    match reader.read::<u8>()? {
        BOUND_UNBOUNDED => Ok(Bound::Unbounded),
        BOUND_INCLUDED => Ok(Bound::Included(reader.bytes()?)),
        BOUND_EXCLUDED => Ok(Bound::Excluded(reader.bytes()?)),
        other => Err(DecodeError::Tag(other)),
    }
}

#[cfg(test)]
mod tests {
    use std::ops::Bound::{Excluded, Included, Unbounded};

    use super::{KeyRange, WriteBatch};

    #[test]
    fn a_change_tells_the_value_it_writes() {
        let batch = WriteBatch::new().put("a", "apple").delete("b");
        let values: Vec<_> = batch.ops().iter().map(|op| op.value()).collect();
        assert_eq!(values, [Some(b"apple".as_slice()), None]);
    }

    #[test]
    fn ranges_hold_their_bounds() {
        let range = KeyRange::new(Excluded(b"a"), Included(b"c"));
        assert!(!range.contains(b"a"), "excluded start");
        assert!(range.contains(b"b"), "inside");
        assert!(range.contains(b"c"), "included end");
        assert!(!range.contains(b"d"), "after");
        let half_open = KeyRange::new(Included(b"b"), Excluded(b"c"));
        assert!(!half_open.contains(b"a"), "before");
        assert!(half_open.contains(b"b"), "included start");
        assert!(!half_open.contains(b"c"), "excluded end");
        assert!(KeyRange::new(Unbounded, Unbounded).contains(b""), "all");
    }
}

#[cfg(kani)]
mod proofs {
    use super::{bound, put_bound};
    use oleaph_codec::Reader;

    /// Decoding a bound never panics, and a decoded bound encodes back to
    /// exactly the bytes it was read from.
    #[kani::proof]
    #[kani::unwind(10)]
    fn bounds_decode_totally_and_roundtrip() {
        let buf: [u8; 8] = kani::any();
        let len: usize = kani::any_where(|len| *len <= buf.len());
        let mut reader = Reader::new(&buf[..len]);
        if let Ok(decoded) = bound(&mut reader) {
            let read = len - reader.rest().len();
            let mut out = Vec::new();
            assert!(put_bound(&mut out, decoded).is_ok(), "small key");
            assert_eq!(out.as_slice(), &buf[..read], "roundtrip");
        }
    }
}
