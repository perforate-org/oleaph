//! A state cut into chunks by what its keys are, not by where they fall in
//! its encoding.
//!
//! ```text
//! head   version u64 | lookback | clock | locks | ..
//! chunk  keys u64 | (key | versions)*
//! ```
//!
//! A chunk ends after a key when the key's draw says so, with a chance in
//! proportion to the bytes its record takes, so chunks hold about
//! [`Cut::target`] bytes. Whether a chunk ends after a key depends on that
//! key and its record alone, so writing a key changes the chunk that holds
//! it and, when the write moves a cut, the one next to it: every other
//! chunk encodes as it did, and a manifest of chunk hashes changes only
//! there. A chunk also ends once it holds [`Cut::most`] bytes, so a run of
//! keys that the hash never cuts stays bounded.
//!
//! Records are written as [`KvState::encode`] writes them, so the chunks
//! together take about the state's [`Footprint`].

use std::borrow::Cow;
use std::io::{self, Write};
use std::num::NonZeroU64;
use std::ops::Bound;

use oleaph_codec::{DecodeError, Reader, put_bytes};

use super::medium::{Forgetting, Medium, Swept};
use super::{Depth, Footprint, History, Keys, Record, Version, Versions};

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

/// Where a state's chunks end: about every `target` bytes of records, and
/// at the latest once a chunk holds `most`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cut {
    target: NonZeroU64,
    most: NonZeroU64,
}

impl Cut {
    /// About 1 MiB a chunk, at most 4 MiB.
    pub const DEFAULT: Self = Self::new(
        match NonZeroU64::new(1 << 20) {
            Some(target) => target,
            None => NonZeroU64::MIN,
        },
        match NonZeroU64::new(4 << 20) {
            Some(most) => most,
            None => NonZeroU64::MIN,
        },
    );

    /// Chunks of about `target` bytes, ending once they hold `most`.
    #[must_use]
    pub const fn new(target: NonZeroU64, most: NonZeroU64) -> Self {
        Self { target, most }
    }

    /// About how many bytes of records a chunk holds.
    #[must_use]
    pub const fn target(self) -> NonZeroU64 {
        self.target
    }

    /// The bytes of records past which a chunk ends, whatever the hash
    /// says.
    #[must_use]
    pub const fn most(self) -> NonZeroU64 {
        self.most
    }

    /// Whether a chunk that holds `held` bytes of records ends after
    /// `key`, whose own record takes `record`.
    pub(super) fn ends_after(self, key: &[u8], record: Footprint, held: u64) -> bool {
        held >= self.most.get() || self.draws(key, record)
    }

    /// Whether `key`'s draw cuts after it: when the draw's remainder by
    /// `target` falls below `record`, a chance of `record` in `target`,
    /// and always when the record alone is as large.
    fn draws(self, key: &[u8], record: Footprint) -> bool {
        draw(key).checked_rem(self.target.get()).unwrap_or(0) < record.bytes()
    }
}

