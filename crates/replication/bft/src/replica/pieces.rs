//! The chunks of a state at a checkpoint, as they are handed over to be
//! kept: one the state held at the checkpoint before is named, not
//! written again.
//!
//! What only ever grows is cut as it comes ([`Roll`]).
//!
//! The keys of a shard are in none of them. They are kept as their medium
//! keeps them, and handed over a subtree of the tree over them at a time
//! ([`Larder`]).

use std::collections::BTreeMap;
use std::io::{self, Write};
use std::ops::Bound;
use std::sync::{Arc, Mutex, PoisonError};

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_crypto::merkle::{Digest, Path, Twig, cut, parting};
use oleaph_storage::{PagedError, StateLeaves, Stock};

use crate::checkpoint::{ChunkHash, Tips};
use crate::wire::{put_count, read_count};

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
    finer: Finer,
}

/// The smaller subtrees that make those of a [`Larder`] with many leaves, by
/// the hash of that, from when someone first asks for a part of one: to find
/// them takes reading all that it holds, which each part of it would take
/// again.
#[derive(Debug, Clone, Default)]
struct Finer(Arc<Mutex<BTreeMap<Digest, Arc<[Twig]>>>>);

impl Finer {
    /// How many leaves one of them has at most, about, and half of them at
    /// least: few are soon read again, and most fill an answer.
    const LEAVES: usize = 8192;

    /// Those of `twig`, if someone asked for a part of it.
    fn get(&self, twig: &Twig) -> Option<Arc<[Twig]>> {
        let held = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        held.get(&twig.hash()).cloned()
    }

    /// Those of `twig`, whose leaves are `each`, if they are many.
    fn find(&self, twig: &Twig, each: &[Twig]) -> Option<Arc<[Twig]>> {
        let most = each.len().div_euclid(Self::LEAVES.div_euclid(2));
        let found: Arc<[Twig]> = (each.len() > Self::LEAVES)
            .then(|| Twig::bundle(each, most))?
            .into();
        let (name, held) = (twig.hash(), Arc::clone(&found));
        let mut finer = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let _first = finer.insert(name, held);
        drop(finer);
        Some(found)
    }
}

/// Writes `leaves` as a part of a state holds them: each its label, then its
/// content, after their count, `u32`.
///
/// # Errors
///
/// When `out` fails, there are too many of them, or one is too long, for
/// their count.
pub(crate) fn write_leaves(leaves: &StateLeaves, out: &mut dyn Write) -> io::Result<()> {
    put_count(out, leaves.len())?;
    leaves.iter().try_for_each(|(label, content)| {
        put_bytes(out, label)?;
        put_bytes(out, content)
    })
}

/// Reads what [`write_leaves`] wrote.
///
/// # Errors
///
/// When the bytes end early.
fn take_leaves(reader: &mut Reader<'_>) -> Result<StateLeaves, DecodeError> {
    let leaves = (0..read_count(reader)?).map(|_| {
        let label = reader.bytes()?.to_vec();
        Ok((label, reader.bytes()?.to_vec()))
    });
    leaves.collect()
}

/// The leaves that `bytes` are, as [`write_leaves`] wrote them.
///
/// # Errors
///
/// When the bytes end early or go on.
pub(crate) fn read_leaves(bytes: &[u8]) -> Result<StateLeaves, DecodeError> {
    let mut reader = Reader::new(bytes);
    let leaves = take_leaves(&mut reader)?;
    reader.finish()?;
    Ok(leaves)
}

/// A subtree among those that make a larger one, side by side.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Portion {
    /// By its hash alone.
    Twig(Twig),
    /// All of its leaves, each a label with its content.
    Leaves(StateLeaves),
}

impl Portion {
    /// Writes 0 and the twig, or 1 and the leaves, as [`write_leaves`] does.
    ///
    /// # Errors
    ///
    /// When `out` fails, or something is too long for its prefix.
    pub(crate) fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        match self {
            Self::Twig(twig) => {
                out.write_all(&[0])?;
                twig.encode(out)
            }
            Self::Leaves(leaves) => {
                out.write_all(&[1])?;
                write_leaves(leaves, out)
            }
        }
    }

    /// Reads what [`Portion::encode`] wrote.
    ///
    /// # Errors
    ///
    /// When the bytes end early or start with neither.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.read::<u8>()? {
            0 => Twig::decode(reader).map(Self::Twig),
            1 => take_leaves(reader).map(Self::Leaves),
            tag => Err(DecodeError::Tag(tag)),
        }
    }
}

