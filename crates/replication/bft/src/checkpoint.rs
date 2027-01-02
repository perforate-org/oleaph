//! Checkpoints: the state a shard's decided commands made, every so
//! many heights, and how a later ledger names it.
//!
//! Every honest member decides the same commands and applies them alike,
//! so at every [`Interval`] of heights each holds the same state, named
//! by its [`StateRoot`]. The ledgers after it say which state the shard
//! kept last, a [`Milestone`], and members say in their block headers
//! which ledger they applied: the headers of more than `f` of them are
//! the committee's word for the ledger, and so for the state it kept.
//!
//! A root names the state by its [`Manifest`]: the hash of each chunk of
//! all that is neither a key nor of the graph, what each chunk of the graph's
//! pages holds, and the root of the tree over the shard's keys. The shard's
//! attested root covers the pages and the keys too, so that a replica has the
//! hashes of both as it applies: a checkpoint reads neither. It says nothing of how a replica keeps its keys, which
//! each does its own way.
//!
//! A replica catching up can take each chunk from anyone and check it, and
//! the keys a subtree at a time: the hash of a subtree checks its leaves,
//! or those of the subtrees it is made of, whatever parts the one that
//! hands it over cut it into. It takes only what its own states lack.

use std::collections::BTreeSet;
use std::fmt;
use std::io::{self, Write};
use std::num::NonZeroU64;
use std::ops::Range;

use oleaph_codec::{DecodeError, Reader};
use oleaph_consensus::{NodeId, Peer};
use oleaph_crypto::SigningKey;
use oleaph_crypto::merkle::{Digest, Path};
use oleaph_graph::Listed;
use oleaph_shard::FieldedShard;

use crate::committee::{Change, Domain, Signatures, Vouchers};
use crate::rejection::Rejection;
use crate::view::Epoch;
pub use crate::view::Height;
use crate::wire::{put_count, read_count};

/// How many decided blocks apart checkpoints are.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Interval(NonZeroU64);

impl Interval {
    /// Two thousand blocks.
    ///
    /// A checkpoint stops a replica while it cuts and hashes the chunks
    /// of all but the keys and the graph; what the blocks since the last one
    /// wrote to those is written behind, once each however often. The
    /// blocks since the last certified checkpoint are what a replica that
    /// fell behind can take one by one, at tens of microseconds each,
    /// rather than the whole state, which costs it seconds to rebuild;
    /// the longer that stretch, the fewer replicas need the state. A
    /// restart replays at most that many blocks.
    pub const DEFAULT: Self = Self(NonZeroU64::new(2000).unwrap());

    /// Every `blocks` blocks.
    #[must_use]
    pub const fn new(blocks: NonZeroU64) -> Self {
        Self(blocks)
    }

    /// Whether a checkpoint falls at `height`.
    #[must_use]
    pub const fn at(self, height: Height) -> bool {
        height.get() != 0 && height.get().is_multiple_of(self.0.get())
    }
}

/// Where a ledger's state comes from, and every how many blocks it is kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Checkpoints {
    interval: Interval,
    origin: Origin,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Origin {
    /// A charter's shard: a checkpoint every interval.
    Chartered,
    /// A shard a split made, from the keys the split handed on: a
    /// checkpoint at its first block too, so that a member that missed
    /// the split soon has a certified state to take.
    Parted,
    /// A shard a split made while the replica took the state of the shard
    /// it split from, past the split: it holds nothing until it takes the
    /// state at a checkpoint the shard's committee certified.
    Awaited,
}

impl Checkpoints {
    /// That of a charter's shard.
    pub(crate) const CHARTERED: Self = Self::from(Origin::Chartered);

    /// That of a shard a split made, which holds what the split handed on.
    pub(crate) const PARTED: Self = Self::from(Origin::Parted);

    /// That of a shard a split made, whose state is yet to be taken.
    pub(crate) const AWAITED: Self = Self::from(Origin::Awaited);

    const fn from(origin: Origin) -> Self {
        Self {
            interval: Interval::DEFAULT,
            origin,
        }
    }

    /// The same, with a checkpoint every `interval` blocks.
    pub(crate) const fn every(self, interval: Interval) -> Self {
        Self { interval, ..self }
    }

    /// The same, once the replica took the state at a checkpoint.
    pub(crate) const fn taken(self) -> Self {
        let origin = match self.origin {
            Origin::Chartered => Origin::Chartered,
            Origin::Parted | Origin::Awaited => Origin::Parted,
        };
        Self { origin, ..self }
    }

    /// Whether the state is yet to be taken.
    pub(crate) const fn awaits(self) -> bool {
        matches!(self.origin, Origin::Awaited)
    }