/// A key's draw: FNV-1a over its bytes, then the `SplitMix64` finalizer to
/// spread the bits. Fixed forever: replicas that draw differently cut
/// differently and disagree on every manifest.
///
/// It need not resist anyone: whoever writes keys can see where they cut
/// with any public hash, and the most a chunk holds bounds the harm. It is
/// fast because every key is drawn each time the state is cut.
fn draw(key: &[u8]) -> u64 {
    const OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0000_0100_0000_01b3;
    let mut hash = key.iter().fold(OFFSET, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(PRIME)
    });
    hash = (hash ^ (hash >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    hash = (hash ^ (hash >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    hash ^ (hash >> 31)
}

impl Default for Cut {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// One chunk of a state: its keys from the first to the last, both kept,
/// as they were at a version.
#[derive(Debug)]
pub struct Chunk<'a, M> {
    medium: &'a M,
    first: Cow<'a, [u8]>,
    last: Cow<'a, [u8]>,
    at: Version,
    newest: Version,
    count: u64,
}

impl<M: Keys> Chunk<'_, M> {
    /// Its first key.
    #[must_use]
    pub fn first(&self) -> &[u8] {
        &self.first
    }

    /// Its last key.
    #[must_use]
    pub fn last(&self) -> &[u8] {
        &self.last
    }

    /// Writes the chunk as `keys u64 | (key | versions)*`, each record as
    /// [`super::KvState::encode`] writes it.
    ///
    /// # Errors
    ///
    /// When `out` fails, the medium fails, or a key or value is too long
    /// for its prefix.
    pub fn encode(&self, out: &mut (impl Write + ?Sized)) -> io::Result<()> {
        out.write_all(&self.count.to_le_bytes())?;
        let records = self.medium.range(
            Bound::Included(&self.first),
            Bound::Included(&self.last),
            Depth::whole(self.newest),
        );
        for record in records {
            let (key, history) = record.map_err(io::Error::other)?;
            if let Some(history) = history.as_of(self.at) {
                put_record(out, &key, &history)?;
            }
        }
        Ok(())
    }
}

/// The chunks of a state, in key order.
#[derive(Debug)]
pub struct Chunks<'a, M: Keys> {
    medium: &'a M,
    keys: M::Range<'a>,
    /// How many keys are left at most: each chunk takes one or more, so
    /// the chunks end even if the medium never did.
    left: u64,
    at: Version,
    newest: Version,
    cut: Cut,
}

impl<'a, M: Keys> Chunks<'a, M> {
    /// The chunks of the keys of `medium` after `after` cut by `cut`, as
    /// they were at `at`; none of the versions it keeps is newer than
    /// `newest`.
    pub(super) fn new(
        medium: &'a M,
        cut: Cut,
        at: Version,
        newest: Version,
        after: Bound<&[u8]>,
    ) -> Self {
        Self {
            medium,
            keys: medium.range(excluded(after), Bound::Unbounded, Depth::whole(newest)),
            left: medium.count(),
            at,
            newest,
            cut,
        }
    }

    /// The next chunk, or `None` past the last.
    fn cut_next(&mut self) -> Result<Option<Chunk<'a, M>>, M::Error> {
        if self.left == 0 {
            return Ok(None);
        }
        let Some(ends) = cut_from(&mut self.keys, self.cut, self.at, |_, _| {})? else {
            return Ok(None);
        };
        self.left = self.left.saturating_sub(ends.count);
        Ok(Some(Chunk {
            medium: self.medium,
            first: ends.first,
            last: ends.last,
            at: self.at,
            newest: self.newest,
            count: ends.count,
        }))
    }
}

/// The bound past `after`: the keys after it.
const fn excluded(after: Bound<&[u8]>) -> Bound<&[u8]> {
    match after {
        Bound::Included(key) | Bound::Excluded(key) => Bound::Excluded(key),
        Bound::Unbounded => Bound::Unbounded,
    }
}

/// Where a chunk begins and ends, and how many keys it holds.
struct Ends<'a> {
    first: Cow<'a, [u8]>,
    last: Cow<'a, [u8]>,
    count: u64,
}

/// Takes the keys of the next chunk off `records`, those with a version at
/// or before `at`, cut by `cut`, handing each to `take` with its versions
/// then, and says where the chunk begins and ends: `None` when no key is
/// left. The one rule every cut follows.
fn cut_from<'a, E>(
    records: &mut impl Iterator<Item = Result<Record<'a>, E>>,
    cut: Cut,
    at: Version,
    mut take: impl FnMut(&[u8], &History<'_>),
) -> Result<Option<Ends<'a>>, E> {
    let mut ends: Option<Ends<'a>> = None;
    let mut held = 0_u64;
    for record in records {
        let (key, history) = record?;
        let Some(history) = history.as_of(at) else {
            continue;
        };
        let footprint = history.footprint(&key);
        take(&key, &history);
        held = held.saturating_add(footprint.bytes());
        let done = cut.ends_after(&key, footprint, held);
        match ends.as_mut() {
            Some(ends) => {
                ends.last = key;
                ends.count = ends.count.saturating_add(1);
            }
            None => {
                ends = Some(Ends {
                    first: key.clone(),
                    last: key,
                    count: 1,
                });
            }
        }
        if done {
            break;
        }
    }
    Ok(ends)
}

