//! The in-memory state: every key with the versions of its value that are
//! still readable.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::io::{self, Write};
use std::num::NonZeroU64;
use std::ops::Bound;

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_wal::Lsn;

use crate::across::TxnId;
use crate::batch::{KvOp, WriteBatch};
use crate::command::Command;
use crate::outcome::{Abort, Outcome};
use crate::span::Span;
use crate::two_phase::{Collect, Decide, Decided, Decision, Prepare};
use crate::txn::{ReadOnly, ReadSet, Transaction};
use crate::version::{Retention, Unreadable, Version};
#[cfg(not(feature = "verify"))]
use verus_builtin_macros::verus;
#[cfg(feature = "verify")]
use vstd::prelude::*;
#[cfg(feature = "verify")]
use vstd::view::View as _;

pub use self::chunks::{Chunk, Chunks, Cut};
pub use self::footprint::Footprint;
use self::locks::Locks;
pub use self::parcel::{Export, Parcel, ParcelDigest};
pub use self::standing::{Stage, Standing};

mod chunks;
mod footprint;
mod locks;
mod parcel;
mod standing;

/// What applying a command changed, as
/// [`KvState::apply_noting`] tells it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Noted<'key> {
    /// The versions of this key.
    Key(&'key [u8]),
    /// Where this transaction across shards stands.
    Txn(TxnId),
}

/// The key-value state, versioned: each key keeps the values it had at
/// every version its [`Retention`] still reads.
///
/// A state changes only by [`KvState::apply`], one [`Command`] at a time,
/// each at a version above the last, so replicas that apply the same
/// commands at the same versions hold the same state. A
/// [`Transaction`] command commits or aborts by what the state holds when
/// it applies, so they also make the same decisions. So do the two phases
/// of a transaction across shards, [`Prepare`] and [`Decide`]: the state
/// holds the parts it prepared, locked, until they are decided.
///
/// Reads look at one version through a [`View`]: [`KvState::latest`] for
/// the newest, [`KvState::view`] for an older one.
///
/// Reads hand back keys, values and versions as [`Cow`]s: this state
/// lends them from memory, and a state kept on disk hands back what it
/// read, so that callers read either alike.
#[derive(Debug, Clone)]
pub struct KvState {
    keys: Histories,
    version: Version,
    retention: Retention,
    locks: Locks,
    /// The version a reader holds readable past the retention, if one
    /// does: see [`KvState::hold`]. It is not part of the state, and is
    /// not encoded.
    held: Option<Version>,
}

/// Each key's versions, in key order.
type Histories = BTreeMap<Vec<u8>, Versions>;

/// States are equal by what they hold; a held version is not part of it.
impl PartialEq for KvState {
    fn eq(&self, other: &Self) -> bool {
        self.keys == other.keys
            && self.version == other.version
            && self.retention == other.retention
            && self.locks == other.locks
    }
}

impl Eq for KvState {}

impl Default for KvState {
    fn default() -> Self {
        Self::new(Retention::DEFAULT)
    }
}

impl KvState {
    /// An empty state that keeps `retention` versions readable.
    #[must_use]
    pub const fn new(retention: Retention) -> Self {
        Self {
            keys: BTreeMap::new(),
            version: Version::ZERO,
            retention,
            locks: Locks::EMPTY,
            held: None,
        }
    }

    /// Applies `command` at `version`, which must be above
    /// [`KvState::version`]. A write batch commits unless a prepared
    /// transaction holds a key it writes; a transaction commits unless,
    /// besides, a command after its read version wrote what it read. A
    /// prepare checks its part as a transaction and locks it; a decision
    /// applies the part it decides, or drops it. A step of [`Collect`]
    /// moves the fence or forgets decisions behind it, and writes nothing.
    pub fn apply(&mut self, version: Version, command: Command) -> Outcome {
        self.apply_noting(version, command, |_| {})
    }