impl Larder {
    /// That of the keys in `stock`, the tree over which `twigs` make.
    pub(crate) fn new(twigs: Vec<Twig>, stock: Stock) -> Self {
        let finer = Finer::default();
        Self {
            twigs,
            stock,
            finer,
        }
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

    /// What makes the subtree `way` leads to, where those that `tips` hold go
    /// by their hash: `None` when it leads to none.
    ///
    /// # Errors
    ///
    /// When the keys cannot be read.
    pub(crate) fn help(&self, way: &Path, tips: &Tips) -> Result<Option<Vec<Portion>>, PagedError> {
        let (below, rest) = way.follow(&self.twigs, Twig::first);
        let twig = match below {
            [] => return Ok(None),
            [twig] => twig,
            twigs => return Ok(Some(by_hash(twigs))),
        };
        let finer = match self.finer.get(twig) {
            Some(finer) => Some(finer),
            None => self.finer.find(twig, &self.each(twig)?),
        };
        let Some(finer) = finer else {
            return self.within(twig, &rest, tips);
        };
        let (parts, last) = rest.follow(&finer, Twig::first);
        match parts {
            [] => Ok(None),
            [part] => self.within(part, &last, tips),
            twigs => Ok(Some(by_hash(twigs))),
        }
    }

    /// Each leaf of `twig`, as a subtree.
    ///
    /// # Errors
    ///
    /// When the keys cannot be read.
    fn each(&self, twig: &Twig) -> Result<Vec<Twig>, PagedError> {
        let leaves = self.stock.digests(twig.first(), twig.last())?;
        Ok(singles(&leaves))
    }

    /// What makes the subtree that `way` leads to in `twig`, as
    /// [`Larder::help`].
    ///
    /// # Errors
    ///
    /// When the keys cannot be read.
    fn within(
        &self,
        twig: &Twig,
        way: &Path,
        tips: &Tips,
    ) -> Result<Option<Vec<Portion>>, PagedError> {
        let each = self.each(twig)?;
        let (each, rest) = way.follow(&each, Twig::first);
        if !rest.is_done() || each.is_empty() {
            return Ok(None);
        }
        let (mut portions, mut room) = (Vec::new(), Room::All);
        for (run, held) in runs(each, tips) {
            match held {
                Some(held) => portions.push(Portion::Twig(held)),
                None => portions.extend(self.load(run, &mut room)?),
            }
        }
        Ok(Some(portions))
    }

    /// The subtree over `run`, each a leaf of it, with as many of its leaves as
    /// there is `room` for, and the rest in few subtrees by their hashes.
    ///
    /// # Errors
    ///
    /// When the keys cannot be read.
    fn load(&self, run: &[Twig], room: &mut Room) -> Result<Vec<Portion>, PagedError> {
        let block = run.len().div_ceil(BLOCKS).max(BLOCKS);
        let mut portions = Vec::new();
        let mut pending = vec![run];
        while let Some(part) = pending.pop() {
            let ends = part.first().zip(part.last());
            let Some((first, last)) = ends.filter(|_| *room != Room::None) else {
                portions.extend(over(part).map(Portion::Twig));
                continue;
            };
            if let Some((left, right)) = halves(part, block) {
                pending.extend([right, left]);
                continue;
            }
            let leaves = self.stock.leaves(first.first(), last.last())?;
            if let Some(left) = room.after(&leaves) {
                *room = left;
                portions.push(Portion::Leaves(leaves));
            } else if let Some((left, right)) = halves(part, 1).filter(|_| room.is_much()) {
                pending.extend([right, left]);
            } else {
                *room = Room::None;
                pending.push(part);
            }
        }
        Ok(whole(portions))
    }
}

/// The two subtrees that make the one over `part`, each a leaf of it, when they
/// are more than `most`.
fn halves(part: &[Twig], most: usize) -> Option<(&[Twig], &[Twig])> {
    let left = parting(part, Twig::first).filter(|_| part.len() > most)?;
    part.split_at_checked(left)
}

/// How many blocks of leaves are read for a subtree at most, about, and how
/// many leaves one is of at least.
const BLOCKS: usize = 64;

/// How many bytes of leaves an answer has room for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Room {
    /// [`LOAD`], or one leaf however long it is.
    All,
    /// So many yet.
    Some(usize),
    /// Some leaf did not fit: those after it are not sent either.
    None,
}