/// The chunk of the keys of `medium` after `after`, and none past `until`, as
/// [`Chunks`] cuts it at `at`, none of the versions newer than `newest`, encoded as
/// [`Chunk::encode`] writes it while it is cut, in one pass over its keys,
/// with its last key: `None` past the last.
///
/// # Errors
///
/// When the medium fails, or a key or value is too long for its prefix.
pub(super) fn cut_after<M: Keys>(
    medium: &M,
    cut: Cut,
    (at, newest): (Version, Version),
    (after, until): (Bound<&[u8]>, Bound<&[u8]>),
) -> io::Result<Option<ChunkBytes>> {
    let mut keys = medium.range(excluded(after), until, Depth::whole(newest));
    // The count goes first, once known.
    let mut bytes = vec![0; 8];
    let mut failed = Ok(());
    let ends = cut_from(&mut keys, cut, at, |key, history| {
        if failed.is_ok() {
            failed = put_record(&mut bytes, key, history);
        }
    })
    .map_err(io::Error::other)?;
    failed?;
    let Some(ends) = ends else {
        return Ok(None);
    };
    if let Some(count) = bytes.get_mut(..8) {
        count.copy_from_slice(&ends.count.to_le_bytes());
    }
    Ok(Some((bytes, ends.last.into_owned())))
}

impl<'a, M: Keys> Iterator for Chunks<'a, M> {
    type Item = Result<Chunk<'a, M>, M::Error>;

    fn next(&mut self) -> Option<Self::Item> {
        self.cut_next().transpose()
    }
}

/// A chunk as [`Chunk::encode`] writes it, and its last key.
pub type ChunkBytes = (Vec<u8>, Vec<u8>);

/// A version of a state held to be cut a chunk at a time, and how far it is
/// cut: see [`KvState::hold`](crate::KvState::hold).
#[derive(Debug)]
pub struct Held {
    at: Version,
    /// The keys the next chunk starts after; `None` once every chunk is
    /// cut.
    after: Option<Bound<Vec<u8>>>,
}

impl Held {
    /// The version `at`, none of its chunks cut yet.
    pub(super) const fn at(at: Version) -> Self {
        Self {
            at,
            after: Some(Bound::Unbounded),
        }
    }

    /// The version held.
    pub(super) const fn version(&self) -> Version {
        self.at
    }

    /// Whether every chunk is cut.
    pub(super) const fn is_cut(&self) -> bool {
        self.after.is_none()
    }

    /// Cuts the next chunk of `keys` by `cut`, of a state whose newest
    /// version is `newest`, or goes past them all when none is left.
    pub(super) fn cut_next<M: Keys>(
        &mut self,
        keys: &M,
        cut: Cut,
        newest: Version,
    ) -> io::Result<Option<ChunkBytes>> {
        let Some(after) = &self.after else {
            return Ok(None);
        };
        let after = after.as_ref().map(Vec::as_slice);
        let cut = cut_after(keys, cut, (self.at, newest), (after, Bound::Unbounded))?;
        self.after = cut.as_ref().map(|(_, last)| Bound::Excluded(last.clone()));
        Ok(cut)
    }
}

/// The version a state holds readable, and what writes forgot when it was
/// held.
#[derive(Debug, Clone, Copy)]
pub(super) struct HeldAt {
    at: Version,
    /// What writes forget until it is let go.
    forgetting: Forgetting,
}

impl HeldAt {
    /// Version `at` held, while writes forget as `forgetting` says.
    pub(super) const fn new(at: Version, forgetting: Forgetting) -> Self {
        Self { at, forgetting }
    }

    /// Whether the version held is `at`.
    pub(super) fn is_at(self, at: Version) -> bool {
        self.at == at
    }

