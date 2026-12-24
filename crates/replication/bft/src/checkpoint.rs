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
//! all that is not a key, and the root of the tree over the shard's keys,
//! which the shard's attested root covers too, so that a replica has it
//! as it applies. It says nothing of how a replica keeps its keys, which
//! each does its own way.
//!
//! A replica catching up can take each chunk from anyone and check it, and
//! the keys a subtree at a time: the hash of a subtree checks its leaves,
//! or those of the subtrees it is made of, whatever parts the one that
//! hands it over cut it into. It takes only what its own states lack.

use std::fmt;
use std::io::{self, Write};
use std::num::NonZeroU64;
use std::ops::Range;

use oleaph_codec::{DecodeError, Reader};
use oleaph_consensus::{NodeId, Peer};
use oleaph_crypto::merkle::{Digest, Path};
use oleaph_shard::FieldedShard;

use crate::committee::{ChangeCertificate, Committee, Domain, Vouchers};
use crate::rejection::Rejection;
use crate::vertex::attest::Certificate;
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
    /// of all but the keys; what the blocks since the last one wrote to
    /// the keys is written behind, once each however often. The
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

/// How an epoch succeeded the one before.
///
/// It holds the change that epoch's committee made, and what shows the
/// change is the one that ended it, since a committee may consent to
/// more than one: headers that more than `f` members of the committee
/// the change starts signed in the domain it leads to. A member signs
/// there only once the change ended the epoch before, and a committee a
/// quorum consented to has no more than `f` that lie.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Succession {
    change: ChangeCertificate,
    domain: Domain,
    entered: Certificate,
}

impl Succession {
    /// The epoch `change` starts, decided in `domain`, which the
    /// headers of `entered` show its committee went on to.
    #[must_use]
    pub const fn new(change: ChangeCertificate, domain: Domain, entered: Certificate) -> Self {
        Self {
            change,
            domain,
            entered,
        }
    }

    /// The epoch it starts.
    #[must_use]
    pub const fn epoch(&self) -> Epoch {
        self.change.epoch()
    }

    /// The change.
    #[must_use]
    pub const fn change(&self) -> &ChangeCertificate {
        &self.change
    }

    /// The committee it starts.
    #[must_use]
    pub const fn committee(&self) -> &Committee {
        self.change.committee()
    }

    /// Where the members of the committee it starts listen.
    pub fn peers(&self) -> impl Iterator<Item = (NodeId, Peer)> + '_ {
        self.change.peers()
    }

    /// The domain the epoch decides in.
    #[must_use]
    pub const fn domain(&self) -> Domain {
        self.domain
    }

    /// Who decides the epoch: the committee it starts, in its domain.
    #[must_use]
    pub fn vouchers(&self) -> Vouchers {
        Vouchers::new(self.change.committee().clone(), self.domain)
    }

    /// Checks that the epoch before, `epoch` decided by `committee` in
    /// `domain`, made the change, that the change leads to the domain it
    /// names, and that its headers are the next committee's in it.
    ///
    /// # Errors
    ///
    /// When the change is not that committee's, or leads to another
    /// domain, or the headers are not those of more than `f` members of
    /// the committee it starts.
    pub fn verify(
        &self,
        committee: &Committee,
        domain: Domain,
        epoch: Epoch,
    ) -> Result<(), Rejection> {
        self.change.verify(committee, domain, epoch)?;
        if domain.next(&self.change) != self.domain {
            return Err(Rejection::Unended(self.epoch()));
        }
        self.entered.verify(self.change.committee(), self.domain)
    }

    /// Who decides after `successions`, and the epoch they decide, from
    /// `vouchers`, who decide `epoch`: each succession past `epoch`
    /// checked, in order, against the committee before it. Those not past
    /// `epoch` are passed over.
    ///
    /// # Errors
    ///
    /// When one does not follow from the committee before it.
    pub fn chain<'a>(
        vouchers: &Vouchers,
        epoch: Epoch,
        successions: impl IntoIterator<Item = &'a Self>,
    ) -> Result<(Epoch, Vouchers), Rejection> {
        let (mut at, mut deciding) = (epoch, vouchers.clone());
        for succession in successions {
            if succession.epoch() <= at {
                continue;
            }
            succession.verify(deciding.committee(), deciding.domain(), at)?;
            (at, deciding) = (succession.epoch(), succession.vouchers());
        }
        Ok((at, deciding))
    }

    /// Writes the change, the domain it leads to and the headers signed
    /// in it.
    ///
    /// # Errors
    ///
    /// When a part is too long for its prefix, or `out` fails.
    pub fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        self.change.encode(out)?;
        out.write_all(self.domain.as_bytes())?;
        self.entered.encode(out)
    }

    /// Reads what [`Succession::encode`] wrote.
    ///
    /// # Errors
    ///
    /// When the bytes end early or do not parse.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let change = ChangeCertificate::decode(reader)?;
        let domain = Domain::new(reader.read()?);
        let entered = Certificate::decode(reader)?;
        Ok(Self::new(change, domain, entered))
    }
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
    /// Its chunk of this index, from 0.
    Chunk(u32),
    /// The subtree this leads to in the tree over its keys.
    Keys(Path),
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

