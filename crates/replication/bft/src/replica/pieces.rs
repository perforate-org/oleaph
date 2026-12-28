//! The chunks of a state at a checkpoint, as they are handed over to be
//! kept: one the state held at the checkpoint before is named, not
//! written again.
//!
//! What only ever grows is cut as it comes ([`Roll`]).
//!
//! The keys of a shard are in none of them. They are kept as their medium
//! keeps them, and handed over a subtree of the tree over them at a time
//! ([`Larder`]).

use std::sync::Arc;

use oleaph_crypto::merkle::{Digest, Path, Twig};
use oleaph_storage::{Fielded, PagedError, StateLeaves, Stock};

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
///
/// A copy shares all but the last few entries.
#[derive(Debug, Clone, Default)]
pub(crate) struct Roll {
    /// The full chunks: the bytes of those no checkpoint handed over yet.
    full: Vec<Arc<Piece>>,
    /// The entries after them but the last, in runs of [`Roll::RUN`] bytes
    /// at the least.
    runs: Vec<Arc<[u8]>>,
    /// The last entries.
    open: Vec<u8>,
    /// How many bytes the entries after the full chunks are.
    filled: usize,
}

impl Roll {
    /// How many bytes fill a chunk.
    pub(crate) const FULL: usize = 1_048_576;

    /// How many bytes make a run.
    const RUN: usize = 4096;

    /// Adds the entry made of `parts`, one after another.
    pub(crate) fn push(&mut self, parts: &[&[u8]]) {
        for part in parts {
            self.open.extend_from_slice(part);
            self.filled = self.filled.saturating_add(part.len());
        }
        if self.filled >= Self::FULL {
            self.full.push(Arc::new(Piece::fresh(self.unfilled())));
            self.runs.clear();
            self.open.clear();
            self.filled = 0;
        } else if self.open.len() >= Self::RUN {
            self.runs.push(Arc::from(self.open.as_slice()));
            self.open.clear();
        }
    }

    /// The entries after the full chunks.
    fn unfilled(&self) -> Vec<u8> {
        let runs = self.runs.iter().map(AsRef::as_ref);
        let entries: Vec<&[u8]> = runs.chain([self.open.as_slice()]).collect();
        entries.concat()
    }

    /// Its chunks, in order, for a checkpoint: from now on the store has
    /// the full ones.
    pub(crate) fn cut(&mut self) -> Vec<Piece> {
        let full = self.full.iter_mut();
        let mut pieces: Vec<Piece> = full
            .map(|piece| {
                let kept = Arc::new(Piece::Kept(piece.hash()));
                Arc::unwrap_or_clone(std::mem::replace(piece, kept))
            })
            .collect();
        if self.filled > 0 {
            pieces.push(Piece::fresh(self.unfilled()));
        }
        pieces
    }
}

/// How many bytes of keys a twig of a checkpoint holds, about, at most.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Grain(u64);

impl Grain {
    /// Few enough that a member behind takes little that it has, and enough
    /// that the twigs are few beside the keys.
    const LEAST: u64 = 262_144;

    /// Into how many twigs, about, keys of any size go at least before one
    /// holds more than [`Grain::LEAST`]: a member stands still while it finds
    /// them.
    const TWIGS: u64 = 1024;

    /// That of keys that take `held` bytes.
    pub(crate) fn of(held: u64) -> Self {
        Self(held.div_euclid(Self::TWIGS).max(Self::LEAST))
    }

    /// Whether keys that take `bytes` are too many for one twig.
    pub(crate) const fn is_less_than(self, bytes: u64) -> bool {
        self.0 < bytes
    }
}

/// How many twigs one message names at most.
pub(crate) const FAN: usize = 256;

/// How many bytes of leaves go together at most, unless they are one.
const LOAD: usize = 1_048_576;

/// The keys of a state at a checkpoint, to hand over a part at a time: any
/// subtree of the tree over them, by the way there.
#[derive(Debug, Clone)]
pub(crate) struct Larder {
    /// Subtrees of the tree, side by side, all of it together.
    twigs: Vec<Twig>,
    stock: Stock,
}

/// What a [`Larder`] shows of a subtree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Helping {
    /// The subtrees it is made of.
    Twigs(Vec<Twig>),
    /// All of its leaves.
    Leaves(StateLeaves),
}