    /// What writes forget while it is held.
    pub(super) const fn forgetting(self) -> Forgetting {
        self.forgetting
    }
}

/// How many keys [`clear`] reads before it removes them.
const CLEARED: usize = 1024;

/// Removes the keys of `medium` after `after` up to `until`, none of whose
/// versions is newer than `newest`, with all their versions.
///
/// # Errors
///
/// When the medium fails: some may then be left.
pub(super) fn clear<M: Medium>(
    medium: &mut M,
    newest: Version,
    (after, until): (Option<&[u8]>, Option<&[u8]>),
) -> Result<(), M::Error> {
    let end = until.map_or(Bound::Unbounded, Bound::Included);
    let mut last = after.map(<[u8]>::to_vec);
    loop {
        let start = last.as_deref().map_or(Bound::Unbounded, Bound::Excluded);
        let keys = medium
            .range(start, end, Depth::last(newest))
            .take(CLEARED)
            .map(|record| record.map(|(key, _)| key.into_owned()))
            .collect::<Result<Vec<_>, _>>()?;
        for key in &keys {
            let _gone = medium.sweep_key(key, newest, |_| true, |_, _| (Swept::Gone, ()))?;
        }
        match keys.into_iter().next_back() {
            Some(key) => last = Some(key),
            None => return Ok(()),
        }
    }
}

/// Adds `key` with `history` past `last`, the last key added, to `medium`, as a
/// state being read back does, none of whose versions is newer than `newest`.
///
/// # Errors
///
/// The outer error when the medium fails; the inner one,
/// [`DecodeError::Invalid`], when `key` is not past `last`.
pub(super) fn append<M: Medium>(
    medium: &mut M,
    newest: Version,
    last: &mut Option<Vec<u8>>,
    (key, history): (Vec<u8>, Versions),
) -> Result<Result<(), DecodeError>, M::Error> {
    if last.as_ref().is_some_and(|last| *last >= key) {
        return Ok(Err(DecodeError::Invalid));
    }
    medium.write(&key, newest, |versions| *versions = history)?;
    *last = Some(key);
    Ok(Ok(()))
}

/// Writes one key's record as [`KvState::encode`](crate::KvState::encode) writes it: the length
/// prefixed key, then its versions.
pub(super) fn put_record(
    out: &mut (impl Write + ?Sized),
    key: &[u8],
    history: &History<'_>,
) -> io::Result<()> {
    put_bytes(out, key)?;
    history.encode(out)
}

/// Reads one record [`put_record`] wrote, none of its versions newer than
/// `newest`.
pub(super) fn read_record(
    reader: &mut Reader<'_>,
    newest: Version,
) -> Result<(Vec<u8>, Versions), DecodeError> {
    let key = reader.bytes()?.to_vec();
    Ok((key, Versions::decode(reader, newest)?))
}

#[cfg(test)]
mod tests {
    use crate::Sure;
    use std::collections::BTreeSet;
    use std::num::NonZeroU64;
    use std::ops::Bound;

    use oleaph_codec::{DecodeError, Reader};
    use proptest::prelude::*;

    use super::{Chunk, Chunks, Cut, draw};
    use crate::across::{Deadline, Moments, Primary, TxnId};
    use crate::command::Command;
    use crate::command::two_phase::Prepare;
    use crate::command::txn::WriteBatch;
    use crate::db::draft::Draft;
    use crate::outcome::Outcome;
    use crate::span::SpaceId;
    use crate::state::{HistoryLimit, KvState, Uncut};
    use crate::version::{Retention, Version};

    fn cut(target: u64, most: u64) -> Cut {
        Cut::new(
            NonZeroU64::new(target).unwrap(),
            NonZeroU64::new(most).unwrap(),
        )
    }