    /// Whether a checkpoint falls at `height`.
    pub(crate) fn falls(self, height: Height) -> bool {
        let first = Height::ZERO.next() == Some(height);
        match self.origin {
            Origin::Parted => first || self.interval.at(height),
            Origin::Chartered | Origin::Awaited => self.interval.at(height),
        }
    }
}

/// Names a shard's state: a hash of all of it, as
/// [`Manifest`] computes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct StateRoot([u8; 32]);

impl StateRoot {
    /// Wraps the 32 bytes of a hash.
    #[must_use]
    pub const fn new(hash: [u8; 32]) -> Self {
        Self(hash)
    }

    /// The 32 bytes.
    #[must_use]
    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

/// The state a shard kept at a checkpoint: how many heights it had
/// applied, and the root of the manifest of the state's chunks.
///
/// The attested root of a ledger says which the last before its height
/// was ([`Summary::kept`](crate::Summary::kept)): whoever holds the
/// committee's word for any later ledger can check the chunks of that
/// state as they come.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Milestone {
    height: Height,
    root: StateRoot,
}

impl Milestone {
    /// No state kept yet.
    pub const NONE: Self = Self {
        height: Height::ZERO,
        root: StateRoot::new([0; 32]),
    };

    /// The state of the manifest root `root`, kept at `height`.
    #[must_use]
    pub const fn new(height: Height, root: StateRoot) -> Self {
        Self { height, root }
    }

    /// The height the state was kept at.
    #[must_use]
    pub const fn height(self) -> Height {
        self.height
    }

    /// The root of the manifest of its chunks.
    #[must_use]
    pub const fn root(self) -> StateRoot {
        self.root
    }

    /// Writes it to `out`: the height, `u64`, and the root.
    ///
    /// # Errors
    ///
    /// When `out` fails.
    pub fn encode(self, out: &mut (impl Write + ?Sized)) -> io::Result<()> {
        out.write_all(&self.height.get().to_le_bytes())?;
        out.write_all(self.root.as_bytes())
    }

    /// Reads what [`Milestone::encode`] wrote.
    ///
    /// # Errors
    ///
    /// When the bytes end early.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            height: Height::new(reader.read()?),
            root: StateRoot::new(reader.read()?),
        })
    }
}

/// How an epoch succeeded the one before, on the word of that epoch's
/// committee: the change that ended it, and the closings of its members.
///
/// A committee may consent to more changes than the one it makes, so its
/// consent shows nobody which epoch follows. A member signs its closing
/// only once it applied the change, and nothing in that epoch after it.
/// Those of a quorum therefore show that the epoch ended with this change,
/// and that its committee decides nothing more
/// (`specs/tenure/tenure.qnt`).
///
/// They name the state the epoch ended with too: members of the next
/// committee may hold none, and could speak for it no sooner than they took
/// it (`specs/settle/settle.qnt`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Succession {
    change: Change,
    state: Milestone,
    closings: Signatures,
}

impl Succession {
    /// `change`, which ended the epoch before with the shard at `state`, on
    /// the word of `closings`: [`Succession::verify`] checks that they are
    /// enough.
    #[must_use]
    pub const fn new(change: Change, state: Milestone, closings: Signatures) -> Self {
        Self {
            change,
            state,
            closings,
        }
    }

    /// `change`, which ended an epoch with the shard at `state`, with the
    /// closing of each of `signers`, members of the committee of that
    /// epoch, which decided in `domain`.
    #[must_use]
    pub fn sign<'a>(
        change: Change,
        state: Milestone,
        domain: Domain,
        signers: impl IntoIterator<Item = (NodeId, &'a SigningKey)>,
    ) -> Self {
        let statement = closed(&change, state, domain);
        let signed = |(signer, key): (NodeId, &SigningKey)| (signer, key.sign(&statement));
        let closings = Signatures::new(signers.into_iter().map(signed));
        Self::new(change, state, closings)
    }

    /// Takes in the closings that `other` has of members of the committee
    /// of `before` and this lacks, if both are of one change and state.
    pub(crate) fn gather(&mut self, other: &Self, before: &Vouchers) {
        if (&self.change, self.state) == (&other.change, other.state) {
            let statement = closed(&self.change, self.state, before.domain());
            self.closings
                .gather(&other.closings, before.committee(), &statement);
        }
    }

    /// Whether it has the closing of every member `other` has one of.
    pub(crate) fn covers(&self, other: &Self) -> bool {
        self.closings.covers(&other.closings)
    }

