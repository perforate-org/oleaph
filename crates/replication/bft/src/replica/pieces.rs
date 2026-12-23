//! The chunks of a state at a checkpoint, as they are handed over to be
//! kept: one the state held at the checkpoint before is named, not
//! written again.
//!
//! What only ever grows is cut as it comes ([`Roll`]). The keys of a shard
//! are cut again at each checkpoint only where the blocks since the last
//! one wrote ([`Recut`]).
//!
//! [`oleaph_shard::ShardState::chunks_after`] cuts the keys by what they are: whether a chunk
//! ends after a key depends on that key's record and the records since the
//! chunk began. So a chunk that began after the same key and holds no key
//! written since is cut as it was, byte for byte, and its hash is the one
//! the last checkpoint named. Past a write, the cuts fall where they fell
//! as soon as one does: from there, every chunk is the one before.
//!
//! [`Recut`] remembers each chunk of keys of the last checkpoint by the key
//! it began after, and the keys written since. At the next checkpoint it
//! keeps each chunk that begins where a cut fell and holds none of them,
//! and cuts the rest afresh. The chunks are those a cut of all the keys
//! makes, so the manifest and its root are too: replicas that remember
//! differently, having restarted or not, name the same state alike.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::ops::Bound;

use crate::checkpoint::ChunkHash;

/// One chunk of a state at a checkpoint, as the replica hands it over to
/// be kept.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Piece {
    /// Cut afresh, with its hash: the store may lack it.
    Fresh(ChunkHash, Vec<u8>),
    /// The chunk of this hash, which the state at the replica's last
    /// checkpoint holds, and so the store too.
    Kept(ChunkHash),
}

impl Piece {
    /// `bytes`, cut afresh.
    pub(crate) fn fresh(bytes: Vec<u8>) -> Self {
        Self::Fresh(ChunkHash::of(&bytes), bytes)
    }

    /// Its bytes, if it was cut afresh.
    pub(crate) fn into_fresh(self) -> Option<Vec<u8>> {
        match self {
            Self::Fresh(_, bytes) => Some(bytes),
            Self::Kept(_) => None,
        }
    }

    /// The hash of the chunk.
    pub(crate) const fn hash(&self) -> ChunkHash {
        match self {
            Self::Fresh(hash, _) | Self::Kept(hash) => *hash,
        }
    }
}

/// Whether a checkpoint handed over the chunk of something that does not
/// change, by its hash.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Handed(Option<ChunkHash>);

impl Handed {
    /// The chunk, which holds `bytes`, for a checkpoint: from now on the
    /// store has it.
    pub(crate) fn cut(&mut self, bytes: impl FnOnce() -> Vec<u8>) -> Piece {
        if let Some(hash) = self.0 {
            return Piece::Kept(hash);
        }
        let piece = Piece::fresh(bytes());
        self.0 = Some(piece.hash());
        piece
    }
}

/// Always alike: it only spares work.
impl PartialEq for Handed {
    fn eq(&self, _other: &Self) -> bool {
        true
    }
}

impl Eq for Handed {}

/// Entries that are only ever added, in the order they came, cut into
/// chunks as they come: a chunk is full once it holds [`Roll::FULL`]
/// bytes, and never changes after. A checkpoint hands over the chunks
/// filled since the last and the one being filled, however many there
/// are before.
#[derive(Debug, Clone, Default)]
pub(crate) struct Roll {
    /// The full chunks: the bytes of those no checkpoint handed over yet.
    full: Vec<Piece>,
    /// The entries after them.
    open: Vec<u8>,
}

impl Roll {
    /// How many bytes fill a chunk.
    pub(crate) const FULL: usize = 1_048_576;