    /// A state with `keys`, each written once, then `rewrites` written
    /// again, one batch each.
    fn state(keys: &BTreeSet<Vec<u8>>, rewrites: &[Vec<u8>]) -> KvState {
        let mut state = KvState::default();
        let first = keys.iter().fold(WriteBatch::new(), |batch, key| {
            batch.put(key.clone(), [7; 3])
        });
        let _first = state.apply(Version::new(1), Command::Kv(first)).sure();
        for (version, key) in (2..).zip(rewrites) {
            let batch = WriteBatch::new().put(key.clone(), [9; 5]);
            let _rewritten = state
                .apply(Version::new(version), Command::Kv(batch))
                .sure();
        }
        state
    }

    fn encoded(chunk: &Chunk<'_, crate::Memory>) -> Vec<u8> {
        let mut out = Vec::new();
        chunk.encode(&mut out).unwrap();
        out
    }

    fn parts(state: &KvState, cut: Cut) -> (Vec<u8>, Vec<Vec<u8>>) {
        let mut head = Vec::new();
        state.encode_head(&mut head).unwrap();
        (
            head,
            state
                .chunks(cut)
                .map(Sure::sure)
                .map(|chunk| encoded(&chunk))
                .collect(),
        )
    }

    fn assembled(head: &[u8], chunks: &[Vec<u8>]) -> Result<KvState, DecodeError> {
        let mut head = Reader::new(head);
        let state = KvState::assemble(&mut head, chunks.iter().map(|chunk| Reader::new(chunk)))?;
        head.finish()?;
        Ok(state)
    }

    /// Draws are fixed forever: these are the values every replica cuts
    /// by.
    #[test]
    fn draws_never_change() {
        assert_eq!(draw(b""), 0xf52a_15e9_a9b5_e89b, "empty");
        assert_eq!(draw(b"a"), 0x02c0_bdbf_4814_20f8, "a");
        assert_eq!(draw(b"oleaph"), 0x6aee_c5c7_3030_674c, "oleaph");
    }

    /// A state of the empty key alone, whose footprint is that key's
    /// record.
    fn state_of_empty_key() -> KvState {
        state(&BTreeSet::from([Vec::new()]), &[])
    }

    /// A key cuts when its draw's remainder by the target is below its
    /// record's bytes, and not when it is equal.
    #[test]
    fn a_key_cuts_when_its_remainder_is_below_its_record() {
        let keys: BTreeSet<Vec<u8>> = [Vec::new(), vec![1]].into_iter().collect();
        let state = state(&keys, &[]);
        let record = state_of_empty_key().footprint().sure().bytes();
        // The remainder by `draw - record` is `record`: no cut.
        let equal = cut(draw(b"") - record, u64::MAX);
        assert_eq!(
            state.chunks(equal).map(Sure::sure).count(),
            1,
            "equal does not cut"
        );
        // The remainder by `draw - record + 1` is `record - 1`: a cut.
        let below = cut(draw(b"") - record + 1, u64::MAX);
        assert_eq!(state.chunks(below).map(Sure::sure).count(), 2, "below cuts");
    }

    #[test]
    fn a_state_with_a_prepared_transaction_keeps_it_in_its_head() {
        let mut state = state(&BTreeSet::from([vec![1]]), &[]);
        let mut draft = Draft::new(state.version());
        draft.put([2], [3]);
        let prepare = Prepare::alone(
            TxnId::new(1),
            Primary::new(SpaceId::DEFAULT, [2]),
            Deadline::ZERO,
            draft.into_part(SpaceId::DEFAULT),
        );
        let outcome = state
            .apply(Version::new(2), Command::Prepare(prepare.unwrap()))
            .sure();
        assert_eq!(
            outcome,
            Outcome::Prepared {
                version: Version::new(1),
                moments: Moments::past(Deadline::ZERO)
            },
            "prepared"
        );
        let (head, chunks) = parts(&state, Cut::DEFAULT);
        assert_eq!(assembled(&head, &chunks), Ok(state), "with its lock");
    }

    #[test]
    fn the_default_cut_targets_a_mebibyte() {
        assert_eq!(Cut::default(), Cut::DEFAULT, "default");
        assert_eq!(Cut::DEFAULT.target().get(), 1 << 20, "target");
        assert_eq!(Cut::DEFAULT.most().get(), 4 << 20, "most");
    }