    /// The members it has the closings of: each held the state the epoch
    /// ended with whole when it made that.
    pub(crate) fn closers(&self) -> impl Iterator<Item = NodeId> + '_ {
        self.closings.signers()
    }

    /// Whether it has fewer closings than `other`.
    pub(crate) fn fewer(&self, other: &Self) -> bool {
        self.closings.fewer(&other.closings)
    }

    /// The epoch it starts.
    #[must_use]
    pub const fn epoch(&self) -> Epoch {
        self.change.epoch()
    }

    /// The state the epoch before ended with: where this one starts.
    #[must_use]
    pub const fn state(&self) -> Milestone {
        self.state
    }

    /// Where the members of the committee it starts listen.
    pub fn peers(&self) -> impl Iterator<Item = (NodeId, Peer)> + '_ {
        let peers = self.change.peers().iter();
        peers.map(|(node, peer)| (*node, peer.clone()))
    }

    /// Checks that a quorum of the committee of `before` closed its epoch
    /// with the change, and that the change starts the epoch after.
    ///
    /// # Errors
    ///
    /// When it starts another epoch, a signer is not a member, a closing
    /// is not its signer's, or they are fewer than a quorum.
    pub fn verify(&self, before: &Vouchers) -> Result<(), Rejection> {
        if before.epoch().next() != Some(self.epoch()) {
            return Err(Rejection::OtherEpoch(self.epoch(), before.epoch()));
        }
        let statement = closed(&self.change, self.state, before.domain());
        self.closings.verify(before.committee(), &statement)
    }

    /// Who decides the epoch it starts, on the word of `before`, who
    /// decided the one before.
    ///
    /// # Errors
    ///
    /// As [`Succession::verify`].
    pub fn follow(&self, before: &Vouchers) -> Result<Vouchers, Rejection> {
        self.verify(before)?;
        Ok(before.after(&self.change))
    }

    /// Who decides after `successions`, from `vouchers`: each succession past
    /// their epoch checked, in order, against the committee before it. Those
    /// not past it are passed over.
    ///
    /// # Errors
    ///
    /// When one does not follow from the committee before it.
    pub fn chain<'a>(
        vouchers: &Vouchers,
        successions: impl IntoIterator<Item = &'a Self>,
    ) -> Result<Vouchers, Rejection> {
        let mut deciding = vouchers.clone();
        for succession in successions {
            if succession.epoch() > deciding.epoch() {
                deciding = succession.follow(&deciding)?;
            }
        }
        Ok(deciding)
    }

    /// Writes the change, then the state, then the closings.
    ///
    /// # Errors
    ///
    /// When a part is too long for its prefix, or `out` fails.
    pub fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        self.change.encode(out)?;
        self.state.encode(out)?;
        self.closings.encode(out)
    }

    /// Reads what [`Succession::encode`] wrote.
    ///
    /// # Errors
    ///
    /// When the bytes end early or do not parse.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            change: Change::decode(reader)?,
            state: Milestone::decode(reader)?,
            closings: Signatures::decode(reader)?,
        })
    }
}

/// What a signature that a change ended an epoch is over, after the
/// domain.
const CLOSING: &[u8] = b"oleaph-bft closing";

/// What a member of the committee that decided in `domain` signs once it
/// made `change`, which ended its epoch with the shard at `state`.
fn closed(change: &Change, state: Milestone, domain: Domain) -> Vec<u8> {
    let mut bytes = [domain.as_bytes().as_slice(), CLOSING].concat();
    // Writing to a vector does not fail, and a committee holds fewer
    // members than a `u32` counts.
    let _state = state.encode(&mut bytes);
    let _change = change.encode(&mut bytes);
    bytes
}

/// The key derivation context of chunk hashes. Fixed forever.
const CHUNK_CONTEXT: &str = "oleaph 2026-12 bft state chunk";

/// The key derivation context of state roots. Fixed forever.
const ROOT_CONTEXT: &str = "oleaph 2026-12 bft state root";

/// A part of the state at a checkpoint, as a replica catching up asks for
/// it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
#[non_exhaustive]
pub enum Part {
    /// Its manifest.
    Manifest,
    /// Its chunk of this index, from 0: those of its graph's pages come last.
    Chunk(u32),
    /// The subtree this leads to in the tree over its keys, but for the
    /// subtrees of these that the asker has.
    Keys(Path, Tips),
}

/// Subtrees that a replica has, by the starts of their hashes: enough to
/// tell which it need not be sent. Should another start alike, it asks for
/// that again.
#[derive(Debug, Clone, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Tips(BTreeSet<[u8; Self::LEN]>);

impl Tips {
    /// How many bytes of a hash it goes by.
    const LEN: usize = 8;

    /// Those of these hashes.
    #[must_use]
    pub fn of(hashes: impl IntoIterator<Item = Digest>) -> Self {
        Self(hashes.into_iter().filter_map(Self::start).collect())
    }

    const fn start(hash: Digest) -> Option<[u8; Self::LEN]> {
        hash.as_bytes().first_chunk().copied()
    }