    /// Adds the entry `write` writes.
    ///
    /// # Errors
    ///
    /// When `write` fails: nothing is added then.
    pub(crate) fn push(
        &mut self,
        write: impl FnOnce(&mut Vec<u8>) -> io::Result<()>,
    ) -> io::Result<()> {
        let before = self.open.len();
        let written = write(&mut self.open);
        if written.is_err() {
            self.open.truncate(before);
        }
        if self.open.len() >= Self::FULL {
            self.full.push(Piece::fresh(std::mem::take(&mut self.open)));
        }
        written
    }

    /// Its chunks, in order, for a checkpoint: from now on the store has
    /// the full ones.
    pub(crate) fn cut(&mut self) -> Vec<Piece> {
        let full = self.full.iter_mut();
        let mut pieces: Vec<Piece> = full
            .map(|piece| {
                let kept = Piece::Kept(piece.hash());
                std::mem::replace(piece, kept)
            })
            .collect();
        if !self.open.is_empty() {
            pieces.push(Piece::fresh(self.open.clone()));
        }
        pieces
    }
}

/// What a ledger remembers of the chunks of keys at its last checkpoint,
/// and the keys it wrote since.
///
/// It only spares work: two ledgers that hold the same state are equal
/// whatever each remembers, and a ledger that remembers nothing cuts all
/// its keys afresh, to the same chunks.
#[derive(Debug, Clone, Default)]
pub(crate) struct Recut {
    /// Each chunk of keys of the last checkpoint, by the last key of the
    /// chunk before it, `None` for the first.
    chunks: BTreeMap<Option<Vec<u8>>, Chunk>,
    /// The last key of the last chunk.
    end: Option<Vec<u8>>,
    /// The keys written since.
    written: BTreeSet<Vec<u8>>,
}

/// A chunk of keys a checkpoint named.
#[derive(Debug, Clone)]
struct Chunk {
    last: Vec<u8>,
    hash: ChunkHash,
}

impl PartialEq for Recut {
    fn eq(&self, _other: &Self) -> bool {
        true
    }
}

impl Eq for Recut {}

impl Recut {
    /// Notes that `key` was written, or forgotten: the chunk that holds
    /// it is cut afresh.
    pub(crate) fn write(&mut self, key: &[u8]) {
        if !self.chunks.is_empty() {
            let _new = self.written.insert(key.to_vec());
        }
    }

    /// The chunks of keys of a state, in order: those it remembers kept,
    /// the rest cut afresh by `after`, which cuts the chunk of keys after
    /// the one whose last key it is given, or the first, with its last key,
    /// as [`oleaph_shard::ShardState::chunks_after`] cuts them. It remembers them in place of
    /// the last, for the next cut.
    ///
    /// # Errors
    ///
    /// When `after` fails. It then remembers what it did.
    pub(crate) fn cut(
        &mut self,
        mut after: impl FnMut(Option<&[u8]>) -> io::Result<Option<(Vec<u8>, Vec<u8>)>>,
    ) -> io::Result<Vec<Piece>> {
        let mut pieces = Vec::new();
        let mut chunks = BTreeMap::new();
        let mut from: Option<Vec<u8>> = None;
        while let Some((piece, chunk)) = self.next(from.as_deref(), &mut after)? {
            pieces.push(piece);
            let last = chunk.last.clone();
            let _new = chunks.insert(from, chunk);
            from = Some(last);
        }
        *self = Self {
            chunks,
            end: from,
            written: BTreeSet::new(),
        };
        Ok(pieces)
    }

    /// The last key of the last chunk the last cut made: `None` when it
    /// made none.
    pub(crate) fn end(&self) -> Option<&[u8]> {
        self.end.as_deref()
    }

    /// The chunk that begins after `from`, kept or cut afresh by `after`,
    /// as [`Recut::cut`] says: `None` past the last.
    fn next(
        &self,
        from: Option<&[u8]>,
        after: &mut impl FnMut(Option<&[u8]>) -> io::Result<Option<(Vec<u8>, Vec<u8>)>>,
    ) -> io::Result<Option<(Piece, Chunk)>> {
        if let Some(chunk) = self.kept(from) {
            return Ok(Some((Piece::Kept(chunk.hash), chunk.clone())));
        }
        Ok(after(from)?.map(|(bytes, last)| {
            let piece = Piece::fresh(bytes);
            let hash = piece.hash();
            (piece, Chunk { last, hash })
        }))
    }