    #[test]
    fn an_empty_state_has_no_chunks_and_assembles_from_its_head() {
        let empty = KvState::default();
        assert_eq!(
            empty.chunks(Cut::DEFAULT).map(Sure::sure).count(),
            0,
            "no chunks"
        );
        let (head, chunks) = parts(&empty, Cut::DEFAULT);
        assert_eq!(assembled(&head, &chunks), Ok(empty), "the head alone");
    }

    #[test]
    fn a_chunk_ends_once_it_holds_the_most() {
        let keys: BTreeSet<Vec<u8>> = (0_u8..10).map(|key| vec![key]).collect();
        let state = state(&keys, &[]);
        // A target no record reaches leaves only the most to cut.
        let bounded = cut(u64::MAX, 1);
        let sizes: Vec<_> = state
            .chunks(bounded)
            .map(Sure::sure)
            .map(|chunk| (chunk.first().to_vec(), chunk.last().to_vec()))
            .collect();
        let one_each: Vec<_> = keys.iter().map(|key| (key.clone(), key.clone())).collect();
        assert_eq!(sizes, one_each, "a chunk a key");
        let unbounded = cut(u64::MAX, u64::MAX);
        let whole: Vec<_> = state
            .chunks(unbounded)
            .map(Sure::sure)
            .map(|chunk| (chunk.first().to_vec(), chunk.last().to_vec()))
            .collect();
        assert_eq!(whole, vec![(vec![0], vec![9])], "one chunk");
    }

    #[test]
    fn a_record_as_large_as_the_target_always_cuts() {
        let keys: BTreeSet<Vec<u8>> = (0_u8..10).map(|key| vec![key]).collect();
        let state = state(&keys, &[]);
        assert_eq!(state.chunks(cut(1, u64::MAX)).count(), 10, "every key cuts");
    }

    #[test]
    fn assembling_refuses_empty_or_unordered_chunks() {
        let keys: BTreeSet<Vec<u8>> = (0_u8..4).map(|key| vec![key]).collect();
        let (head, chunks) = parts(&state(&keys, &[]), cut(1, u64::MAX));
        let empty = 0_u64.to_le_bytes().to_vec();
        let mut with_empty = chunks.clone();
        with_empty.insert(1, empty);
        assert_eq!(
            assembled(&head, &with_empty),
            Err(DecodeError::Invalid),
            "empty"
        );
        let mut swapped = chunks.clone();
        swapped.swap(0, 1);
        assert_eq!(
            assembled(&head, &swapped),
            Err(DecodeError::Invalid),
            "unordered"
        );
        let mut repeated = chunks.clone();
        repeated.push(chunks[3].clone());
        assert_eq!(
            assembled(&head, &repeated),
            Err(DecodeError::Invalid),
            "repeated"
        );
        let mut trailing = chunks;
        trailing[0].push(0);
        assert_eq!(
            assembled(&head, &trailing),
            Err(DecodeError::Trailing),
            "trailing"
        );
    }

    /// The chunks of `state` at `at`, cut one at a time, each resumed after
    /// the last key of the one before.
    fn resumed(state: &KvState, cut: Cut, at: Version) -> Vec<Vec<u8>> {
        let mut chunks = Vec::new();
        let mut after = Vec::new();
        loop {
            let bound = if chunks.is_empty() {
                Bound::Unbounded
            } else {
                Bound::Excluded(after.as_slice())
            };
            let Some(chunk) = Chunks::new(&state.keys, cut, at, state.version, bound)
                .next()
                .map(Sure::sure)
            else {
                return chunks;
            };
            chunks.push(encoded(&chunk));
            after = chunk.last().to_vec();
        }
    }

    /// What `state` reads at each version from `from` to `to`.
    fn reads(state: &KvState, from: Version, to: Version) -> Vec<Vec<(Vec<u8>, Vec<u8>)>> {
        (from.get()..=to.get())
            .map(|at| {
                let view = state.view(Version::new(at)).unwrap();
                view.range(Bound::Unbounded, Bound::Unbounded)
                    .map(Sure::sure)
                    .map(|(key, value)| (key.to_vec(), value.to_vec()))
                    .collect()
            })
            .collect()
    }