/// All of a state at a checkpoint but its keys, in chunks, framed as one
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
/// all but its keys, and the root of the tree over those.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Manifest {
    chunks: Vec<ChunkHash>,
    keys: Digest,
}

impl Manifest {
    /// The manifest of `chunks`, in order, and of keys whose tree has the
    /// root `keys`.
    pub(crate) fn over<'a>(chunks: impl IntoIterator<Item = &'a [u8]>, keys: Digest) -> Self {
        Self::named(chunks.into_iter().map(ChunkHash::of).collect(), keys)
    }

    /// The manifest of the chunks `chunks` name, in order, and of keys
    /// whose tree has the root `keys`.
    pub(crate) const fn named(chunks: Vec<ChunkHash>, keys: Digest) -> Self {
        Self { chunks, keys }
    }

    /// The root of the tree over the keys alone.
    #[must_use]
    pub const fn keys(&self) -> Digest {
        self.keys
    }

    /// The hash of each chunk, in order.
    #[must_use]
    pub fn chunks(&self) -> &[ChunkHash] {
        &self.chunks
    }

    /// How many chunks the state takes besides its keys.
    #[must_use]
    pub const fn count(&self) -> usize {
        self.chunks.len()
    }

    /// Whether `bytes` are chunk `index` of the state.
    #[must_use]
    pub fn holds(&self, index: u32, bytes: &[u8]) -> bool {
        usize::try_from(index)
            .ok()
            .and_then(|index| self.chunks.get(index))
            .is_some_and(|hash| *hash == ChunkHash::of(bytes))
    }

    pub(crate) fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        put_count(out, self.chunks.len())?;
        self.chunks
            .iter()
            .try_for_each(|hash| out.write_all(hash.as_bytes()))?;
        out.write_all(self.keys.as_bytes())
    }

    /// Reads a manifest, which names at least the head.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let count = read_count(reader)?;
        if count == 0 {
            return Err(DecodeError::Invalid);
        }
        // Each hash takes 32 bytes: a count past what is left is a lie.
        let bytes = usize::try_from(count)
            .ok()
            .and_then(|count| count.checked_mul(32));
        if bytes.is_none_or(|bytes| bytes > reader.remaining()) {
            return Err(DecodeError::Truncated);
        }
        let chunks = (0..count)
            .map(|_| reader.read().map(ChunkHash))
            .collect::<Result<_, _>>()?;
        let keys = Digest::new(reader.read()?);
        Ok(Self { chunks, keys })
    }

    /// The root that names the state.
    #[must_use]
    pub fn root(&self) -> StateRoot {
        let mut hasher = blake3::Hasher::new_derive_key(ROOT_CONTEXT);
        let count = u64::try_from(self.chunks.len()).unwrap_or(u64::MAX);
        let _count = hasher.update(&count.to_le_bytes());
        for chunk in &self.chunks {
            let _chunk = hasher.update(chunk.as_bytes());
        }
        let _keys = hasher.update(self.keys.as_bytes());
        StateRoot::new(*hasher.finalize().as_bytes())
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::num::NonZeroU64;

    use oleaph_codec::{DecodeError, Reader};
    use oleaph_consensus::NodeId;
    use oleaph_crypto::merkle::Digest;
    use oleaph_shard::FieldedShard;
    use oleaph_storage::{Version, WriteBatch};

    use super::{Framed, Height, Interval, Manifest, Succession, cut};
    use crate::committee::{Domain, Vouchers};
    use crate::fixture::{DOMAIN, change_in, change_to, committee, key, vouchers};
    use crate::header::Round;
    use crate::rejection::Rejection;
    use crate::vertex::attest::Certificate;
    use crate::vertex::{Applied, Attested, Block, BlockHeader, Claims, Origin, Payload};
    use crate::view::{Epoch, Time};

    /// The root of the tree over some keys.
    const KEYS: Digest = Digest::new([4; 32]);

    fn every(blocks: u64) -> Interval {
        Interval::new(NonZeroU64::new(blocks).unwrap())
    }

    /// Headers the members `authors` signed in `domain`, each saying it
    /// applied the same ledger.
    fn headers(domain: Domain, authors: &[u64]) -> Certificate {
        let applied = Applied::new(Height::new(4), Digest::new([7; 32]));
        let refs = BTreeSet::new();
        let blocks: Vec<Block> = authors
            .iter()
            .map(|author| {
                let origin = Origin::new(
                    NodeId::new(*author),
                    Epoch::new(1),
                    Round::new(2),
                    Time::new(5),
                );
                let said = Attested::new(applied, applied);
                let header = BlockHeader::new(origin, &refs, Claims::NONE, Payload::Empty, said);
                Block::sign(&key(*author), domain, header, refs.clone())
            })
            .collect();
        Certificate::of(applied, &blocks)
    }

    /// The epoch `change_in(domain, epoch, members)` starts, which the
    /// first two of `members` show they went on to.
    fn succession_in(domain: Domain, epoch: u64, members: &[u64]) -> Succession {
        let change = change_in(domain, epoch, members);
        let next = domain.next(&change);
        Succession::new(change, next, headers(next, &members[..2]))
    }

    #[test]
    fn a_succession_is_the_word_of_the_committee_it_starts() {
        let change = change_to(1, &[1, 2, 3, 4]);
        let next = DOMAIN.next(&change);
        let succession = Succession::new(change.clone(), next, headers(next, &[2, 3]));
        assert_eq!(succession.domain(), next, "where the change leads");
        assert_eq!(
            succession.verify(&committee(), DOMAIN, Epoch::FIRST),
            Ok(()),
            "two of the four it starts signed there"
        );
        assert_eq!(
            Succession::chain(&vouchers(), Epoch::FIRST, [&succession]),
            Ok((Epoch::new(1), succession.vouchers())),
            "it leads on"
        );
        let alone = Succession::new(change.clone(), next, headers(next, &[2]));
        assert_eq!(
            alone.verify(&committee(), DOMAIN, Epoch::FIRST),
            Err(Rejection::Short { have: 1, need: 2 }),
            "one member's word"
        );
        let before = Succession::new(change.clone(), next, headers(DOMAIN, &[2, 3]));
        assert_eq!(
            before.verify(&committee(), DOMAIN, Epoch::FIRST),
            Err(Rejection::Forged(NodeId::new(2))),
            "headers of the epoch before show nothing"
        );
        let other = Domain::new([3; 32]);
        let elsewhere = Succession::new(change, other, headers(other, &[2, 3]));
        assert_eq!(
            elsewhere.verify(&committee(), DOMAIN, Epoch::FIRST),
            Err(Rejection::Unended(Epoch::new(1))),
            "a domain the change does not lead to"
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
    fn a_chain_of_successions_leads_from_a_committee_to_who_decides_now() {
        let first = succession_in(DOMAIN, 1, &[1, 2, 3]);
        let second = succession_in(first.domain(), 2, &[1, 2, 3, 4]);
        let now = (Epoch::new(2), second.vouchers());
        assert_eq!(
            Succession::chain(&vouchers(), Epoch::FIRST, [&first, &second]),
            Ok(now.clone()),
            "each from the one before"
        );
        assert_eq!(
            Succession::chain(&first.vouchers(), Epoch::new(1), [&first, &second]),
            Ok(now),
            "those it knows are passed over"
        );
        assert_eq!(
            Succession::chain(&vouchers(), Epoch::FIRST, []),
            Ok((Epoch::FIRST, vouchers())),
            "none"
        );
        assert_eq!(
            Succession::chain(&vouchers(), Epoch::FIRST, [&second]),
            Err(Rejection::OtherEpoch(Epoch::new(2), Epoch::FIRST)),
            "one missed"
        );
        let stranger = Vouchers::new(committee(), Domain::new([2; 32]));
        assert_eq!(
            Succession::chain(&stranger, Epoch::FIRST, [&first]),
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
            Manifest::over(chunks.iter().map(Vec::as_slice), keys)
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
        let manifest = Manifest::over(chunks, KEYS);
        assert_eq!(manifest.count(), 3, "three");
        assert_eq!(manifest.chunks()[1], manifest.chunks()[2], "same bytes");
        assert_ne!(manifest.chunks()[0], manifest.chunks()[1], "other bytes");
        assert!(manifest.holds(0, b"head"), "holds the head");
        assert!(!manifest.holds(0, b"keys"), "not at that index");
        assert!(!manifest.holds(3, b"keys"), "past the end");
        let shorter = Manifest::over(chunks.into_iter().take(2), KEYS);
        assert_ne!(shorter.root(), manifest.root(), "the count counts");
        let reordered = Manifest::over(chunks.into_iter().rev(), KEYS);
        assert_ne!(reordered.root(), manifest.root(), "the order counts");
    }

    #[test]
    fn a_manifest_names_its_head_at_least() {
        let manifest = Manifest::over([b"head".as_slice(), b"keys"], KEYS);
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