    /// Applies `command` as [`KvState::apply`] does, telling `noted` of
    /// every key whose [`Versions`] it changes, by writing it or by
    /// forgetting versions no read can see any more, and of every
    /// transaction across shards whose [`Standing`] it changes, possibly
    /// more than once: so that a structure built over the keys, such as a
    /// Merkle tree, can follow.
    pub fn apply_noting(
        &mut self,
        version: Version,
        command: Command,
        mut noted: impl FnMut(Noted<'_>),
    ) -> Outcome {
        debug_assert!(version > self.version, "versions only grow");
        let writes = match command {
            Command::Kv(batch) => match self.locks.conflict(&ReadSet::default(), &batch) {
                None => batch,
                Some(abort) => return Outcome::Aborted(abort),
            },
            Command::Txn(transaction) => match self.check(&transaction) {
                Ok(()) => transaction.into_writes(),
                Err(abort) => return Outcome::Aborted(abort),
            },
            Command::Prepare(prepare) => {
                noted(Noted::Txn(prepare.id()));
                return self.prepare(version, prepare);
            }
            Command::Decide(decide) => {
                noted(Noted::Txn(decide.id()));
                match self.decide(version, &decide) {
                    Ok(writes) => writes,
                    Err(outcome) => return outcome,
                }
            }
            Command::Collect(step) => return self.collect(version, step, &mut noted),
        };
        let mut key = |key: &[u8]| noted(Noted::Key(key));
        self.write(version, writes, &mut key)
    }

    /// Prepares `prepare` at `version`, unless its transaction was decided
    /// already: then this is how. A transaction behind the fence is not
    /// prepared, nor a part its outline does not name.
    fn prepare(&mut self, version: Version, prepare: Prepare) -> Outcome {
        if let Some(outcome) = self.locks.told(prepare.id()) {
            return outcome;
        }
        if self.locks.is_fenced(prepare.deadline()) {
            return Outcome::Aborted(Abort::Fenced(prepare.id()));
        }
        if !self.locks.is_prepared(prepare.id()) {
            let Some(part) = prepare.listed() else {
                return Outcome::Aborted(Abort::Unlisted(prepare.id()));
            };
            if let Err(abort) = self.check(prepare.transaction()) {
                return Outcome::Aborted(abort);
            }
            self.locks.lock(prepare, part);
        }
        Outcome::Prepared(version)
    }

    /// Decides `decide` at `version`: the writes to apply when it commits
    /// a part this state prepared, otherwise how the transaction came out.
    /// A transaction behind the fence that this state does not know of is
    /// not decided: it may have been, and been forgotten.
    fn decide(&mut self, version: Version, decide: &Decide) -> Result<WriteBatch, Outcome> {
        let id = decide.id();
        if let Some(outcome) = self.locks.told(id) {
            return Err(outcome);
        }
        let held = self.locks.is_prepared(id);
        if !held && self.locks.is_fenced(decide.deadline()) {
            return Err(Outcome::Aborted(Abort::Fenced(id)));
        }
        let commits = decide.decision() == Decision::Commit && held;
        let decided = if commits {
            Decided::Committed(version)
        } else {
            Decided::Aborted
        };
        match self
            .locks
            .decide(id, decide.primary(), decide.deadline(), decided)
        {
            Some(prepared) if commits => Ok(prepared.into_transaction().into_writes()),
            Some(_) | None => Err(Outcome::Aborted(Abort::RolledBack(id))),
        }
    }

    /// Takes `step` of forgetting decisions, at `version`, telling `noted`
    /// of each decision it forgets.
    fn collect(
        &mut self,
        version: Version,
        step: Collect,
        noted: &mut impl FnMut(Noted<'_>),
    ) -> Outcome {
        match step {
            Collect::Fence(horizon) => {
                if let Err(abort) = self.locks.fence(horizon) {
                    return Outcome::Aborted(abort);
                }
            }
            Collect::Forget(horizon) => self.locks.forget(horizon, |id| noted(Noted::Txn(id))),
        }
        Outcome::Committed(version)
    }

    /// Applies `writes` at `version`, telling `noted` of each key whose
    /// versions it changed.
    fn write(
        &mut self,
        version: Version,
        writes: WriteBatch,
        noted: &mut impl FnMut(&[u8]),
    ) -> Outcome {
        let entering = self.retention.window(version) != self.retention.window(self.version);
        self.version = version;
        let horizon = self.forgetting();
        for op in writes.into_ops() {
            let (key, value) = match op {
                KvOp::Put { key, value } => (key, Some(value)),
                KvOp::Delete { key } => (key, None),
            };
            noted(&key);
            let history = self.keys.entry(key).or_default();
            history.write(version, value);
            let _forgot = history.forget(horizon);
        }
        if entering {
            self.keys
                .retain(|key, history| keeps(key, history, horizon, &mut *noted));
        }
        Outcome::Committed(version)
    }

    /// Moves every key at or after `at`, with its history, into a new state
    /// at the same version and retention; this state keeps the keys before
    /// `at`. Each half reads at every readable version as the whole did
    /// for its keys.
    #[must_use]
    pub fn split_off(&mut self, at: &[u8]) -> Self {
        // The held version's keys are no longer all here.
        self.held = None;
        Self {
            keys: self.keys.split_off(at),
            version: self.version,
            retention: self.retention,
            locks: self.locks.split_off(at),
            held: None,
        }
    }

    /// Holds the current version readable, with every key's versions as
    /// they are, to be cut a chunk at a time by [`Held::next_chunk`] while
    /// writes go on: they forget nothing a read at the held version sees
    /// until the last chunk is cut, the state splits or it is held again.
    pub const fn hold(&mut self) -> Held {
        self.held = Some(self.version);
        Held {
            at: self.version,
            after: Some(Bound::Unbounded),
        }
    }

    /// The horizon writes forget behind: the retention's, or the held
    /// version's when that is older.
    fn forgetting(&self) -> Version {
        let horizon = self.horizon();
        self.held
            .map_or(horizon, |held| horizon.min(self.retention.horizon(held)))
    }

    /// Whether a transaction across shards is prepared here and not decided
    /// yet. A shard does not split while one is: its keys could straddle
    /// the halves.
    #[must_use]
    pub fn is_locked(&self) -> bool {
        self.locks.is_locked()
    }

    /// The transactions across shards prepared here and not decided yet:
    /// their primary keys say where to ask how they were decided, and
    /// their deadlines when that may be done.
    pub fn pending(&self) -> impl Iterator<Item = &Prepare> {
        self.locks.pending()
    }

    /// The transactions across shards decided here whose decisions are
    /// still kept, in id order.
    pub fn decisions(&self) -> impl Iterator<Item = (TxnId, Decided)> + '_ {
        self.locks.decisions()
    }

    /// Whether every key, and every part of a transaction prepared here,
    /// is in `span`.
    #[must_use]
    pub fn fits(&self, span: &Span) -> bool {
        self.keys.keys().all(|key| span.contains(key)) && self.locks.fits(span)
    }

    /// Where the transaction across shards `id` stands here, if this
    /// state knows of it.
    #[must_use]
    pub fn standing(&self, id: TxnId) -> Option<Standing> {
        self.locks.standing(id)
    }

    /// The part of the transaction across shards `id` this state holds
    /// prepared, if it holds one: prepared and not decided yet.
    #[must_use]
    pub fn prepared(&self, id: TxnId) -> Option<&Prepare> {
        self.locks.prepared(id)
    }

    /// Where every transaction across shards this state knows of stands,
    /// in id order.
    pub fn standings(&self) -> impl Iterator<Item = (TxnId, Standing)> + '_ {
        self.locks.standings()
    }