    /// Whether the subtree of hash `hash` is one of them.
    #[must_use]
    pub fn hold(&self, hash: Digest) -> bool {
        Self::start(hash).is_some_and(|start| self.0.contains(&start))
    }

    /// Whether there are none.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Writes how many there are, `u32`, then each.
    ///
    /// # Errors
    ///
    /// When `out` fails or there are too many for their count.
    pub fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        put_count(out, self.0.len())?;
        self.0.iter().try_for_each(|start| out.write_all(start))
    }

    /// Reads what [`Tips::encode`] wrote.
    ///
    /// # Errors
    ///
    /// When the bytes end early.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let starts = (0..read_count(reader)?).map(|_| reader.read());
        Ok(Self(starts.collect::<Result<_, _>>()?))
    }
}

/// Names one chunk of a state: a hash of its bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ChunkHash([u8; 32]);

impl ChunkHash {
    /// The hash `hash`.
    #[must_use]
    pub const fn new(hash: [u8; 32]) -> Self {
        Self(hash)
    }

    /// The hash of `chunk`.
    #[must_use]
    pub fn of(chunk: &[u8]) -> Self {
        Self(
            *blake3::Hasher::new_derive_key(CHUNK_CONTEXT)
                .update(chunk)
                .finalize()
                .as_bytes(),
        )
    }

    /// The name of the chunk `listed` of a graph's pages.
    #[must_use]
    pub const fn listed(listed: &Listed) -> Self {
        Self(*listed.name().as_bytes())
    }

    /// Whether it is the name of `chunk`, of a graph's pages or another.
    #[must_use]
    pub fn names(&self, chunk: &[u8]) -> bool {
        let pages = || Listed::named(chunk).is_some_and(|name| *name.as_bytes() == self.0);
        *self == Self::of(chunk) || pages()
    }

    /// The 32 bytes.
    #[must_use]
    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

/// Shows the hash in hex.
impl fmt::Display for ChunkHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.iter().try_for_each(|byte| write!(f, "{byte:02x}"))
    }
}

/// All of a state at a checkpoint but its keys and its graph, in chunks, framed as one
/// run of bytes:
///
/// ```text
/// chunks u32 | (length u64)* | chunk*
/// ```
///
/// Chunk 0 is the head.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Framed<'a> {
    lengths: &'a [u8],
    body: &'a [u8],
}

/// The chunks of `state`: its head, then its graph's pages, each cut as it
/// is taken.
pub(crate) fn cut(state: &FieldedShard) -> impl Iterator<Item = io::Result<Vec<u8>>> + '_ {
    std::iter::once_with(|| state.head()).chain(state.pages().map(Ok))
}

impl<'a> Framed<'a> {
    /// Frames `chunks`.
    pub(crate) fn frame(chunks: &[Vec<u8>]) -> io::Result<Vec<u8>> {
        let mut out = Vec::new();
        put_count(&mut out, chunks.len())?;
        for chunk in chunks {
            let length = u64::try_from(chunk.len()).map_err(io::Error::other)?;
            out.write_all(&length.to_le_bytes())?;
        }
        chunks.iter().try_for_each(|chunk| out.write_all(chunk))?;
        Ok(out)
    }

    /// Reads the frame around `framed`, which must hold its chunks and no
    /// more.
    pub(crate) fn read(framed: &'a [u8]) -> Result<Self, DecodeError> {
        let (count, lengths, body) = Self::split(framed)?;
        let total = Self::spans(lengths)
            .try_fold(0_u64, |total, span| span.map(|span| total.max(span.end)))?;
        if count == 0 || u64::try_from(body.len()).ok() != Some(total) {
            return Err(DecodeError::Invalid);
        }
        Ok(Self { lengths, body })
    }

    /// The count, the lengths and what follows them.
    fn split(framed: &[u8]) -> Result<(u32, &[u8], &[u8]), DecodeError> {
        let mut reader = Reader::new(framed);
        let count = read_count(&mut reader)?;
        let width = usize::try_from(count)
            .ok()
            .and_then(|count| count.checked_mul(8))
            .and_then(|width| width.checked_add(4))
            .ok_or(DecodeError::Truncated)?;
        let lengths = framed.get(4..width).ok_or(DecodeError::Truncated)?;
        let body = framed.get(width..).ok_or(DecodeError::Truncated)?;
        Ok((count, lengths, body))
    }