    #[test]
    fn a_held_version_is_not_part_of_the_state() {
        let mut state = state(&BTreeSet::from([vec![1]]), &[]);
        let unheld = state.clone();
        let _held = state.hold();
        assert!(state.holds(Version::new(1)), "held");
        assert_eq!(state, unheld, "equal all the same");
    }

    #[test]
    fn states_differ_by_each_thing_they_hold() {
        let one = state(&BTreeSet::from([vec![1]]), &[]);
        let other = state(&BTreeSet::from([vec![2]]), &[]);
        assert_ne!(one, other, "keys");
        let mut later = one.clone();
        let _empty = later
            .apply(Version::new(2), Command::Kv(WriteBatch::new()))
            .sure();
        assert_eq!(later.version(), Version::new(2), "an empty batch moves on");
        assert_ne!(one, later, "version");
        let kept = |versions| KvState::new(Retention::new(NonZeroU64::new(versions).unwrap()));
        assert_ne!(kept(1), kept(2), "retention");
        let mut locked = one;
        let mut draft = Draft::new(locked.version());
        draft.put([3], [3]);
        let prepare = Prepare::alone(
            TxnId::new(1),
            Primary::new(SpaceId::DEFAULT, [3]),
            Deadline::ZERO,
            draft.into_part(SpaceId::DEFAULT),
        );
        let _prepared = locked
            .apply(Version::new(2), Command::Prepare(prepare.unwrap()))
            .sure();
        assert_eq!(locked.keys, later.keys, "the same keys");
        assert_ne!(locked, later, "locks");
    }

    #[test]
    fn a_held_version_is_let_go_once_cut_or_split() {
        let keys: BTreeSet<Vec<u8>> = (0_u8..4).map(|key| vec![key]).collect();
        let mut state = state(&keys, &[]);
        let mut held = state.hold();
        // One more than a chunk a key, so a cutter that never ends stops.
        let chunks: Vec<_> =
            std::iter::from_fn(|| state.next_chunk(&mut held, cut(1, u64::MAX)).unwrap())
                .map(|(chunk, _)| chunk)
                .take(5)
                .collect();
        assert_eq!(chunks.len(), 4, "a chunk a key");
        assert!(state.held.is_none(), "let go once cut");
        assert!(
            state.next_chunk(&mut held, Cut::DEFAULT).unwrap().is_none(),
            "done"
        );
        let mut split = state.hold();
        let _right = state.split_off(&[2], crate::Memory::default()).sure();
        let _later = state
            .apply(
                Version::new(2),
                Command::Kv(WriteBatch::new().put([0], [1])),
            )
            .sure();
        assert!(
            matches!(
                state.next_chunk(&mut split, Cut::DEFAULT),
                Err(Uncut::Moved)
            ),
            "let go once split"
        );
        let _again = state.hold();
        assert!(
            matches!(
                state.next_chunk(&mut split, Cut::DEFAULT),
                Err(Uncut::Moved)
            ),
            "another version is held"
        );
        assert!(
            state.next_chunk(&mut held, Cut::DEFAULT).unwrap().is_none(),
            "done, however far the state moved on"
        );
    }

    fn key_sets() -> impl Strategy<Value = BTreeSet<Vec<u8>>> {
        proptest::collection::btree_set(proptest::collection::vec(any::<u8>(), 1..4), 0..60)
    }