    /// How the transaction `id` was decided here, if it was.
    #[must_use]
    pub fn decided(&self, id: TxnId) -> Option<Decided> {
        self.locks.decided(id)
    }

    /// Whether `transaction` may commit now: its read version is readable,
    /// nothing it read was written after it, and no prepared transaction
    /// holds what it touches.
    /// Confirms `read` on this state, the state it read, at its read
    /// version or any later one: its read version, at which it is
    /// serializable.
    ///
    /// Any later state will do. A transaction across shards whose effects
    /// it could have seen elsewhere was prepared here before the read
    /// version, so it is still locked here, or decided after the read
    /// version.
    ///
    /// # Errors
    ///
    /// The [`Abort`] that applying it as a [`Transaction`] would give: a
    /// write after the read version touched what it read, a prepared
    /// transaction holds a key it read, or the read version is forgotten.
    pub fn confirm(&self, read: &ReadOnly) -> Result<Version, Abort> {
        let transaction = read.transaction();
        self.check(transaction).map(|()| transaction.read_at())
    }

    fn check(&self, transaction: &Transaction) -> Result<(), Abort> {
        self.validate(transaction)?;
        self.locks
            .conflict(transaction.reads(), transaction.writes())
            .map_or(Ok(()), Err)
    }

    /// Whether `transaction`'s read version is readable and nothing it read
    /// was written after it.
    fn validate(&self, transaction: &Transaction) -> Result<(), Abort> {
        let read_at = transaction.read_at();
        self.readable(read_at)?;
        let written_since = |key: &[u8], history: &Versions| {
            let version = history.newest();
            (version > read_at).then(|| Abort::Conflict {
                key: key.to_vec(),
                version,
            })
        };
        let reads = transaction.reads();
        let keys = reads
            .keys()
            .iter()
            .filter_map(|key| Some((key.as_slice(), self.keys.get(key)?)));
        let ranges = reads
            .ranges()
            .iter()
            .flat_map(|range| self.histories(range.start(), range.end()));
        keys.chain(ranges)
            .find_map(|(key, history)| written_since(key, history))
            .map_or(Ok(()), Err)
    }

    /// The newest version.
    #[must_use]
    pub const fn version(&self) -> Version {
        self.version
    }

    /// How many versions stay readable.
    #[must_use]
    pub const fn retention(&self) -> Retention {
        self.retention
    }

    /// The oldest version that still reads as it was.
    #[must_use]
    pub const fn horizon(&self) -> Version {
        self.retention.horizon(self.version)
    }

    const fn readable(&self, at: Version) -> Result<(), Unreadable> {
        self.retention.readable(self.version, at)
    }