impl Larder {
    /// That of the keys in `stock`, the tree over which `twigs` make.
    pub(crate) const fn new(twigs: Vec<Twig>, stock: Stock) -> Self {
        Self { twigs, stock }
    }

    /// The hash of each of its twigs, in the order of their keys.
    pub(crate) fn twigs(&self) -> impl Iterator<Item = Digest> + '_ {
        self.twigs.iter().map(Twig::hash)
    }

    /// The leaves of the twig of hash `hash`: `None` when it has none.
    ///
    /// # Errors
    ///
    /// When the keys cannot be read.
    pub(crate) fn leaves(&self, hash: Digest) -> Result<Option<StateLeaves>, PagedError> {
        let twig = self.twigs.iter().find(|twig| twig.hash() == hash);
        twig.map(|twig| self.stock.leaves(twig.first(), twig.last()))
            .transpose()
    }

    /// The subtree `way` leads to: `None` when it leads to none.
    ///
    /// # Errors
    ///
    /// When the keys cannot be read.
    pub(crate) fn help(&self, way: &Path) -> Result<Option<Helping>, PagedError> {
        let (below, rest) = way.follow(&self.twigs, Twig::first);
        let twig = match below {
            [] => return Ok(None),
            [twig] => twig,
            twigs => return Ok(Some(Helping::Twigs(Twig::bundle(twigs, FAN)))),
        };
        let leaves = self.stock.leaves(twig.first(), twig.last())?;
        let (leaves, rest) = rest.follow(&leaves, |(label, _)| label);
        if !rest.is_done() || leaves.is_empty() {
            return Ok(None);
        }
        let sizes = leaves.iter().map(|(_, content)| content.len());
        if leaves.len() > 1 && !(0..=LOAD).contains(&sizes.sum()) {
            let each = leaves
                .chunks(1)
                .filter_map(|leaf| Twig::over(leaf, Fielded::named));
            let each = each.collect::<Vec<_>>();
            return Ok(Some(Helping::Twigs(Twig::bundle(&each, FAN))));
        }
        Ok(Some(Helping::Leaves(leaves.to_vec())))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use oleaph_crypto::merkle::{Path, Twig};
    use oleaph_storage::{
        Command, Fielded, FieldedState, Housing as _, Retention, Stock, Version, WriteBatch,
    };

    use super::{FAN, Grain, Helping, LOAD, Larder, Piece, Roll};

    /// Keys, each with a value of so many bytes, kept in `dir`.
    fn larder(dir: &std::path::Path, sizes: &[usize], every: usize) -> Larder {
        let mut state = FieldedState::on(Fielded::new(dir).unwrap(), Retention::default());
        let batch = (0_u32..)
            .zip(sizes)
            .fold(WriteBatch::new(), |batch, (key, size)| {
                batch.put(key.to_be_bytes(), vec![7; *size])
            });
        let _applied = state.apply(Version::new(1), Command::Kv(batch)).unwrap();
        let shelving = state.shelving().unwrap();
        let stock = Stock::of(&shelving.write().unwrap());
        let all = stock.leaves(b"k", b"l").unwrap();
        let each: Vec<Twig> = all
            .chunks(1)
            .map(|leaf| Twig::over(leaf, Fielded::named).unwrap())
            .collect();
        Larder::new(Twig::bundle(&each, all.len().div_ceil(every)), stock)
    }

    /// Every leaf under `way`, checked against `twig`, and how many parts
    /// it took.
    fn take(larder: &Larder, way: &Path) -> (Twig, usize) {
        let mut parts = 0_usize;
        let mut whole = Vec::new();
        let mut pending = vec![(way.clone(), None)];
        while let Some((at, hash)) = pending.pop() {
            parts = parts.saturating_add(1);
            match larder.help(&at).unwrap().unwrap() {
                Helping::Twigs(twigs) => {
                    assert!(twigs.len() <= FAN, "{}", twigs.len());
                    let (made, ways) = Twig::unfold(&twigs).unwrap();
                    assert!(hash.is_none_or(|hash| hash == made), "the one asked for");
                    let below = twigs.iter().zip(&ways).rev();
                    pending.extend(below.map(|(twig, on)| (at.then(on), Some(twig.hash()))));
                }
                Helping::Leaves(leaves) => {
                    let made = Twig::over(&leaves, Fielded::named).unwrap().hash();
                    assert!(hash.is_none_or(|hash| hash == made), "the one asked for");
                    whole.extend(leaves);
                }
            }
        }
        (Twig::over(&whole, Fielded::named).unwrap(), parts)
    }

    #[test]
    fn a_copy_of_a_roll_shares_all_but_its_last_entries() {
        let mut roll = Roll::default();
        let entry = [3; Roll::RUN.div_ceil(4)];
        for _ in 0..3 {
            roll.push(&[&entry]);
        }
        assert_eq!((roll.runs.len(), roll.open.len()), (0, 3 * entry.len()));
        for _ in 3..9 {
            roll.push(&[&entry]);
        }
        assert_eq!((roll.runs.len(), roll.open.len()), (2, entry.len()));
        let copy = roll.clone();
        let mut runs = roll.runs.iter().zip(&copy.runs);
        assert!(runs.all(|(run, copied)| Arc::ptr_eq(run, copied)));
        assert_eq!(copy.unfilled(), entry.repeat(9));
    }

    #[test]
    fn the_twigs_of_many_keys_are_larger_not_more() {
        const LEAST: u64 = Grain::LEAST;
        assert_eq!(Grain::of(0), Grain(LEAST));
        assert_eq!(Grain::of(LEAST * 1024), Grain(LEAST));
        assert_eq!(Grain::of(LEAST * 4096), Grain(LEAST * 4));
        let grain = Grain(LEAST);
        assert!(!grain.is_less_than(LEAST), "as many as it holds");
        assert!(grain.is_less_than(LEAST + 1));
    }

    #[test]
    fn a_larder_hands_out_every_key_a_part_at_a_time() {
        let dir = tempfile::tempdir().unwrap();
        let larder = larder(dir.path(), &vec![8; 3000], 4);
        let (whole, parts) = take(&larder, &Path::TOP);
        assert_eq!(Some(whole.hash()), Twig::root(&larder.twigs), "all of it");
        assert!(
            parts > larder.twigs.len(),
            "a part for each and those above"
        );
        // Into one of its twigs, to a leaf, and past it.
        let (_, ways) = Twig::unfold(&larder.twigs).unwrap();
        let leaves = larder.stock.leaves(b"k", b"l").unwrap();
        let each: Vec<Twig> = leaves
            .chunks(1)
            .map(|leaf| Twig::over(leaf, Fielded::named).unwrap())
            .collect();
        let (_, down) = Twig::unfold(&each).unwrap();
        assert_ne!(down[9], ways[2], "further down");
        let one = Helping::Leaves(vec![leaves[9].clone()]);
        assert_eq!(larder.help(&down[9]).unwrap(), Some(one));
        assert_eq!(
            larder.help(&down[9].then(&ways[0])).unwrap(),
            None,
            "past it"
        );
    }

    #[test]
    fn a_larder_without_keys_hands_out_none() {
        let dir = tempfile::tempdir().unwrap();
        let larder = larder(dir.path(), &[], 1);
        assert_eq!(larder.help(&Path::TOP).unwrap(), None);
    }

    #[test]
    fn long_contents_go_apart() {
        const HALF: usize = LOAD.div_ceil(2);
        let dir = tempfile::tempdir().unwrap();
        let alone = larder(dir.path(), &[LOAD * 2], 8);
        assert!(matches!(
            alone.help(&Path::TOP).unwrap(),
            Some(Helping::Leaves(_))
        ));
        let other = tempfile::tempdir().unwrap();
        let few = larder(other.path(), &[HALF, HALF, 1], 8);
        assert_eq!(few.twigs.len(), 1, "one twig");
        assert_eq!(take(&few, &Path::TOP).1, 4, "a leaf at a time");
    }

    #[test]
    fn a_checkpoint_hands_a_full_chunk_over_once_and_the_open_one_each_time() {
        let mut roll = Roll::default();
        assert_eq!(roll.cut(), [], "none of nothing");
        roll.push(&[&vec![1; Roll::FULL - 1]]);
        for _ in 0..2 {
            let pieces = roll.cut();
            assert_eq!(
                pieces,
                [Piece::fresh(vec![1; Roll::FULL - 1])],
                "it may grow"
            );
        }
        roll.push(&[&[1]]);
        roll.push(&[&[2; 2], &[2]]);
        let full = Piece::fresh(vec![1; Roll::FULL]);
        let open = Piece::fresh(vec![2; 3]);
        assert_eq!(roll.cut(), [full.clone(), open.clone()]);
        assert_eq!(roll.cut(), [Piece::Kept(full.hash()), open]);
    }
}