    proptest! {
        /// The head and the chunks put the state back together, whatever
        /// the cut.
        #[test]
        fn chunks_put_the_state_back_together(
            keys in key_sets(),
            rewrites in proptest::collection::vec(proptest::collection::vec(any::<u8>(), 1..4), 0..8),
            target in 1..400_u64,
            most in 1..800_u64,
        ) {
            let state = state(&keys, &rewrites);
            let (head, chunks) = parts(&state, cut(target, most));
            prop_assert_eq!(assembled(&head, &chunks), Ok(state.clone()), "assembled");
            let mut whole = Vec::new();
            state.encode(&mut whole).unwrap();
            let records: usize = chunks.iter().map(|chunk| chunk.len().saturating_sub(8)).sum();
            prop_assert_eq!(
                u64::try_from(records).unwrap(),
                state.footprint().sure().bytes(),
                "the records take the footprint"
            );
        }

        /// Writing one key changes at most the chunk that holds it and the
        /// one next to it, when no chunk is cut for holding the most.
        #[test]
        fn a_write_changes_at_most_two_chunks(
            keys in key_sets(),
            written in proptest::collection::vec(any::<u8>(), 1..4),
            target in 8..200_u64,
        ) {
            let by_hash = cut(target, u64::MAX);
            let before = state(&keys, &[]);
            let after = state(&keys, &[written]);
            let (_, old) = parts(&before, by_hash);
            let (_, new) = parts(&after, by_hash);
            let old: BTreeSet<_> = old.into_iter().collect();
            let fresh = new.iter().filter(|chunk| !old.contains(*chunk)).count();
            prop_assert!(fresh <= 2, "{} chunks changed", fresh);
        }

        /// A held version cuts, a chunk at a time while writes go on, into
        /// chunks that read at every version the held one could as the
        /// state did then, and as a cut without writes, resumed or not.
        #[test]
        fn a_held_version_cuts_as_it_was(
            keys in key_sets(),
            writes in proptest::collection::vec(
                (proptest::collection::vec(any::<u8>(), 1..4), any::<bool>()),
                0..40,
            ),
            target in 1..200_u64,
            kept in 1..6_u64,
            limit in 1..40_u64,
        ) {
            let retention = Retention::new(NonZeroU64::new(kept).unwrap());
            let limit = HistoryLimit::new(NonZeroU64::new(limit).unwrap());
            let mut state = KvState::new(retention).limited(limit);
            let first = keys.iter().fold(WriteBatch::new(), |batch, key| {
                batch.put(key.clone(), [7; 3])
            });
            let _first = state.apply(Version::new(1), Command::Kv(first)).sure();
            let (early, late) = writes.split_at(writes.len().div_ceil(2));
            let write = |held: &mut KvState, version: u64, (key, put): &(Vec<u8>, bool)| {
                let batch = if *put {
                    WriteBatch::new().put(key.clone(), [9; 5])
                } else {
                    WriteBatch::new().delete(key.clone())
                };
                let _written = held.apply(Version::new(version), Command::Kv(batch)).sure();
            };
            for (version, written) in (2..).zip(early) {
                write(&mut state, version, written);
            }
            let then = state.clone();
            let mut held = state.hold();
            let at = then.version();
            let by = cut(target, u64::MAX);
            let whole: Vec<_> = then.chunks(by).map(Sure::sure).map(|chunk| encoded(&chunk)).collect();
            prop_assert_eq!(&resumed(&then, by, at), &whole, "resumed without writes");
            for (version, written) in (at.get().saturating_add(1)..).zip(late) {
                write(&mut state, version, written);
            }
            let mut head = Vec::new();
            then.encode_head(&mut head).unwrap();
            // At most a chunk a key, so a cutter that never ends stops.
            let cut_held: Vec<_> = std::iter::from_fn(|| state.next_chunk(&mut held, by).unwrap())
                .map(|(chunk, _)| chunk)
                .take(then.keys().count().saturating_add(1))
                .collect();
            let back = assembled(&head, &cut_held).unwrap();
            let horizon = then.horizon();
            prop_assert_eq!(reads(&back, horizon, at), reads(&then, horizon, at), "reads");
        }

        #[test]
        fn assembling_arbitrary_bytes_never_panics(
            head in proptest::collection::vec(any::<u8>(), 0..40),
            chunk in proptest::collection::vec(any::<u8>(), 0..40),
        ) {
            drop(KvState::assemble(&mut Reader::new(&head), [Reader::new(&chunk)]));
        }
    }
}