    /// The state as it was at version `at`.
    ///
    /// # Errors
    ///
    /// When `at` is behind [`KvState::horizon`] or ahead of
    /// [`KvState::version`].
    pub fn view(&self, at: Version) -> Result<View<'_>, Unreadable> {
        self.readable(at)?;
        Ok(View { state: self, at })
    }

    /// The state at its newest version.
    #[must_use]
    pub const fn latest(&self) -> View<'_> {
        View {
            state: self,
            at: self.version,
        }
    }

    /// Every key with the versions of it still readable, in key order.
    pub fn all_versions(&self) -> impl Iterator<Item = (Cow<'_, [u8]>, Cow<'_, Versions>)> {
        self.keys
            .iter()
            .map(|(key, versions)| (Cow::Borrowed(key.as_slice()), Cow::Borrowed(versions)))
    }

    /// The versions of `key` still readable, if it has any.
    #[must_use]
    pub fn versions(&self, key: &[u8]) -> Option<Cow<'_, Versions>> {
        self.keys.get(key).map(Cow::Borrowed)
    }

    /// The newest value of `key`; see [`View::get`].
    #[must_use]
    pub fn get(&self, key: &[u8]) -> Option<Cow<'_, [u8]>> {
        self.latest().get(key)
    }

    /// The newest entries between `start` and `end`; see [`View::range`].
    pub fn range<'a>(
        &'a self,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
    ) -> impl Iterator<Item = (Cow<'a, [u8]>, Cow<'a, [u8]>)> + 'a {
        self.latest().range(start, end)
    }

    /// Every entry at the newest version, in key order.
    #[must_use = "iterators do nothing unless consumed"]
    pub fn iter(&self) -> impl Iterator<Item = (Cow<'_, [u8]>, Cow<'_, [u8]>)> {
        self.latest().range(Bound::Unbounded, Bound::Unbounded)
    }

    /// Every key the state keeps versions of, removed ones included, in
    /// key order.
    pub fn keys(&self) -> impl Iterator<Item = Cow<'_, [u8]>> {
        self.keys.keys().map(|key| Cow::Borrowed(key.as_slice()))
    }

    /// How many keys have a value at the newest version.
    #[must_use]
    pub fn len(&self) -> usize {
        self.iter().count()
    }

    /// Whether no key has a value at the newest version.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.iter().next().is_none()
    }

    /// The bytes the keys take, every kept version included. It walks
    /// every key.
    #[must_use]
    pub fn footprint(&self) -> Footprint {
        self.keys
            .iter()
            .map(|(key, history)| Footprint::of(key, history))
            .fold(Footprint::ZERO, Footprint::saturating_add)
    }

    /// The key to split the state at so that its footprint is cut in two
    /// halves as nearly even as whole keys allow.
    ///
    /// It is the first key past the first whose keys before it take at
    /// least half, or the last key when the last key alone takes more
    /// than half. `None` when the state keeps fewer than two keys, so that
    /// no split leaves both sides with a key. It walks every key twice.
    #[must_use]
    pub fn middle(&self) -> Option<Cow<'_, [u8]>> {
        // Half rounded up, so an even cut is taken at once.
        let half = self.footprint().bytes().div_ceil(2);
        let mut keys = self.keys.iter();
        let (first, kept) = keys.next()?;
        let mut before = Footprint::of(first, kept).bytes();
        let mut last = None;
        for (key, history) in keys {
            if before >= half {
                return Some(Cow::Borrowed(key));
            }
            last = Some(key.as_slice());
            before = before.saturating_add(Footprint::of(key, history).bytes());
        }
        last.map(Cow::Borrowed)
    }

    /// The keys between `start` and `end` with their histories. An empty or
    /// reversed range yields nothing.
    fn histories<'a>(
        &'a self,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
    ) -> impl Iterator<Item = (&'a [u8], &'a Versions)> + 'a {
        is_ordered(start, end)
            .then(|| self.keys.range::<[u8], _>((start, end)))
            .into_iter()
            .flatten()
            .map(|(key, history)| (key.as_slice(), history))
    }

    /// Writes the state as
    ///
    /// ```text
    /// retention u64 | version u64 | keys u64
    /// (key | versions u32 | (version u64 | tag u8 | value?)*)*
    /// locks
    /// ```
    ///
    /// keys in order and each key's versions oldest first; tag 1 carries a
    /// length prefixed value, tag 0 marks a removal. The locks are the
    /// prepared transactions and the decisions.
    ///
    /// # Errors
    ///
    /// When `out` fails or a key or value is too long for its prefix.
    pub fn encode(&self, out: &mut (impl Write + ?Sized)) -> io::Result<()> {
        out.write_all(&self.retention.get().get().to_le_bytes())?;
        out.write_all(&self.version.get().to_le_bytes())?;
        let keys = u64::try_from(self.keys.len()).map_err(io::Error::other)?;
        out.write_all(&keys.to_le_bytes())?;
        for (key, history) in &self.keys {
            put_record(out, key, history)?;
        }
        self.locks.encode(out)
    }

    /// Reads a state written by [`KvState::encode`] off the front of
    /// `reader`.
    ///
    /// # Errors
    ///
    /// [`DecodeError::Truncated`] when the input ends early, and
    /// [`DecodeError::Invalid`] when the retention is zero, keys are out of
    /// order, or a key's versions are empty, out of order or newer than
    /// the state, or the locks repeat a transaction.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let retention = NonZeroU64::new(reader.read()?).ok_or(DecodeError::Invalid)?;
        let version = Version::new(reader.read()?);
        let count = reader.read::<u64>()?;
        let mut state = Self::new(Retention::new(retention));
        state.version = version;
        for _ in 0..count {
            let (key, history) = read_record(reader, version)?;
            state.append(key, history)?;
        }
        state.locks = Locks::decode(reader, version)?;
        Ok(state)
    }

    /// The state's keys cut into chunks by `cut`, in key order. A state
    /// without keys has none.
    #[must_use]
    pub fn chunks(&self, cut: Cut) -> Chunks<'_> {
        Chunks::new(&self.keys, cut, self.version, Bound::Unbounded)
    }

    /// Writes all of the state but its keys: `retention u64 | version u64
    /// | locks`.
    ///
    /// # Errors
    ///
    /// When `out` fails or a lock is too long for its prefix.
    pub fn encode_head(&self, out: &mut (impl Write + ?Sized)) -> io::Result<()> {
        out.write_all(&self.retention.get().get().to_le_bytes())?;
        out.write_all(&self.version.get().to_le_bytes())?;
        self.locks.encode(out)
    }

    /// Puts a state back together from its head, as
    /// [`KvState::encode_head`] wrote it, and its chunks in order, as
    /// [`Chunk::encode`] wrote them. Each chunk must be read whole.
    ///
    /// It does not check where the chunks were cut: a manifest that names
    /// each chunk by its hash does.
    ///
    /// # Errors
    ///
    /// As [`KvState::decode`], and [`DecodeError::Invalid`] when a chunk
    /// is empty or its keys do not come after the last chunk's.
    pub fn assemble<'r>(
        head: &mut Reader<'_>,
        chunks: impl IntoIterator<Item = Reader<'r>>,
    ) -> Result<Self, DecodeError> {
        let retention = NonZeroU64::new(head.read()?).ok_or(DecodeError::Invalid)?;
        let version = Version::new(head.read()?);
        let locks = Locks::decode(head, version)?;
        let mut state = Self {
            locks,
            ..Self::new(Retention::new(retention))
        };
        state.version = version;
        for mut chunk in chunks {
            let count = chunk.read::<u64>()?;
            if count == 0 {
                return Err(DecodeError::Invalid);
            }
            for _ in 0..count {
                let (key, history) = read_record(&mut chunk, version)?;
                state.append(key, history)?;
            }
            chunk.finish()?;
        }
        Ok(state)
    }

    /// Adds `key` with `history` past every key the state holds, as a
    /// state being read back does.
    ///
    /// # Errors
    ///
    /// [`DecodeError::Invalid`] when `key` is not past the last key.
    fn append(&mut self, key: Vec<u8>, history: Versions) -> Result<(), DecodeError> {
        if self
            .keys
            .last_key_value()
            .is_some_and(|(last, _)| *last >= key)
        {
            return Err(DecodeError::Invalid);
        }
        drop(self.keys.insert(key, history));
        Ok(())
    }
}