    /// The chunk it remembers that begins after `after`, if it holds no
    /// key written since: past the last, none was written either, since a
    /// chunk cut afresh there would go on.
    fn kept(&self, after: Option<&[u8]>) -> Option<&Chunk> {
        let chunk = self.chunks.get(&after.map(<[u8]>::to_vec))?;
        let from = after.map_or(Bound::Unbounded, Bound::Excluded);
        let to = if self.end.as_deref() == Some(chunk.last.as_slice()) {
            Bound::Unbounded
        } else {
            Bound::Included(chunk.last.as_slice())
        };
        self.written
            .range::<[u8], _>((from, to))
            .next()
            .is_none()
            .then_some(chunk)
    }
}

#[cfg(test)]
mod tests {
    use std::io;
    use std::num::NonZeroU64;

    use oleaph_storage::{Command, Cut, KvState, Noted, Retention, Sure as _, Version, WriteBatch};
    use proptest::prelude::*;

    use super::{Piece, Recut, Roll};
    use crate::checkpoint::ChunkHash;

    /// Small chunks, so that a few keys make many.
    const CUT: Cut = Cut::new(NonZeroU64::new(96).unwrap(), NonZeroU64::new(400).unwrap());

    /// A write to one of few keys: a put of a value of some length, or a
    /// delete.
    #[derive(Debug, Clone)]
    enum Op {
        Put(u8, usize),
        Delete(u8),
        /// A checkpoint.
        Cut,
    }

    fn op() -> impl Strategy<Value = Op> {
        prop_oneof![
            6 => (any::<u8>(), 0_usize..48).prop_map(|(key, len)| Op::Put(key, len)),
            2 => any::<u8>().prop_map(Op::Delete),
            1 => Just(Op::Cut),
        ]
    }

    /// The hash of each chunk of keys of `state`, all cut afresh.
    fn afresh(state: &KvState) -> Vec<ChunkHash> {
        state
            .chunks(CUT)
            .map(|chunk| {
                let mut bytes = Vec::new();
                chunk.sure().encode(&mut bytes).unwrap();
                ChunkHash::of(&bytes)
            })
            .collect()
    }

    /// The pieces of `state` that `recut` cuts, and how many it kept.
    fn recut(recut: &mut Recut, state: &KvState) -> (Vec<ChunkHash>, usize) {
        let pieces = recut.cut(|after| state.chunk_after(CUT, after)).unwrap();
        let kept = pieces
            .iter()
            .filter(|piece| matches!(piece, Piece::Kept(_)))
            .count();
        (pieces.iter().map(Piece::hash).collect(), kept)
    }

    /// Applies `batch` at the next version, noting what it changed.
    fn apply(state: &mut KvState, recut: &mut Recut, batch: WriteBatch) {
        let version = Version::new(state.version().get().checked_add(1).unwrap());
        let _applied = state
            .apply_noting(version, state.now(), Command::Kv(batch), |noted| {
                if let Noted::Key(key, _) = noted {
                    recut.write(key);
                }
            })
            .sure();
    }