    /// Where each chunk lies in the body, from the lengths.
    fn spans(lengths: &[u8]) -> impl Iterator<Item = Result<Range<u64>, DecodeError>> + '_ {
        let mut start = 0_u64;
        lengths.chunks_exact(8).map(move |length| {
            let mut bytes = [0; 8];
            bytes.copy_from_slice(length);
            let end = start
                .checked_add(u64::from_le_bytes(bytes))
                .ok_or(DecodeError::Invalid)?;
            let span = start..end;
            start = end;
            Ok(span)
        })
    }

    /// The chunks, in order.
    pub(crate) fn chunks(self) -> impl Iterator<Item = &'a [u8]> {
        Self::spans(self.lengths).map(move |span| {
            span.ok()
                .and_then(|span| {
                    let start = usize::try_from(span.start).ok()?;
                    let end = usize::try_from(span.end).ok()?;
                    self.body.get(start..end)
                })
                .unwrap_or_default()
        })
    }
}

/// What names a shard's state at a checkpoint: the hash of each chunk of
/// all but its graph and its keys, what each chunk of the graph's pages holds,
/// and the root of the tree over the keys.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Manifest {
    chunks: Vec<ChunkHash>,
    pages: Vec<Listed>,
    keys: Digest,
}

impl Manifest {
    /// The manifest of `chunks`, in order, of a graph whose chunks are
    /// `pages`, and of keys whose tree has the root `keys`.
    pub(crate) fn over<'a>(
        chunks: impl IntoIterator<Item = &'a [u8]>,
        pages: Vec<Listed>,
        keys: Digest,
    ) -> Self {
        Self::named(chunks.into_iter().map(ChunkHash::of).collect(), pages, keys)
    }

    /// The manifest of the chunks `chunks` name, in order, of a graph whose
    /// chunks are `pages`, and of keys whose tree has the root `keys`.
    pub(crate) const fn named(chunks: Vec<ChunkHash>, pages: Vec<Listed>, keys: Digest) -> Self {
        Self {
            chunks,
            pages,
            keys,
        }
    }

    /// The root of the tree over the keys alone.
    #[must_use]
    pub const fn keys(&self) -> Digest {
        self.keys
    }

    /// The hash of each chunk but those of the graph, in order.
    #[must_use]
    pub fn chunks(&self) -> &[ChunkHash] {
        &self.chunks
    }

    /// What each chunk of the graph's pages holds, in order.
    #[must_use]
    pub fn pages(&self) -> &[Listed] {
        &self.pages
    }

    /// The name of each chunk of the state, in order: those of the graph
    /// last.
    pub fn names(&self) -> impl Iterator<Item = ChunkHash> + '_ {
        let pages = self.pages.iter().map(ChunkHash::listed);
        self.chunks.iter().copied().chain(pages)
    }

    /// The name of chunk `index` of the state.
    #[must_use]
    pub fn name(&self, index: u32) -> Option<ChunkHash> {
        self.names().nth(usize::try_from(index).ok()?)
    }

    /// How many chunks the state takes besides its keys.
    #[must_use]
    pub const fn count(&self) -> usize {
        self.chunks.len().saturating_add(self.pages.len())
    }

    /// Whether `bytes` are chunk `index` of the state.
    #[must_use]
    pub fn holds(&self, index: u32, bytes: &[u8]) -> bool {
        self.name(index).is_some_and(|name| name.names(bytes))
    }

    /// Writes the hashes after their count, `u32`, then the chunks of the
    /// graph likewise, then the root of the keys.
    pub(crate) fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        put_count(out, self.chunks.len())?;
        self.chunks
            .iter()
            .try_for_each(|hash| out.write_all(hash.as_bytes()))?;
        put_count(out, self.pages.len())?;
        out.write_all(&self.listed())?;
        out.write_all(self.keys.as_bytes())
    }

    /// Reads a manifest, which names at least the head.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        // Each is read before there is room for the next: a count past what
        // is left is a lie, and takes no memory.
        let chunks = (0..read_count(reader)?).map(|_| reader.read().map(ChunkHash));
        let chunks: Vec<_> = chunks.collect::<Result<_, _>>()?;
        if chunks.is_empty() {
            return Err(DecodeError::Invalid);
        }
        let pages = (0..read_count(reader)?).map(|_| Listed::decode(reader));
        let pages = pages.collect::<Result<_, _>>()?;
        let keys = Digest::new(reader.read()?);
        Ok(Self::named(chunks, pages, keys))
    }

    /// The chunks of the graph, one after another.
    fn listed(&self) -> Vec<u8> {
        let mut listed = Vec::new();
        self.pages.iter().for_each(|of| of.encode(&mut listed));
        listed
    }

    /// The root that names the state.
    #[must_use]
    pub fn root(&self) -> StateRoot {
        let mut hasher = blake3::Hasher::new_derive_key(ROOT_CONTEXT);
        let sizes = [self.chunks.len(), self.pages.len()];
        for count in sizes.map(|count| u64::try_from(count).unwrap_or(u64::MAX)) {
            let _count = hasher.update(&count.to_le_bytes());
        }
        for chunk in &self.chunks {
            let _chunk = hasher.update(chunk.as_bytes());
        }
        let _pages = hasher.update(&self.listed());
        let _keys = hasher.update(self.keys.as_bytes());
        StateRoot::new(*hasher.finalize().as_bytes())
    }
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroU64;

    use oleaph_codec::{DecodeError, Reader};
    use oleaph_consensus::NodeId;
    use oleaph_crypto::merkle::Digest;
    use oleaph_graph::{Change, Listed, Partitions, Roots, Vgp};
    use oleaph_shard::FieldedShard;
    use oleaph_storage::{Version, WriteBatch};

    use super::{Framed, Height, Interval, Manifest, Milestone, Succession, Tips, cut};
    use crate::committee::{Domain, Endorsement, Signatures, Vouchers};
    use crate::fixture::{DOMAIN, change_to, closed_in, closed_to, committee, key, vouchers};
    use crate::rejection::Rejection;
    use crate::view::Epoch;

    /// The root of the tree over some keys.
    const KEYS: Digest = Digest::new([4; 32]);

    fn every(blocks: u64) -> Interval {
        Interval::new(NonZeroU64::new(blocks).unwrap())
    }

    /// The epoch that `change_in(domain, epoch, members)` starts, which
    /// nodes 1 to 3 closed the one before with.
    fn succession_in(domain: Domain, epoch: u64, members: &[u64]) -> Succession {
        closed_in(domain, epoch, members, &[1, 2, 3])
    }

    #[test]
    fn tips_tell_which_subtrees_they_are_and_whether_any() {
        let [one, other] = [1, 2].map(|byte| Digest::new([byte; 32]));
        let tips = Tips::of([one]);
        assert!(tips.hold(one) && !tips.hold(other) && !tips.is_empty());
        assert!(Tips::default().is_empty() && !Tips::default().hold(one));
    }

    #[test]
    fn a_succession_is_the_word_of_a_quorum_of_the_committee_it_ends() {
        let succession = closed_to(1, &[1, 2, 3, 4]);
        assert_eq!(
            succession.verify(&vouchers()),
            Ok(()),
            "three of the four closed their epoch"
        );
        assert_eq!(
            Succession::chain(&vouchers(), [&succession]),
            Ok(vouchers().after(&succession.change)),
            "it leads on"
        );
        let verified = |signers: &[u64]| {
            let closed = closed_in(DOMAIN, 1, &[1, 2, 3, 4], signers);
            closed.verify(&vouchers())
        };
        assert_eq!(
            verified(&[2, 3]),
            Err(Rejection::Short { have: 2, need: 3 }),
            "more than may be faulty, and no quorum"
        );
        assert_eq!(
            verified(&[1, 2, 9]),
            Err(Rejection::Stranger(NodeId::new(9))),
            "one of no seat"
        );
        let elsewhere = closed_in(Domain::new([3; 32]), 1, &[1, 2, 3, 4], &[1, 2, 3]);
        assert_eq!(
            elsewhere.verify(&vouchers()),
            Err(Rejection::Forged(NodeId::new(1))),
            "closings in another domain"
        );
        // What the committee consented to, it may not have made.
        let change = change_to(1, &[1, 2, 3, 4]).change().clone();
        let consents = (1..=3).map(|node| {
            let by = Endorsement::sign(&key(node), DOMAIN, NodeId::new(node), &change);
            (by.signer(), by.signature().clone())
        });
        let consents = Signatures::new(consents);
        let consented = Succession::new(change, Milestone::NONE, consents);
        assert_eq!(
            consented.verify(&vouchers()),
            Err(Rejection::Forged(NodeId::new(1))),
            "consent alone"
        );

        let mut bytes = Vec::new();
        succession.encode(&mut bytes).unwrap();
        let mut reader = Reader::new(&bytes);
        assert_eq!(
            Succession::decode(&mut reader).unwrap(),
            succession,
            "round trip"
        );
        reader.finish().unwrap();
        let short = bytes.len() - 1;
        assert_eq!(
            Succession::decode(&mut Reader::new(&bytes[..short])),
            Err(DecodeError::Truncated),
            "cut short"
        );
    }

    #[test]
    fn a_succession_covers_one_whose_every_closing_it_has() {
        let of = |signers: &[u64]| closed_in(DOMAIN, 1, &[1, 2, 3, 4], signers);
        let three = of(&[1, 2, 3]);
        assert!(three.covers(&three), "itself");
        assert!(three.covers(&of(&[1, 3])), "one with fewer");
        assert!(!three.covers(&of(&[4])), "fewer, but another's");
        assert!(!three.covers(&of(&[1, 2, 3, 4])), "one with more");
    }

    #[test]
    fn a_chain_of_successions_leads_from_a_committee_to_who_decides_now() {
        let first = succession_in(DOMAIN, 1, &[1, 2, 3]);
        let one = vouchers().after(&first.change);
        let second = succession_in(one.domain(), 2, &[1, 2, 3, 4]);
        let now = one.after(&second.change);
        assert_eq!(
            Succession::chain(&vouchers(), [&first, &second]),
            Ok(now.clone()),
            "each from the one before"
        );
        assert_eq!(
            Succession::chain(&one, [&first, &second]),
            Ok(now),
            "those it knows are passed over"
        );
        assert_eq!(Succession::chain(&vouchers(), []), Ok(vouchers()), "none");
        assert_eq!(
            Succession::chain(&vouchers(), [&second]),
            Err(Rejection::OtherEpoch(Epoch::new(2), Epoch::FIRST)),
            "one missed"
        );
        let stranger = Vouchers::new(Epoch::FIRST, committee(), Domain::new([2; 32]));
        assert_eq!(
            Succession::chain(&stranger, [&first]),
            Err(Rejection::Forged(NodeId::new(1))),
            "another committee's"
        );
    }

    #[test]
    fn heights_and_intervals_count_blocks() {
        let ten = every(10);
        assert!(!ten.at(Height::ZERO), "nothing at zero");
        assert!(ten.at(Height::new(10)), "at ten");
        assert!(!ten.at(Height::new(11)), "not at eleven");
        assert_eq!(Height::new(4).next(), Some(Height::new(5)), "next");
        assert_eq!(Height::new(u64::MAX).next(), None, "the last");
        assert_eq!(Height::new(42).get(), 42, "counts blocks");
        assert_eq!(Height::new(3).to_string(), "height 3", "shown");
        assert_eq!(Interval::DEFAULT, every(2000), "two thousand");
    }

    #[test]
    fn the_root_names_the_state() {
        let of = |state: &FieldedShard, keys| {
            let chunks: Vec<_> = cut(state).map(Result::unwrap).collect();
            Manifest::over(chunks.iter().map(Vec::as_slice), Vec::new(), keys)
        };
        let (no_keys, a_key) = (Digest::new([0; 32]), Digest::new([1; 32]));
        let empty = of(&FieldedShard::default(), no_keys);
        assert_eq!(empty, of(&FieldedShard::default(), no_keys), "fixed");
        assert_eq!(empty.count(), 1, "the head alone");
        assert_eq!(empty.keys(), no_keys, "and the keys");
        let other = of(&FieldedShard::default(), a_key);
        assert_ne!(other.root(), empty.root(), "other keys");
        let mut state = FieldedShard::default();
        let _applied = state.apply(
            Version::new(1),
            oleaph_storage::Command::Kv(WriteBatch::new().put("a", "1")),
        );
        let written = of(&state, no_keys);
        assert_eq!(written.count(), 1, "no chunk of keys");
        assert_ne!(written.root(), empty.root(), "another version");
    }

    #[test]
    fn the_root_names_each_chunk_in_order() {
        let chunks: [&[u8]; 3] = [b"head", b"keys", b"keys"];
        let manifest = Manifest::over(chunks, Vec::new(), KEYS);
        assert_eq!(manifest.count(), 3, "three");
        assert_eq!(manifest.chunks()[1], manifest.chunks()[2], "same bytes");
        assert_ne!(manifest.chunks()[0], manifest.chunks()[1], "other bytes");
        assert!(manifest.holds(0, b"head"), "holds the head");
        assert!(!manifest.holds(0, b"keys"), "not at that index");
        assert!(!manifest.holds(3, b"keys"), "past the end");
        let shorter = Manifest::over(chunks.into_iter().take(2), Vec::new(), KEYS);
        assert_ne!(shorter.root(), manifest.root(), "the count counts");
        let reordered = Manifest::over(chunks.into_iter().rev(), Vec::new(), KEYS);
        assert_ne!(reordered.root(), manifest.root(), "the order counts");
    }

    /// A graph of one vertex, of `labels`, with its chunks and what each
    /// holds.
    fn graph(labels: Vec<lara_graph::NodeLabel>) -> (Vec<Vec<u8>>, Vec<Listed>) {
        let mut graph = Partitions::default();
        let vgp = Vgp::new(3);
        let _added = graph.apply(&Change::AddNode { vgp, labels }).unwrap();
        let list = Roots::of(&graph).chunks(&graph);
        let chunks = list.iter().map(|listed| graph.chunk_from(listed.from()));
        (chunks.map(Option::unwrap).collect(), list)
    }

    #[test]
    fn the_chunks_of_the_graph_come_after_the_others() {
        let (chunks, list) = graph(Vec::new());
        let own: [&[u8]; 2] = [b"head", b"rest"];
        let manifest = Manifest::over(own, list, KEYS);
        assert_eq!(manifest.count(), 2 + chunks.len());
        for (index, chunk) in (2..).zip(&chunks) {
            assert!(manifest.holds(index, chunk), "{index}");
            assert!(manifest.name(index).unwrap().names(chunk));
            assert!(!manifest.holds(0, chunk) && !manifest.holds(index, b"head"));
        }
        assert_eq!(manifest.names().count(), manifest.count());
        assert_eq!(manifest.name(u32::MAX), None);
        // Whatever the graph holds, and that it is the graph's, counts.
        let roots = [
            Manifest::over(own, Vec::new(), KEYS),
            Manifest::over(own, graph(vec![lara_graph::NodeLabel::new(1)]).1, KEYS),
            Manifest::named(manifest.names().collect(), Vec::new(), KEYS),
        ];
        for other in roots {
            assert_ne!(other.root(), manifest.root());
        }
        let mut encoded = Vec::new();
        manifest.encode(&mut encoded).unwrap();
        let mut reader = Reader::new(&encoded);
        assert_eq!(Manifest::decode(&mut reader), Ok(manifest));
        reader.finish().unwrap();
    }

    #[test]
    fn a_manifest_names_its_head_at_least() {
        let manifest = Manifest::over([b"head".as_slice(), b"keys"], Vec::new(), KEYS);
        let mut encoded = Vec::new();
        manifest.encode(&mut encoded).unwrap();
        let mut reader = Reader::new(&encoded);
        assert_eq!(
            Manifest::decode(&mut reader),
            Ok(manifest.clone()),
            "roundtrip"
        );
        let mut followed = encoded.clone();
        followed.extend_from_slice(b"more");
        let mut after = Reader::new(&followed);
        assert_eq!(Manifest::decode(&mut after), Ok(manifest), "followed");
        let mut lying = encoded.clone();
        lying[0] = 3;
        assert_eq!(
            Manifest::decode(&mut Reader::new(&lying)),
            Err(DecodeError::Truncated),
            "more hashes than bytes"
        );
        let none = 0_u32.to_le_bytes();
        assert_eq!(
            Manifest::decode(&mut Reader::new(&none)),
            Err(DecodeError::Invalid),
            "no head"
        );
    }

    #[test]
    fn a_frame_holds_its_chunks_and_no_more() {
        let chunks = vec![b"head".to_vec(), Vec::new(), b"keys".to_vec()];
        let framed = Framed::frame(&chunks).unwrap();
        let read: Vec<&[u8]> = Framed::read(&framed).unwrap().chunks().collect();
        assert_eq!(read, [b"head".as_slice(), b"", b"keys"], "the chunks");
        let mut long = framed.clone();
        long.push(0);
        assert_eq!(
            Framed::read(&long).err(),
            Some(DecodeError::Invalid),
            "trailing"
        );
        let short = &framed[..framed.len() - 1];
        assert_eq!(
            Framed::read(short).err(),
            Some(DecodeError::Invalid),
            "short"
        );
        let empty = Framed::frame(&[]).unwrap();
        assert_eq!(
            Framed::read(&empty).err(),
            Some(DecodeError::Invalid),
            "no head"
        );
        let mut huge = 2_u32.to_le_bytes().to_vec();
        huge.extend_from_slice(&u64::MAX.to_le_bytes());
        huge.extend_from_slice(&1_u64.to_le_bytes());
        assert_eq!(
            Framed::read(&huge).err(),
            Some(DecodeError::Invalid),
            "overflow"
        );
        assert_eq!(
            Framed::read(&huge[..6]).err(),
            Some(DecodeError::Truncated),
            "cut in its lengths"
        );
    }

    proptest::proptest! {
        #[test]
        fn reading_arbitrary_frames_never_panics(bytes in proptest::collection::vec(proptest::prelude::any::<u8>(), 0..64)) {
            if let Ok(framed) = Framed::read(&bytes) {
                proptest::prop_assert!(framed.chunks().count() >= 1, "a head");
            }
            let _manifest = Manifest::decode(&mut Reader::new(&bytes));
        }
    }
}

#[cfg(kani)]
mod proofs {
    use oleaph_codec::Reader;

    use super::Manifest;

    /// Reading a manifest never panics, and one read names at least the
    /// head and no more chunks than the input holds hashes.
    #[kani::proof]
    #[kani::unwind(4)]
    fn manifest_decode_is_total() {
        let buf: [u8; 68] = kani::any();
        let len: usize = kani::any_where(|len| *len <= buf.len());
        let mut reader = Reader::new(&buf[..len]);
        if let Ok(manifest) = Manifest::decode(&mut reader) {
            assert!(manifest.count() >= 1, "the head at least");
            assert!(4 + manifest.count() * 32 <= len, "hashes the input holds");
        }
    }
}