/// Writes one key's record as [`KvState::encode`] writes it: the length
/// prefixed key, then its versions.
fn put_record(out: &mut (impl Write + ?Sized), key: &[u8], history: &Versions) -> io::Result<()> {
    put_bytes(out, key)?;
    history.encode(out)
}

/// Reads one record [`put_record`] wrote, none of its versions newer than
/// `newest`.
fn read_record(
    reader: &mut Reader<'_>,
    newest: Version,
) -> Result<(Vec<u8>, Versions), DecodeError> {
    let key = reader.bytes()?.to_vec();
    Ok((key, Versions::decode(reader, newest)?))
}

/// A version of a [`KvState`] held to be cut a chunk at a time: see
/// [`KvState::hold`].
#[derive(Debug)]
pub struct Held {
    at: Version,
    /// The keys the next chunk starts after; `None` once every chunk is
    /// cut.
    after: Option<Bound<Vec<u8>>>,
}

impl Held {
    /// The next chunk of the held version, cut by `cut` and encoded as
    /// [`Chunk::encode`] writes it, or `None` past the last, when the
    /// state lets the version go. Resuming after the last chunk's keys
    /// cuts as [`KvState::chunks`] would have at the held version.
    ///
    /// # Errors
    ///
    /// [`Uncut::Moved`] when `state` no longer holds the version: it split,
    /// was held again or is another state. [`Uncut::Io`] when a key or
    /// value is too long for its prefix.
    pub fn next_chunk(&mut self, state: &mut KvState, cut: Cut) -> Result<Option<Vec<u8>>, Uncut> {
        let Some(after) = &self.after else {
            return Ok(None);
        };
        if state.version != self.at && state.held != Some(self.at) {
            return Err(Uncut::Moved);
        }
        let after = after.as_ref().map(Vec::as_slice);
        let Some(chunk) = Chunks::new(&state.keys, cut, self.at, after).next() else {
            self.after = None;
            if state.held == Some(self.at) {
                state.held = None;
            }
            return Ok(None);
        };
        let mut bytes = Vec::new();
        chunk.encode(&mut bytes)?;
        self.after = Some(Bound::Excluded(chunk.last().to_vec()));
        Ok(Some(bytes))
    }
}

/// Why a held version was not cut into chunks.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Uncut {
    /// The state no longer holds the version: it split, was held again or
    /// was replaced since.
    #[error("the state moved on since it was held")]
    Moved,
    /// A key, value or lock is too long for its prefix.
    #[error(transparent)]
    Io(#[from] io::Error),
}

impl From<Uncut> for io::Error {
    fn from(uncut: Uncut) -> Self {
        match uncut {
            Uncut::Io(error) => error,
            other @ Uncut::Moved => Self::other(other),
        }
    }
}

/// The state as it was at one version.
#[derive(Debug, Clone, Copy)]
pub struct View<'a> {
    state: &'a KvState,
    at: Version,
}

impl<'a> View<'a> {
    /// The version it shows.
    #[must_use]
    pub const fn at(self) -> Version {
        self.at
    }

    /// The value of `key` at this version.
    #[must_use]
    pub fn get(self, key: &[u8]) -> Option<Cow<'a, [u8]>> {
        self.state.keys.get(key)?.at(self.at).map(Cow::Borrowed)
    }

    /// The entries with keys between `start` and `end` at this version, in
    /// key order. An empty or reversed range yields nothing.
    pub fn range(
        self,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
    ) -> impl Iterator<Item = (Cow<'a, [u8]>, Cow<'a, [u8]>)> + 'a {
        let at = self.at;
        self.state
            .histories(start, end)
            .filter_map(move |(key, history)| {
                Some((Cow::Borrowed(key), Cow::Borrowed(history.at(at)?)))
            })
    }
}