    #[test]
    fn a_chunk_no_write_touched_is_kept() {
        let mut state = KvState::default();
        let mut cuts = Recut::default();
        let batch = (0_u16..200).fold(WriteBatch::new(), |batch, key| {
            batch.put(key.to_be_bytes(), [1; 8])
        });
        apply(&mut state, &mut cuts, batch);
        let (first, none) = recut(&mut cuts, &state);
        assert_eq!(first, afresh(&state), "the chunks afresh");
        assert_eq!(none, 0, "none remembered");
        assert!(first.len() > 8, "many chunks");
        let (again, all) = recut(&mut cuts, &state);
        assert_eq!(again, first, "the same");
        assert_eq!(all, first.len(), "all kept");
        apply(
            &mut state,
            &mut cuts,
            WriteBatch::new().put(100_u16.to_be_bytes(), [2; 8]),
        );
        let (after, most) = recut(&mut cuts, &state);
        assert_eq!(after, afresh(&state), "as afresh");
        assert!(most + 2 >= after.len(), "all but those by the write kept");
        apply(
            &mut state,
            &mut cuts,
            WriteBatch::new().put(500_u16.to_be_bytes(), [3; 8]),
        );
        let (appended, before_it) = recut(&mut cuts, &state);
        assert_eq!(appended, afresh(&state), "a key past the last");
        assert_eq!(before_it + 1, appended.len(), "the last cut afresh");
    }

    #[test]
    fn nothing_is_kept_of_a_state_that_had_no_keys() {
        let state = KvState::default();
        let mut cuts = Recut::default();
        assert_eq!(recut(&mut cuts, &state), (Vec::new(), 0), "no chunks");
        assert_eq!(recut(&mut cuts, &state), (Vec::new(), 0), "still none");
    }

    #[test]
    fn what_a_ledger_remembers_is_no_part_of_it() {
        let mut state = KvState::default();
        let mut remembering = Recut::default();
        apply(
            &mut state,
            &mut remembering,
            WriteBatch::new().put("a", "1"),
        );
        let _cut = recut(&mut remembering, &state);
        assert_eq!(remembering, Recut::default(), "equal");
    }

    proptest! {
        #[test]
        fn chunks_cut_again_are_those_cut_afresh(
            ops in proptest::collection::vec(op(), 1..200),
            retention in 1_u64..40,
        ) {
            // A short retention forgets versions of keys no write touched.
            let mut state = KvState::new(Retention::new(NonZeroU64::new(retention).unwrap()));
            let mut cuts = Recut::default();
            for op in ops {
                let batch = match op {
                    Op::Put(key, len) => WriteBatch::new().put([key], vec![key; len]),
                    Op::Delete(key) => WriteBatch::new().delete([key]),
                    Op::Cut => {
                        let (cut, _kept) = recut(&mut cuts, &state);
                        prop_assert_eq!(cut, afresh(&state));
                        continue;
                    }
                };
                apply(&mut state, &mut cuts, batch);
            }
            let (cut, _kept) = recut(&mut cuts, &state);
            prop_assert_eq!(cut, afresh(&state));
        }
    }

    fn push(roll: &mut Roll, fill: u8, len: usize) {
        roll.push(|out| {
            out.extend(std::iter::repeat_n(fill, len));
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn a_checkpoint_hands_a_full_chunk_over_once_and_the_open_one_each_time() {
        let mut roll = Roll::default();
        assert_eq!(roll.cut(), [], "none of nothing");
        push(&mut roll, 1, Roll::FULL - 1);
        for _ in 0..2 {
            let pieces = roll.cut();
            assert_eq!(
                pieces,
                [Piece::fresh(vec![1; Roll::FULL - 1])],
                "it may grow"
            );
        }
        push(&mut roll, 1, 1);
        push(&mut roll, 2, 3);
        let full = Piece::fresh(vec![1; Roll::FULL]);
        let open = Piece::fresh(vec![2; 3]);
        assert_eq!(roll.cut(), [full.clone(), open.clone()]);
        assert_eq!(roll.cut(), [Piece::Kept(full.hash()), open]);
    }

    #[test]
    fn an_entry_that_does_not_encode_leaves_nothing() {
        let mut roll = Roll::default();
        push(&mut roll, 1, 2);
        let failed = roll.push(|out| {
            out.push(9);
            Err(io::Error::other("no"))
        });
        assert!(failed.is_err());
        assert_eq!(roll.cut(), [Piece::fresh(vec![1; 2])]);
    }
}