impl Room {
    /// Whether it is worth looking for smaller parts to fill it with: what is
    /// left out is in the more subtrees, each to be asked for, the closer it
    /// is filled.
    const fn is_much(self) -> bool {
        match self {
            Self::All => true,
            Self::Some(room) => room > LOAD.div_euclid(2),
            Self::None => false,
        }
    }

    /// What is left of it after `leaves`, if they fit.
    fn after(self, leaves: &StateLeaves) -> Option<Self> {
        let sizes = leaves.iter();
        let size = sizes.fold(0_usize, |size, (label, content)| {
            size.saturating_add(label.len())
                .saturating_add(content.len())
        });
        let left = match self {
            Self::All if leaves.len() == 1 => LOAD.saturating_sub(size),
            Self::All => LOAD.checked_sub(size)?,
            Self::Some(room) => room.checked_sub(size)?,
            Self::None => return None,
        };
        Some(Self::Some(left))
    }
}

/// `portions`, all of a subtree, as one if all of its leaves are there.
fn whole(portions: Vec<Portion>) -> Vec<Portion> {
    let is_leaves = |portion: &Portion| matches!(portion, Portion::Leaves(_));
    if !portions.iter().all(is_leaves) {
        return portions;
    }
    let all = portions.into_iter().filter_map(|portion| match portion {
        Portion::Leaves(leaves) => Some(leaves),
        Portion::Twig(_) => None,
    });
    vec![Portion::Leaves(all.flatten().collect())]
}

/// The subtree over `run`, all of its leaves or of smaller ones.
fn over(run: &[Twig]) -> Option<Twig> {
    Twig::bundle(run, 1).pop()
}

/// `twigs`, or larger ones if they are many, by their hashes.
fn by_hash(twigs: &[Twig]) -> Vec<Portion> {
    let bundled = Twig::bundle(twigs, FAN).into_iter();
    bundled.map(Portion::Twig).collect()
}

/// Each of `leaves`, a label with the digest of its content, as a subtree.
fn singles(leaves: &[(Vec<u8>, Digest)]) -> Vec<Twig> {
    let each = leaves.iter();
    each.filter_map(|(label, digest)| Twig::over(&[(label, digest.as_bytes())], |_| Some(*digest)))
        .collect()
}