verus! {

/// The versions of one key's value that are still readable, oldest
/// first, each a value or a removal, each newer than the one before.
///
/// It encodes as the count of versions, `u32`, then each version, `u64`,
/// with tag `1` and a length prefixed value, or tag `0` for a removal.
///
/// Verus proves the reads and forgetting for histories of every length
/// (`verus/README.md`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Versions(Vec<(Version, Option<Vec<u8>>)>);

/// The entries of `history` at or before version `at`, in proofs: a read
/// at `at` sees the last of them.
pub open spec fn seen(history: Seq<(Version, Option<Vec<u8>>)>, at: int) -> int
    decreases history.len(),
{
    if history.len() == 0 || history[0].0.raw() > at {
        0
    } else {
        1 + seen(history.drop_first(), at)
    }
}

impl Versions {
    /// The entries, in proofs.
    pub closed spec fn entries(self) -> Seq<(Version, Option<Vec<u8>>)> {
        self.0@
    }

    /// Each version is newer than the one before: what `decode` checks
    /// and `write` and `forget` keep.
    pub closed spec fn ordered(self) -> bool {
        forall|i: int, j: int|
            0 <= i < j < self.0.len() ==> #[trigger] self.0[i].0.raw() < #[trigger] self.0[j].0.raw()
    }

    /// The entry a read at `at` sees, in proofs: the last one written at or
    /// before it.
    pub closed spec fn visible(self, at: int) -> Option<(Version, Option<Vec<u8>>)> {
        let k = seen(self.0@, at);
        if k == 0 {
            None
        } else {
            Some(self.0@[k - 1])
        }
    }

    /// How many entries are at or before `at`: by bisection, as the
    /// versions are ordered.
    #[expect(
        clippy::arithmetic_side_effects,
        clippy::integer_division,
        clippy::indexing_slicing,
        reason = "Verus proves every index in bounds and every step without overflow"
    )]
    fn written(&self, at: Version) -> (count: usize)
        requires
            self.ordered(),
        ensures
            count <= self.0.len(),
            forall|i: int| 0 <= i < count ==> #[trigger] self.0@[i].0.raw() <= at.raw(),
            forall|i: int| count <= i < self.0.len() ==> #[trigger] self.0@[i].0.raw() > at.raw(),
    {
        let (mut low, mut high) = (0_usize, self.0.len());
        while low < high
            invariant
                low <= high <= self.0.len(),
                forall|i: int| 0 <= i < low ==> #[trigger] self.0@[i].0.raw() <= at.raw(),
                forall|i: int| high <= i < self.0.len() ==> #[trigger] self.0@[i].0.raw() > at.raw(),
                forall|i: int, j: int|
                    0 <= i < j < self.0.len() ==> #[trigger] self.0[i].0.raw() < #[trigger] self.0[j].0.raw(),
            decreases high - low,
        {
            let middle = low + (high - low) / 2;
            if self.0[middle].0.get() <= at.get() {
                low = middle + 1;
            } else {
                high = middle;
            }
        }
        low
    }

    /// The entry a read at `at` sees: the last one written at or before it.
    #[expect(
        clippy::arithmetic_side_effects,
        clippy::indexing_slicing,
        reason = "Verus proves the index in bounds"
    )]
    fn entry(&self, at: Version) -> (entry: Option<&(Version, Option<Vec<u8>>)>)
        requires
            self.ordered(),
        ensures
            entry matches Some(e) ==> self.visible(at.raw()) == Some(*e),
            entry is None ==> self.visible(at.raw()) is None,
    {
        let count = self.written(at);
        proof { seen_is_counted(self.0@, at.raw(), count as int); }
        if count == 0 {
            None
        } else {
            Some(&self.0[count - 1])
        }
    }

    /// The value at version `at`: the one written last at or before it.
    #[must_use]
    #[verifier::external_body]
    pub fn at(&self, at: Version) -> Option<&[u8]> {
        self.entry(at).and_then(|(_, value)| value.as_deref())
    }

    /// The version that wrote the key last.
    #[expect(
        clippy::option_if_let_else,
        reason = "Verus has no specification of `map_or`"
    )]
    #[must_use]
    pub fn newest(&self) -> (newest: Version)
        ensures
            self.entries().len() == 0 ==> newest.raw() == 0,
            self.entries().len() > 0 ==> newest == self.entries().last().0,
    {
        match self.0.last() {
            Some(last) => last.0,
            None => Version::new(0),
        }
    }

    /// The versions as they were at `at`: those written at or before it,
    /// borrowed when that is all of them. `None` when all were written
    /// later.
    #[verifier::external]
    #[must_use]
    pub fn as_of(&self, at: Version) -> Option<Cow<'_, Self>> {
        if self.newest() <= at {
            return Some(Cow::Borrowed(self));
        }
        let written = self.0.iter().take_while(|(version, _)| *version <= at);
        let kept: Vec<_> = written.cloned().collect();
        (!kept.is_empty()).then_some(Cow::Owned(Self(kept)))
    }

    /// Records `value` at `version`, the newest. A batch that writes a
    /// key twice keeps the last write.
    #[expect(
        clippy::arithmetic_side_effects,
        clippy::indexing_slicing,
        reason = "Verus proves the index in bounds"
    )]
    fn write(&mut self, version: Version, value: Option<Vec<u8>>)
        requires
            old(self).ordered(),
            old(self).0.len() > 0 ==> old(self).0@.last().0.raw() <= version.raw(),
        ensures
            final(self).ordered(),
            final(self).0.len() > 0,
            final(self).0@.last() == (version, value),
    {
        let len = self.0.len();
        if len > 0 && self.0[len - 1].0.get() == version.get() {
            let _rewritten = self.0.pop();
        }
        self.0.push((version, value));
    }

    /// Drops the versions no read at `horizon` or later can see: all but
    /// the newest at or before it. Says whether it dropped any. Every read
    /// at `horizon` or later sees what it saw before, the version that
    /// wrote the key last stays, and a history that was not empty stays so.
    #[expect(
        clippy::arithmetic_side_effects,
        reason = "Verus proves it cannot underflow"
    )]
    fn forget(&mut self, horizon: Version) -> (forgot: Forgot)
        requires
            old(self).ordered(),
        ensures
            final(self).ordered(),
            forall|at: int| at >= horizon.raw() ==> #[trigger] final(self).visible(at) == old(self).visible(at),
            final(self).entries().len() == 0 <==> old(self).entries().len() == 0,
            old(self).entries().len() > 0 ==> final(self).entries().last() == old(self).entries().last(),
    {
        let ghost before = self.0@;
        let kept = self.written(horizon);
        let dropped = if kept == 0 { 0 } else { kept - 1 };
        drop_front(&mut self.0, dropped);
        proof {
            let after = self.0@;
            assert forall|at: int| at >= horizon.raw() implies #[trigger] self.visible(at) == old(self).visible(at) by {
                seen_partitions(before, at);
                let k = seen(before, at);
                if k < kept {
                    assert(before[k as int].0.raw() <= horizon.raw());
                }
                assert forall|i: int| 0 <= i < k - dropped implies #[trigger] after[i].0.raw() <= at by {
                    assert(after[i] == before[i + dropped]);
                }
                assert forall|i: int| k - dropped <= i < after.len() implies #[trigger] after[i].0.raw() > at by {
                    assert(after[i] == before[i + dropped]);
                }
                seen_is_counted(after, at, k - dropped);
            }
        }
        if dropped == 0 {
            Forgot::Nothing
        } else {
            Forgot::Some
        }
    }

    /// Whether every readable version sees the key removed, so the key can
    /// go. A transaction that read it at a readable version cannot
    /// conflict with the removal either: the removal is not after it.
    #[expect(
        clippy::indexing_slicing,
        reason = "Verus proves the index in bounds"
    )]
    fn is_gone(&self, horizon: Version) -> (gone: bool)
        requires
            self.ordered(),
        ensures
            gone ==> forall|at: int| at >= horizon.raw() ==> #[trigger] self.visible(at) matches Some((_, None)),
    {
        if self.0.len() != 1 {
            return false;
        }
        let (version, value) = &self.0[0];
        let gone = value.is_none() && version.get() <= horizon.get();
        proof {
            if gone {
                assert forall|at: int| at >= horizon.raw() implies #[trigger] self.visible(at) matches Some((_, None)) by {
                    seen_is_counted(self.0@, at, 1);
                }
            }
        }
        gone
    }

    /// Writes the versions.
    ///
    /// # Errors
    ///
    /// When `out` fails or there are too many versions, or a value is too
    /// long, for its prefix.
    #[verifier::external]
    pub fn encode(&self, out: &mut (impl Write + ?Sized)) -> io::Result<()> {
        let count = u32::try_from(self.0.len()).map_err(io::Error::other)?;
        out.write_all(&count.to_le_bytes())?;
        for (version, value) in &self.0 {
            out.write_all(&version.get().to_le_bytes())?;
            match value {
                Some(value) => {
                    out.write_all(&[1])?;
                    put_bytes(out, value)?;
                }
                None => out.write_all(&[0])?,
            }
        }
        Ok(())
    }

    /// Reads versions [`Versions::encode`] wrote, none newer than
    /// `newest`.
    ///
    /// # Errors
    ///
    /// When the input ends early, a tag is unknown, or the versions are
    /// none, out of order or newer than `newest`.
    #[verifier::external]
    pub fn decode(reader: &mut Reader<'_>, newest: Version) -> Result<Self, DecodeError> {
        let count = reader.read::<u32>()?;
        let mut versions: Vec<(Version, Option<Vec<u8>>)> = Vec::new();
        for _ in 0..count {
            let version = Version::new(reader.read()?);
            let value = match reader.read::<u8>()? {
                0 => None,
                1 => Some(reader.bytes()?.to_vec()),
                other => return Err(DecodeError::Tag(other)),
            };
            let ordered = versions.last().is_none_or(|(last, _)| *last < version);
            if !ordered || version > newest {
                return Err(DecodeError::Invalid);
            }
            versions.push((version, value));
        }
        if versions.is_empty() {
            return Err(DecodeError::Invalid);
        }
        Ok(Self(versions))
    }
}

/// `seen` counts the entries at or before `at` when they come first.
proof fn seen_is_counted(history: Seq<(Version, Option<Vec<u8>>)>, at: int, count: int)
    requires
        0 <= count <= history.len(),
        forall|i: int| 0 <= i < count ==> #[trigger] history[i].0.raw() <= at,
        forall|i: int| count <= i < history.len() ==> #[trigger] history[i].0.raw() > at,
    ensures
        seen(history, at) == count,
    decreases history.len(),
{
    if history.len() > 0 && count > 0 {
        let rest = history.drop_first();
        assert forall|i: int| 0 <= i < count - 1 implies #[trigger] rest[i].0.raw() <= at by {
            assert(rest[i] == history[i + 1]);
        }
        assert forall|i: int| count - 1 <= i < rest.len() implies #[trigger] rest[i].0.raw() > at by {
            assert(rest[i] == history[i + 1]);
        }
        seen_is_counted(rest, at, count - 1);
    }
}

/// In an ordered history, the entries `seen` counts come first.
proof fn seen_partitions(history: Seq<(Version, Option<Vec<u8>>)>, at: int)
    requires
        forall|i: int, j: int|
            0 <= i < j < history.len() ==> #[trigger] history[i].0.raw() < #[trigger] history[j].0.raw(),
    ensures
        0 <= seen(history, at) <= history.len(),
        forall|i: int| 0 <= i < seen(history, at) ==> #[trigger] history[i].0.raw() <= at,
        forall|i: int| seen(history, at) <= i < history.len() ==> #[trigger] history[i].0.raw() > at,
    decreases history.len(),
{
    if history.len() > 0 && history[0].0.raw() <= at {
        let rest = history.drop_first();
        assert forall|i: int, j: int| 0 <= i < j < rest.len() implies #[trigger] rest[i].0.raw() < #[trigger] rest[j].0.raw() by {
            assert(rest[i] == history[i + 1] && rest[j] == history[j + 1]);
        }
        seen_partitions(rest, at);
        assert forall|i: int| 0 <= i < seen(history, at) implies #[trigger] history[i].0.raw() <= at by {
            if i > 0 {
                assert(history[i] == rest[i - 1]);
            }
        }
        assert forall|i: int| seen(history, at) <= i < history.len() implies #[trigger] history[i].0.raw() > at by {
            assert(history[i] == rest[i - 1]);
        }
    } else if history.len() > 0 {
        assert forall|i: int| 0 <= i < history.len() implies #[trigger] history[i].0.raw() > at by {
            if i > 0 {
                assert(history[0].0.raw() < history[i].0.raw());
            }
        }
    }
}