/// The subtree over `each`, all of its leaves, cut into as few as there can
/// be where those that `tips` hold are apart: each of these comes with what
/// it is.
fn runs<'t>(each: &'t [Twig], tips: &Tips) -> Vec<(&'t [Twig], Option<Twig>)> {
    if tips.is_empty() {
        return vec![(each, None)];
    }
    // Not all of it, which the asker lacks, whatever its hash starts with.
    let is_held = |run: &[Twig]| {
        run.len() < each.len() && over(run).is_some_and(|twig| tips.hold(twig.hash()))
    };
    let small = cut(each, Twig::first, is_held).into_iter();
    let held: BTreeMap<&[u8], Twig> = small
        .filter(|run| is_held(run))
        .filter_map(|run| Some((run.first()?.first(), over(run)?)))
        .collect();
    // The first of them within a run.
    let within = |run: &[Twig]| {
        let (from, to) = (run.first()?.first(), run.last()?.last());
        let mut inside = held.range::<[u8], _>((Bound::Included(from), Bound::Included(to)));
        inside.next().map(|(_, twig)| twig)
    };
    let is_apart = |run: &[Twig]| {
        let ends = run.first().map(Twig::first).zip(run.last().map(Twig::last));
        within(run).is_none_or(|twig| Some((twig.first(), twig.last())) == ends)
    };
    let runs = cut(each, Twig::first, is_apart).into_iter();
    runs.map(|run| (run, within(run).cloned())).collect()
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use oleaph_crypto::merkle::{Path, Twig, cut};
    use oleaph_storage::{
        Command, Fielded, FieldedState, Housing as _, Retention, Stock, Version, WriteBatch,
    };

    use super::{
        FAN, Finer, Grain, LOAD, Larder, Piece, Portion, Roll, Room, by_hash, halves, over,
    };
    use crate::checkpoint::Tips;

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

    /// The subtree that `portion` is.
    fn made(portion: &Portion) -> Twig {
        match portion {
            Portion::Twig(twig) => twig.clone(),
            Portion::Leaves(leaves) => Twig::over(leaves, Fielded::named).unwrap(),
        }
    }

    /// Every leaf under `way`, checked against `twig`, and how many parts
    /// it took.
    fn take(larder: &Larder, way: &Path) -> (Twig, usize) {
        let mut parts = 0_usize;
        let mut whole = Vec::new();
        let mut pending = vec![(way.clone(), None)];
        while let Some((at, hash)) = pending.pop() {
            parts = parts.saturating_add(1);
            let portions = larder.help(&at, &Tips::default()).unwrap().unwrap();
            assert!(portions.len() <= FAN, "{}", portions.len());
            let is_asked =
                |part: &Portion| matches!(part, Portion::Twig(twig) if Some(twig.hash()) == hash);
            assert!(!portions.iter().any(is_asked), "no nearer to its leaves");
            let twigs: Vec<Twig> = portions.iter().map(made).collect();
            let root = Twig::root(&twigs);
            assert!(
                hash.is_none_or(|hash| Some(hash) == root),
                "the one asked for"
            );
            let ways = Twig::unfold(&twigs).map_or_else(|| vec![Path::TOP], |(_, ways)| ways);
            for (portion, on) in portions.into_iter().zip(&ways) {
                match portion {
                    Portion::Twig(twig) => pending.push((at.then(on), Some(twig.hash()))),
                    Portion::Leaves(leaves) => whole.extend(leaves),
                }
            }
        }
        whole.sort_unstable();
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
        let one = vec![Portion::Leaves(vec![leaves[9].clone()])];
        let none = Tips::default();
        assert_eq!(larder.help(&down[9], &none).unwrap(), Some(one));
        assert_eq!(
            larder.help(&down[9].then(&ways[0]), &none).unwrap(),
            None,
            "past it"
        );
    }

    #[test]
    fn a_run_is_halved_where_its_tree_parts_while_it_is_too_long() {
        let dir = tempfile::tempdir().unwrap();
        let larder = larder(dir.path(), &[8; 40], 1);
        let run = &larder.twigs;
        assert_eq!(run.len(), 40);
        let (left, right) = halves(run, 39).unwrap();
        assert!(!left.is_empty() && !right.is_empty());
        assert_eq!([left, right].concat(), *run);
        let two = [left, right].map(|half| over(half).unwrap());
        assert_eq!(Twig::root(&two), Twig::root(run), "each a subtree");
        assert!(halves(run, 40).is_none(), "no longer than that");
        assert!(halves(&run[..1], 0).is_none(), "one is no two");
    }

    #[test]
    fn a_larder_without_keys_hands_out_none() {
        let dir = tempfile::tempdir().unwrap();
        let larder = larder(dir.path(), &[], 1);
        assert_eq!(larder.help(&Path::TOP, &Tips::default()).unwrap(), None);
    }

    #[test]
    fn an_answer_is_filled_further_while_more_than_half_of_it_is_left() {
        const HALF: usize = LOAD.div_euclid(2);
        assert!(Room::All.is_much() && Room::Some(LOAD).is_much());
        assert!(Room::Some(HALF.saturating_add(1)).is_much());
        assert!(!Room::Some(HALF).is_much() && !Room::None.is_much());
    }

    #[test]
    fn long_contents_go_apart() {
        const HALF: usize = LOAD.div_ceil(2);
        let dir = tempfile::tempdir().unwrap();
        let alone = larder(dir.path(), &[LOAD * 2], 8);
        assert!(matches!(
            alone.help(&Path::TOP, &Tips::default()).unwrap().as_deref(),
            Some([Portion::Leaves(_)])
        ));
        let other = tempfile::tempdir().unwrap();
        let few = larder(other.path(), &[HALF, HALF, 1], 8);
        assert_eq!(few.twigs.len(), 1, "one twig");
        assert_eq!(take(&few, &Path::TOP).1, 3, "a long leaf at a time");
    }

    #[test]
    fn a_large_twig_takes_about_as_many_answers_as_its_leaves_fill() {
        let dir = tempfile::tempdir().unwrap();
        // More than four times what one answer has room for.
        let larder = larder(dir.path(), &vec![1000; 4500], 4500);
        assert_eq!(larder.twigs.len(), 1, "one twig");
        let first = larder.help(&Path::TOP, &Tips::default()).unwrap().unwrap();
        let sent = first.iter().map(|portion| match portion {
            Portion::Twig(_) => 0,
            Portion::Leaves(some) => some.len(),
        });
        let sent = sent.sum::<usize>();
        assert!((500..=LOAD.div_euclid(1000)).contains(&sent), "{sent}");
        let (all, parts) = take(&larder, &Path::TOP);
        assert_eq!(all, larder.twigs[0]);
        assert!(parts <= 16, "{parts}");
    }

    #[test]
    fn what_makes_a_twig_of_many_leaves_is_found_once() {
        const MANY: usize = Finer::LEAVES + 1;
        let [few, many] = [(); 2].map(|()| tempfile::tempdir().unwrap());
        let few = larder(few.path(), &vec![8; Finer::LEAVES], MANY);
        let (all, _) = take(&few, &Path::TOP);
        assert_eq!(all, few.twigs[0]);
        assert!(few.finer.get(&all).is_none(), "few are read each time");
        let many = larder(many.path(), &vec![8; MANY], MANY);
        let first = many.help(&Path::TOP, &Tips::default()).unwrap().unwrap();
        let (whole, parts) = take(&many, &Path::TOP);
        assert_eq!(whole, many.twigs[0]);
        let finer = many.finer.get(&whole).unwrap();
        assert_eq!(first, by_hash(&finer), "no leaves of those yet");
        assert_eq!(finer.len(), 2, "of half as many as that, or more");
        assert!(parts <= 5, "{parts}");
        // A copy has them too.
        let copy = many.clone();
        assert!(many.finer.get(&whole).is_some());
        assert!(Arc::ptr_eq(&copy.finer.get(&whole).unwrap(), &finer));
    }

    #[test]
    fn what_the_asker_has_goes_by_its_hash() {
        let dir = tempfile::tempdir().unwrap();
        let larder = larder(dir.path(), &[8; 100], 100);
        let leaves = larder.stock.leaves(b"k", b"l").unwrap();
        let help = |tips: &Tips| larder.help(&Path::TOP, tips).unwrap().unwrap();
        let all = [Portion::Leaves(leaves.clone())];
        assert_eq!(help(&Tips::default()), all);
        // It lacks what it asks for, even if that starts as one it has.
        assert_eq!(help(&Tips::of([larder.twigs[0].hash()])), all);
        let runs = cut(&leaves, |(label, _)| label, |run| run.len() <= 8);
        let runs: Vec<Twig> = runs
            .into_iter()
            .map(|run| Twig::over(run, Fielded::named).unwrap())
            .collect();
        // It has all but one, which goes with its leaves.
        let lacks = 5;
        let has = runs.iter().enumerate().filter(|(at, _)| *at != lacks);
        let portions = help(&Tips::of(has.map(|(_, twig)| twig.hash())));
        let twigs: Vec<Twig> = portions.iter().map(made).collect();
        assert_eq!(twigs, runs, "each once, in order");
        let whole = portions.iter().enumerate();
        let mut whole = whole.filter(|(_, portion)| matches!(portion, Portion::Leaves(_)));
        assert_eq!(whole.next().map(|(at, _)| at), Some(lacks));
        assert!(whole.next().is_none(), "no other");
        // With one alone, all else goes in few portions.
        let few = help(&Tips::of([runs[lacks].hash()]));
        let parts: Vec<Twig> = few.iter().map(made).collect();
        assert_eq!(Twig::root(&parts), Twig::root(&runs));
        assert!(few.contains(&Portion::Twig(runs[lacks].clone())));
        assert!(few.len() < runs.len(), "{}", few.len());
        let sent = few.iter().map(|portion| match portion {
            Portion::Twig(_) => 0,
            Portion::Leaves(some) => some.len(),
        });
        assert!((92..100).contains(&sent.sum::<usize>()));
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