/// Drops the first `count` entries of `entries`, keeping the rest in
/// order. Trusted: it is `Vec::drain`, which Verus has no specification
/// of.
#[verifier::external_body]
fn drop_front<T>(entries: &mut Vec<T>, count: usize)
    requires
        count <= old(entries).len(),
    ensures
        final(entries)@ == old(entries)@.subrange(count as int, old(entries).len() as int),
{
    drop(entries.drain(..count));
}

/// Whether forgetting dropped any version.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Forgot {
    Nothing,
    Some,
}

} // verus!

/// Forgets what `history` holds behind `horizon`, telling `noted` of
/// `key` if that changes it, and says whether the key stays.
fn keeps(
    key: &[u8],
    history: &mut Versions,
    horizon: Version,
    noted: &mut impl FnMut(&[u8]),
) -> bool {
    let forgot = history.forget(horizon);
    let kept = !history.is_gone(horizon);
    if forgot == Forgot::Some || !kept {
        noted(key);
    }
    kept
}

/// A [`KvState`] and the last log record applied to it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct LoggedState {
    state: KvState,
    applied: Lsn,
}

impl LoggedState {
    pub(crate) const fn new(state: KvState, applied: Lsn) -> Self {
        Self { state, applied }
    }

    /// Applies the command logged at `lsn`, which must come after
    /// [`LoggedState::applied`], at the version `lsn` names.
    pub(crate) fn apply(&mut self, lsn: Lsn, command: Command) -> Outcome {
        debug_assert!(lsn > self.applied, "records apply in log order");
        self.applied = lsn;
        self.state.apply(Version::from(lsn), command)
    }

    pub(crate) const fn state(&self) -> &KvState {
        &self.state
    }

    /// The last record applied, or [`Lsn::ZERO`].
    pub(crate) const fn applied(&self) -> Lsn {
        self.applied
    }
}

/// Whether `BTreeMap::range` accepts the bounds: it panics when start is
/// after end, or when both exclude the same key.
fn is_ordered(start: Bound<&[u8]>, end: Bound<&[u8]>) -> bool {
    match (start, end) {
        (Bound::Excluded(start), Bound::Excluded(end)) => start < end,
        (
            Bound::Included(start) | Bound::Excluded(start),
            Bound::Included(end) | Bound::Excluded(end),
        ) => start <= end,
        (Bound::Unbounded, _) | (_, Bound::Unbounded) => true,
    }
}

#[cfg(test)]
mod tests;
