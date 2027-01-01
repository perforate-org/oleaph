//! A block as it travels: the header its author signs, always as long,
//! the blocks it refers to, and the commands it carries with it.
//!
//! The header names what it does not hold by a hash: the references by
//! a hash in the header, the commands by its [`Payload`]. A header and
//! its signature are then enough to show what its author says it has
//! applied, with neither the references nor the commands along.
//!
//! Commands too long to travel with a block travel apart from it
//! ([`Parcel`]), and the block carries none besides.
//!
//! One encoding to a header: the bytes a value leaves unused are zero, and
//! other bytes are no header. A block's name, the hash of its header's
//! bytes, is then the name of one header only.

use std::collections::BTreeSet;
use std::io::{self, Write};

use oleaph_codec::{DecodeError, Reader};
use oleaph_consensus::NodeId;
use oleaph_crypto::merkle::Digest;
use oleaph_crypto::{Signature, SigningKey};

pub use self::batch::{Batch, Command, Section, TooLong};
pub use self::lanes::{Lane, Laned};
pub(crate) use self::lanes::{Lanes, Load, Sealed};
pub use self::lean::Lean;
pub use self::parcel::{Given, NoParcel, Parcel};
pub use self::payload::{Carried, Payload};
pub use self::posts::Post;
pub(crate) use self::posts::Posts;
use crate::committee::{Committee, Domain};
use crate::header::{BlockId, Cited, Claim, Header, Round};
use crate::rejection::Rejection;
use crate::view::{Epoch, Height, Rank, Time};
use crate::wire::{put_count, put_signature, read_count, read_signature};

pub(crate) mod attest;
mod batch;
mod lanes;
mod lean;
mod packed;
mod parcel;
mod payload;
mod posts;

/// How long a block's name or a hash is.
const HASH_LEN: usize = 32;

/// How many ranks a round has at most: a claim of each.
#[expect(
    clippy::as_conversions,
    reason = "a constant needs `as` to widen a `u8`, which loses nothing"
)]
const RANKS: usize = Rank::COUNT as usize;

/// How long a header's claims are: a tag and a block's name for each rank.
const CLAIMS_LEN: usize = RANKS * (1 + HASH_LEN);

/// How long every header is, in bytes.
///
/// The author, epoch, round and time, eight each; the hash of the
/// references; the claims; the payload, a tag, its length and its hash;
/// and two ledgers applied, a height and a root each.
pub const HEADER_LEN: usize =
    8 * 4 + HASH_LEN + CLAIMS_LEN + (1 + 4 + HASH_LEN) + 2 * (8 + HASH_LEN);

/// The hash that stands for none.
const NO_HASH: [u8; HASH_LEN] = [0; HASH_LEN];

/// Derives the name of a block from its header.
const ID_CONTEXT: &str = "oleaph 2026-12 bft dag block";

/// Derives the hash of the blocks a block refers to.
const PARENTS_CONTEXT: &str = "oleaph 2026-12 bft dag parents";

/// What a block's author signs, after the domain: nothing else a member
/// signs starts so.
const BLOCK: &[u8] = b"oleaph dag block";

/// What a header's claims are encoded as.
mod tag {
    pub(super) const NO_CLAIM: u8 = 0;
    pub(super) const COMMIT: u8 = 1;
    pub(super) const SKIP: u8 = 2;
}

/// A ledger its author has applied: how many blocks, and the root of the
/// state they make.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Applied {
    height: Height,
    root: Digest,
}

impl Applied {
    /// The ledger of no block.
    pub const NONE: Self = Self {
        height: Height::ZERO,
        root: Digest::new(NO_HASH),
    };

    /// The ledger of `height` blocks, whose state has the root `root`.
    #[must_use]
    pub const fn new(height: Height, root: Digest) -> Self {
        Self { height, root }
    }

    /// How many blocks it holds.
    #[must_use]
    pub const fn height(self) -> Height {
        self.height
    }

    /// The root of its state.
    #[must_use]
    pub const fn root(self) -> Digest {
        self.root
    }

    /// Writes the height, `u64`, then the root.
    pub(crate) fn encode(self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.height.get().to_le_bytes());
        out.extend_from_slice(self.root.as_bytes());
    }

    /// Reads what [`Applied::encode`] wrote.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            height: Height::new(reader.read()?),
            root: Digest::new(reader.read()?),
        })
    }
}

/// What a block claims of the slots two rounds before it: of each rank,
/// one claim or none.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Claims([Option<Claim>; RANKS]);

impl Claims {
    /// No claim of any slot.
    pub const NONE: Self = Self([None; RANKS]);

    /// The claims `claims`, each of the slot of its rank: the last of a
    /// rank named twice.
    #[must_use]
    pub fn new(claims: impl IntoIterator<Item = (Rank, Claim)>) -> Self {
        let mut made = Self::NONE;
        for (rank, claim) in claims {
            if let Some(slot) = made.0.get_mut(usize::from(rank.get())) {
                *slot = Some(claim);
            }
        }
        made
    }

    /// The claims, each with the rank of its slot.
    fn iter(&self) -> impl Iterator<Item = (Rank, Claim)> + '_ {
        (0..Rank::COUNT)
            .filter_map(Rank::new)
            .zip(self.0.iter())
            .filter_map(|(rank, claim)| Some((rank, (*claim)?)))
    }

    fn encode(&self, out: &mut Vec<u8>) {
        for claim in &self.0 {
            put_claim(out, *claim);
        }
    }

    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let mut claims = Self::NONE;
        for slot in &mut claims.0 {
            *slot = read_claim(reader)?;
        }
        Ok(claims)
    }
}

/// Appends `claim` as its tag and the block it names, or zeros.
fn put_claim(out: &mut Vec<u8>, claim: Option<Claim>) {
    let (tag, block) = match claim {
        None => (tag::NO_CLAIM, NO_HASH),
        Some(Claim::Commit(block)) => (tag::COMMIT, *block.as_bytes()),
        Some(Claim::Skip) => (tag::SKIP, NO_HASH),
    };
    out.push(tag);
    out.extend_from_slice(&block);
}

/// Reads a claim written by [`put_claim`].
fn read_claim(reader: &mut Reader<'_>) -> Result<Option<Claim>, DecodeError> {
    let tag: u8 = reader.read()?;
    let block: [u8; HASH_LEN] = reader.read()?;
    match tag {
        tag::COMMIT => Ok(Some(Claim::Commit(BlockId::new(block)))),
        tag::NO_CLAIM | tag::SKIP if block != NO_HASH => Err(DecodeError::Invalid),
        tag::NO_CLAIM => Ok(None),
        tag::SKIP => Ok(Some(Claim::Skip)),
        other => Err(DecodeError::Tag(other)),
    }
}

/// Whose block it is and where it stands: its author, the epoch of the
/// committee, its round, and when its author says it made it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Origin {
    author: NodeId,
    epoch: Epoch,
    round: Round,
    proposed_at: Time,
}

impl Origin {
    /// `author`'s block of `round` in `epoch`, made at `proposed_at`.
    #[must_use]
    pub const fn new(author: NodeId, epoch: Epoch, round: Round, proposed_at: Time) -> Self {
        Self {
            author,
            epoch,
            round,
            proposed_at,
        }
    }
}

/// What a block's author says it has applied: the latest ledger, and the
/// one every member reports at the same height, so that members who apply
/// at their own pace still name one ledger together.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Attested {
    latest: Applied,
    pinned: Applied,
}

impl Attested {
    /// Nothing applied yet.
    pub const NONE: Self = Self {
        latest: Applied::NONE,
        pinned: Applied::NONE,
    };

    /// `latest`, the last ledger applied, and `pinned`, the one at the
    /// height every member reports.
    #[must_use]
    pub const fn new(latest: Applied, pinned: Applied) -> Self {
        Self { latest, pinned }
    }

    /// The last ledger applied.
    #[must_use]
    pub const fn latest(self) -> Applied {
        self.latest
    }
}

/// The ledgers it names: the last, then the one every member reports.
impl IntoIterator for Attested {
    type Item = Applied;
    type IntoIter = std::array::IntoIter<Applied, 2>;

    fn into_iter(self) -> Self::IntoIter {
        [self.latest, self.pinned].into_iter()
    }
}

/// What a block's author signs: always [`HEADER_LEN`] bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlockHeader {
    origin: Origin,
    parents: Digest,
    claims: Claims,
    payload: Payload,
    attested: Attested,
}

impl BlockHeader {
    /// The header of the block of `origin` that refers to `refs`, claims
    /// `claims`, carries `payload` and says its author applied `attested`.
    #[must_use]
    pub fn new(
        origin: Origin,
        refs: &BTreeSet<Cited>,
        claims: Claims,
        payload: Payload,
        attested: Attested,
    ) -> Self {
        Self {
            origin,
            parents: parents(refs),
            claims,
            payload,
            attested,
        }
    }

    /// Who made the block.
    #[must_use]
    pub const fn author(&self) -> NodeId {
        self.origin.author
    }

    /// The epoch of the committee it was made in.
    #[must_use]
    pub const fn epoch(&self) -> Epoch {
        self.origin.epoch
    }

    /// Its round.
    #[must_use]
    pub const fn round(&self) -> Round {
        self.origin.round
    }

    /// When its author says it made it.
    #[must_use]
    pub const fn proposed_at(&self) -> Time {
        self.origin.proposed_at
    }

    /// The commands it carries.
    #[must_use]
    pub const fn payload(&self) -> Payload {
        self.payload
    }

    /// What its author says it has applied.
    #[must_use]
    pub const fn attested(&self) -> Attested {
        self.attested
    }

    /// The block's name: the hash of this header.
    #[must_use]
    pub fn id(&self) -> BlockId {
        let mut hasher = blake3::Hasher::new_derive_key(ID_CONTEXT);
        let _header = hasher.update(&self.encode());
        BlockId::new(*hasher.finalize().as_bytes())
    }

    /// The header's [`HEADER_LEN`] bytes: the author, epoch, round and
    /// time, `u64` each; the hash of the references; for each rank a
    /// claim's tag and the block it names, or zeros; the payload's tag,
    /// its length, `u32`, and its hash; the latest and the pinned ledger
    /// applied, a height, `u64`, and a root each.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(HEADER_LEN);
        out.extend_from_slice(&self.origin.author.get().to_le_bytes());
        out.extend_from_slice(&self.origin.epoch.get().to_le_bytes());
        out.extend_from_slice(&self.origin.round.get().to_le_bytes());
        out.extend_from_slice(&self.origin.proposed_at.get().to_le_bytes());
        out.extend_from_slice(self.parents.as_bytes());
        self.claims.encode(&mut out);
        self.payload.encode(&mut out);
        self.attested.latest.encode(&mut out);
        self.attested.pinned.encode(&mut out);
        out
    }

    /// Reads a header written by [`BlockHeader::encode`].
    ///
    /// # Errors
    ///
    /// When the bytes end early, or are not the one encoding of a header:
    /// a tag names nothing, or bytes a value leaves unused are not zero.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            origin: Origin {
                author: NodeId::new(reader.read()?),
                epoch: Epoch::new(reader.read()?),
                round: Round::new(reader.read()?),
                proposed_at: Time::new(reader.read()?),
            },
            parents: Digest::new(reader.read()?),
            claims: Claims::decode(reader)?,
            payload: Payload::decode(reader)?,
            attested: Attested {
                latest: Applied::decode(reader)?,
                pinned: Applied::decode(reader)?,
            },
        })
    }

    /// What the rules read of the block, which refers to `refs`.
    fn rules(&self, refs: &BTreeSet<Cited>) -> Header {
        let bare = Header::new(
            self.origin.author,
            self.origin.round,
            refs.iter().copied(),
            self.claims.iter(),
        );
        match self.payload {
            Payload::Empty => bare,
            Payload::Inline(carried) | Payload::External(carried) => bare.carrying(carried.size()),
        }
    }

    /// Checks that its author, a member of `committee`, signed it in
    /// `domain` with `signature`.
    ///
    /// # Errors
    ///
    /// When the author is no member, or the signature is not its.
    pub fn check(
        &self,
        committee: &Committee,
        domain: Domain,
        signature: &Signature,
    ) -> Result<(), Rejection> {
        committee.check(self.author(), &self.signed(domain), signature)
    }

    /// What its author signs in `domain`.
    fn signed(&self, domain: Domain) -> Vec<u8> {
        [domain.as_bytes().as_slice(), BLOCK, &self.encode()].concat()
    }
}

/// The hash of the blocks `refs`, each as it is written
/// ([`written`]), in the order of their rounds, then authors.
fn parents(refs: &BTreeSet<Cited>) -> Digest {
    let mut hasher = blake3::Hasher::new_derive_key(PARENTS_CONTEXT);
    for cited in refs {
        let _cited = hasher.update(&written(*cited));
    }
    Digest::new(*hasher.finalize().as_bytes())
}

/// How long a block referred to is written: its round and its author,
/// `u64` each, and its name.
const CITED_LEN: usize = 8 + 8 + HASH_LEN;

/// `cited` as a block that refers to it writes it: its round and its
/// author, little-endian, then its name.
fn written(cited: Cited) -> Vec<u8> {
    let mut out = Vec::with_capacity(CITED_LEN);
    out.extend_from_slice(&cited.round().get().to_le_bytes());
    out.extend_from_slice(&cited.author().get().to_le_bytes());
    out.extend_from_slice(cited.id().as_bytes());
    out
}

/// Reads a block referred to, as [`written`] has it.
fn read_cited(reader: &mut Reader<'_>) -> Result<Cited, DecodeError> {
    let round = Round::new(reader.read()?);
    let author = NodeId::new(reader.read()?);
    Ok(Cited::new(round, author, BlockId::new(reader.read()?)))
}

/// Why a block is not what its header and its author's key make it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Unsound {
    /// Its author is no member, or did not sign it.
    #[error(transparent)]
    Unsigned(#[from] Rejection),
    /// The blocks it refers to are not those its header names.
    #[error("the blocks it refers to are not those its header names")]
    OtherParents,
    /// The commands with it are not the header's: others, or none where
    /// the header's travel apart, which no block does yet.
    #[error("the commands are not the ones the header names")]
    OtherCommands,
}

/// What the consensus reads of a block: its header, and the blocks it
/// refers to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Vertex {
    header: BlockHeader,
    refs: BTreeSet<Cited>,
}

impl Vertex {
    /// The block's header.
    #[must_use]
    pub const fn header(&self) -> &BlockHeader {
        &self.header
    }

    /// The blocks it refers to, each with its round and author.
    #[must_use]
    pub const fn cited(&self) -> &BTreeSet<Cited> {
        &self.refs
    }
}

/// What the consensus reads of a block, with its author's signature of the
/// header.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Signed {
    vertex: Vertex,
    signature: Signature,
}

impl Signed {
    /// Checks that its author, a member of `committee`, signed the header in
    /// `domain`, and that the header names the blocks it refers to.
    fn check(&self, committee: &Committee, domain: Domain) -> Result<(), Unsound> {
        let Vertex { header, refs } = &self.vertex;
        if parents(refs) != header.parents {
            return Err(Unsound::OtherParents);
        }
        Ok(header.check(committee, domain, &self.signature)?)
    }

    /// Writes the header, the signature, the count of the blocks referred
    /// to, `u32`, and each in order, its round and its author, `u64`
    /// each, before its name.
    fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        out.write_all(&self.vertex.header.encode())?;
        put_signature(out, &self.signature)?;
        put_count(out, self.vertex.refs.len())?;
        self.vertex
            .refs
            .iter()
            .try_for_each(|cited| out.write_all(&written(*cited)))
    }

    /// Reads what [`Signed::encode`] wrote.
    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let header = BlockHeader::decode(reader)?;
        let signature = read_signature(reader)?;
        let count = read_count(reader)?;
        let mut refs = BTreeSet::new();
        let mut last = None;
        for _ in 0..count {
            let cited = read_cited(reader)?;
            if last.is_some_and(|last| last >= cited) {
                return Err(DecodeError::Invalid);
            }
            last = Some(cited);
            let _new = refs.insert(cited);
        }
        let vertex = Vertex { header, refs };
        Ok(Self { vertex, signature })
    }
}

/// A block: its header, its author's signature of it, the blocks it
/// refers to, and the commands it carries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Block {
    signed: Signed,
    batch: Batch,
}

impl Block {
    /// The block of `header`, which refers to `refs`, signed in `domain`
    /// with `key`, its author's. It carries no commands.
    #[must_use]
    pub fn sign(
        key: &SigningKey,
        domain: Domain,
        header: BlockHeader,
        refs: BTreeSet<Cited>,
    ) -> Self {
        let signature = key.sign(&header.signed(domain));
        let vertex = Vertex { header, refs };
        Self {
            signed: Signed { vertex, signature },
            batch: Batch::EMPTY,
        }
    }

    /// The block with `batch`, the commands its header names.
    #[must_use]
    pub fn carrying(mut self, batch: Batch) -> Self {
        self.batch = batch;
        self
    }

    /// What the consensus reads of it.
    #[must_use]
    pub const fn vertex(&self) -> &Vertex {
        &self.signed.vertex
    }

    /// Its header.
    #[must_use]
    pub const fn header(&self) -> &BlockHeader {
        &self.signed.vertex.header
    }

    /// Its author's signature.
    #[must_use]
    pub const fn signature(&self) -> &Signature {
        &self.signed.signature
    }

    /// The blocks it refers to, each with its round and author.
    #[must_use]
    pub const fn cited(&self) -> &BTreeSet<Cited> {
        &self.signed.vertex.refs
    }

    /// The commands it carries.
    #[must_use]
    pub const fn batch(&self) -> &Batch {
        &self.batch
    }

    /// Checks that its author, a member of `committee`, signed its header
    /// in `domain`, and that the header names the blocks it refers to and
    /// the commands it carries, or commands that travel apart: then its
    /// name, and what the rules read of it.
    ///
    /// # Errors
    ///
    /// When the author is no member, the signature is not its, or the
    /// blocks referred to or the commands are others than the header's.
    pub fn verify(
        &self,
        committee: &Committee,
        domain: Domain,
    ) -> Result<(BlockId, Header), Unsound> {
        let payload = self.header().payload();
        // Commands that travel apart are not here to check: a member
        // checks them against the header when they come.
        let whole = match payload {
            Payload::External(named) => self.batch == Batch::EMPTY && Parcel::fits(named.size()),
            Payload::Empty | Payload::Inline(_) => self.batch.payload() == payload,
        };
        if !whole {
            return Err(Unsound::OtherCommands);
        }
        self.signed.check(committee, domain)?;
        Ok((self.header().id(), self.rules()))
    }

    /// What the rules read of it.
    pub(crate) fn rules(&self) -> Header {
        self.signed.vertex.header.rules(&self.signed.vertex.refs)
    }

    /// Writes the header, the signature, the count of the blocks referred
    /// to, `u32`, and each in order, its round and its author, `u64`
    /// each, before its name, then the commands ([`Batch::encode`]).
    ///
    /// # Errors
    ///
    /// When `out` fails.
    pub fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        self.signed.encode(out)?;
        self.batch.encode(out)
    }

    /// Reads a block written by [`Block::encode`].
    ///
    /// # Errors
    ///
    /// When the bytes end early, the header, the signature or the
    /// commands are none, or the blocks referred to are not in order,
    /// each once.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let signed = Signed::decode(reader)?;
        let batch = Batch::decode(reader)?;
        Ok(Self { signed, batch })
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeSet, VecDeque};

    use oleaph_codec::{DecodeError, Reader};
    use oleaph_consensus::NodeId;
    use oleaph_crypto::merkle::Digest;
    use oleaph_crypto::{Algorithm, SigningKey};
    use proptest::prelude::*;

    use super::{Applied, Attested, Block, BlockHeader, Claims, HEADER_LEN, Origin, Unsound};
    use super::{Batch, Carried, Command, Lean, Parcel, Payload};
    use crate::committee::{Committee, Domain};
    use crate::fixture::{DOMAIN, committee, key};
    use crate::header::{BlockId, Cited, Claim, Round};
    use crate::rejection::Rejection;
    use crate::view::{Epoch, Height, Rank, Time};

    /// The blocks of `names`, each of the round and the author of its
    /// name.
    fn refs(names: &[u8]) -> BTreeSet<Cited> {
        let cited = |name: &u8| {
            let (round, author) = (Round::new((*name).into()), NodeId::new((*name).into()));
            Cited::new(round, author, BlockId::new([*name; 32]))
        };
        names.iter().map(cited).collect()
    }

    fn header(author: u64, refs: &BTreeSet<Cited>) -> BlockHeader {
        BlockHeader::new(
            Origin::new(
                NodeId::new(author),
                Epoch::new(2),
                Round::new(5),
                Time::new(1_000),
            ),
            refs,
            Claims::new([(Rank::TOP, Claim::Commit(BlockId::new([7; 32])))]),
            batch(8).payload(),
            Attested::new(
                Applied::new(Height::new(11), Digest::new([3; 32])),
                Applied::new(Height::new(10), Digest::new([4; 32])),
            ),
        )
    }

    /// Two commands, the first of `first` only.
    fn batch(first: u8) -> Batch {
        let commands = [vec![first; 60], Vec::new()];
        let mut waiting: VecDeque<Command> = commands
            .into_iter()
            .filter_map(|bytes| Command::new(bytes).ok())
            .collect();
        Batch::fill(&mut waiting)
    }

    /// How many bytes `batch` is written in.
    fn lengthened(batch: &Batch) -> usize {
        let mut bytes = Vec::new();
        batch.encode(&mut bytes).unwrap();
        bytes.len()
    }

    fn decoded(bytes: &[u8]) -> Result<BlockHeader, DecodeError> {
        let mut reader = Reader::new(bytes);
        let header = BlockHeader::decode(&mut reader)?;
        reader.finish()?;
        Ok(header)
    }

    #[test]
    fn a_header_is_always_as_long() {
        let full = header(1, &refs(&[1, 2, 3]));
        assert_eq!(full.encode().len(), HEADER_LEN, "with all it may hold");
        let bare = BlockHeader::new(
            Origin::new(NodeId::new(1), Epoch::FIRST, Round::new(1), Time::ZERO),
            &BTreeSet::new(),
            Claims::NONE,
            Payload::Empty,
            Attested::new(
                Applied::new(Height::ZERO, Digest::new([0; 32])),
                Applied::new(Height::ZERO, Digest::new([0; 32])),
            ),
        );
        assert_eq!(bare.encode().len(), HEADER_LEN, "with nothing");
        assert_eq!(HEADER_LEN, 379, "the length the format names");
        assert_eq!(decoded(&bare.encode()), Ok(bare), "bare");
        assert_eq!(decoded(&full.encode()), Ok(full), "full");
    }

    #[test]
    fn a_header_reads_what_it_was_made_of() {
        let refs = refs(&[1, 2]);
        let header = header(3, &refs);
        assert_eq!(header.author(), NodeId::new(3), "author");
        assert_eq!(header.epoch(), Epoch::new(2), "epoch");
        assert_eq!(header.round(), Round::new(5), "round");
        assert_eq!(header.proposed_at(), Time::new(1_000), "time");
        let claims: Vec<_> = header.claims.iter().collect();
        assert_eq!(
            claims,
            [(Rank::TOP, Claim::Commit(BlockId::new([7; 32])))],
            "claims"
        );
        assert_eq!(header.payload(), batch(8).payload(), "payload");
        let Payload::Inline(carried) = header.payload() else {
            panic!("the payload is inline");
        };
        assert_eq!(carried.size(), 68, "two commands, a length before each");
        let latest = header.attested().latest();
        assert_eq!(
            (latest.height(), latest.root()),
            (Height::new(11), Digest::new([3; 32])),
            "latest"
        );
        assert_eq!(header.attested().pinned.height(), Height::new(10), "pinned");
        assert_ne!(
            header.parents,
            super::parents(&self::refs(&[1])),
            "other references, another hash"
        );
        assert_ne!(
            header.id(),
            self::header(4, &refs).id(),
            "another author, another name"
        );
    }

    /// Where a header's bytes hold what: the claims after the four
    /// numbers and the hash of the references, then the payload.
    const CLAIMS_AT: usize = 8 * 4 + 32;
    const PAYLOAD_AT: usize = CLAIMS_AT + 6 * 33;

    #[test]
    fn bytes_that_are_not_the_one_encoding_are_no_header() {
        let bytes = header(1, &refs(&[1])).encode();
        let with = |at: usize, byte: u8| {
            let mut bytes = bytes.clone();
            bytes[at] = byte;
            decoded(&bytes)
        };
        assert_eq!(
            with(CLAIMS_AT, 3),
            Err(DecodeError::Tag(3)),
            "no such claim"
        );
        assert_eq!(
            with(CLAIMS_AT + 33 + 1, 1),
            Err(DecodeError::Invalid),
            "no claim, but a block named"
        );
        assert_eq!(
            with(CLAIMS_AT, 2),
            Err(DecodeError::Invalid),
            "a skip that names a block"
        );
        assert_eq!(
            with(PAYLOAD_AT, 9),
            Err(DecodeError::Tag(9)),
            "no such payload"
        );
        assert_eq!(
            with(PAYLOAD_AT, 0),
            Err(DecodeError::Invalid),
            "an empty payload with a length"
        );
        assert_eq!(
            decoded(&bytes[..HEADER_LEN - 1]),
            Err(DecodeError::Truncated),
            "one byte short"
        );
        let mut long = bytes.clone();
        long.push(0);
        assert_eq!(decoded(&long), Err(DecodeError::Trailing), "one byte long");
        assert!(with(PAYLOAD_AT, 2).is_ok(), "an external payload");
        let emptied = |len: u32, digest: [u8; 32]| {
            let refs = refs(&[1]);
            let mut header = header(1, &refs);
            header.payload = Payload::Inline(Carried::new(len, Digest::new(digest)));
            let mut tagged = header.encode();
            tagged[PAYLOAD_AT] = 0;
            decoded(&tagged)
        };
        assert_eq!(
            emptied(0, [8; 32]),
            Err(DecodeError::Invalid),
            "an empty payload with a hash"
        );
        assert_eq!(
            emptied(5, [0; 32]),
            Err(DecodeError::Invalid),
            "an empty payload with a length and no hash"
        );
        assert!(emptied(0, [0; 32]).is_ok(), "an empty payload");
    }

    #[test]
    fn claims_keep_one_of_each_rank() {
        let second = Rank::new(1).unwrap();
        let claims = Claims::new([
            (second, Claim::Skip),
            (Rank::TOP, Claim::Skip),
            (Rank::TOP, Claim::Commit(BlockId::new([1; 32]))),
        ]);
        let held: Vec<_> = claims.iter().collect();
        assert_eq!(
            held,
            [
                (Rank::TOP, Claim::Commit(BlockId::new([1; 32]))),
                (second, Claim::Skip)
            ],
            "the last of a rank, in the ranks' order"
        );
        assert_eq!(Claims::NONE.iter().count(), 0, "none");
        assert_eq!(Claims::default(), Claims::NONE, "none by default");
    }

    fn block(author: u64, names: &[u8]) -> Block {
        let refs = refs(names);
        Block::sign(&key(author), DOMAIN, header(author, &refs), refs).carrying(batch(8))
    }

    fn rewritten(block: &Block) -> Result<Block, DecodeError> {
        let mut bytes = Vec::new();
        block.encode(&mut bytes).map_err(|_| DecodeError::Invalid)?;
        let mut reader = Reader::new(&bytes);
        let read = Block::decode(&mut reader)?;
        reader.finish()?;
        Ok(read)
    }

    #[test]
    fn a_block_without_its_commands_is_still_its_authors() {
        let good = block(2, &[1, 2, 3]);
        assert_eq!(Lean::of(&good).check(&committee(), DOMAIN), Ok(()));
        let others = Block::sign(
            &key(3),
            DOMAIN,
            header(2, good.cited()),
            good.cited().clone(),
        );
        let checked = Lean::of(&others).check(&committee(), DOMAIN);
        assert!(checked.is_err(), "another signed it");
    }

    #[test]
    fn a_signed_block_is_its_authors() {
        let block = block(2, &[1, 2, 3]);
        let (id, rules) = block.verify(&committee(), DOMAIN).unwrap();
        assert_eq!(id, block.header().id(), "its name is its header's");
        assert_eq!(rules.author(), NodeId::new(2), "author");
        assert_eq!(rules.round(), Round::new(5), "round");
        assert_eq!(
            &rules.cited().collect::<BTreeSet<_>>(),
            block.cited(),
            "references"
        );
        assert_eq!(
            rules.claim(Rank::TOP),
            Some(Claim::Commit(BlockId::new([7; 32]))),
            "claims"
        );
        let named = match block.header().payload() {
            Payload::Inline(named) => Some(named.size()),
            Payload::Empty | Payload::External(_) => None,
        };
        assert!(named.is_some(), "it carries commands");
        assert_eq!(rules.load(), named, "the bytes it carries");
        let mut bare = header(2, block.cited());
        bare.payload = Payload::Empty;
        let bare = Block::sign(&key(2), DOMAIN, bare, block.cited().clone());
        let (_, light) = bare.verify(&committee(), DOMAIN).unwrap();
        assert_eq!(light.load(), None, "no commands");
        assert_eq!(rewritten(&block).as_ref(), Ok(&block), "round trip");
        assert_eq!(
            block.verify(&committee(), Domain::new([9; 32])),
            Err(Unsound::Unsigned(Rejection::Forged(NodeId::new(2)))),
            "another domain"
        );
    }

    #[test]
    fn a_block_that_is_not_its_headers_is_unsound() {
        let refs = refs(&[1, 2]);
        let others = self::refs(&[1, 3]);
        let swapped = Block::sign(&key(2), DOMAIN, header(2, &refs), others).carrying(batch(8));
        assert_eq!(
            swapped.verify(&committee(), DOMAIN),
            Err(Unsound::OtherParents),
            "other references than the header's"
        );
        let forged =
            Block::sign(&key(3), DOMAIN, header(2, &refs), refs.clone()).carrying(batch(8));
        assert_eq!(
            forged.verify(&committee(), DOMAIN),
            Err(Unsound::Unsigned(Rejection::Forged(NodeId::new(2)))),
            "another member's key"
        );
        let stranger =
            Block::sign(&key(9), DOMAIN, header(9, &refs), refs.clone()).carrying(batch(8));
        assert_eq!(
            stranger.verify(&committee(), DOMAIN),
            Err(Unsound::Unsigned(Rejection::Stranger(NodeId::new(9)))),
            "no member"
        );
        let bare = Block::sign(&key(2), DOMAIN, header(2, &refs), refs.clone());
        assert_eq!(
            bare.verify(&committee(), DOMAIN),
            Err(Unsound::OtherCommands),
            "without the commands the header names"
        );
        assert_eq!(
            bare.carrying(batch(9)).verify(&committee(), DOMAIN),
            Err(Unsound::OtherCommands),
            "other commands than the header's"
        );
        let Payload::Inline(carried) = batch(8).payload() else {
            panic!("a batch with commands is carried");
        };
        let mut apart = header(2, &refs);
        apart.payload = Payload::External(carried);
        for batch in [Batch::EMPTY, batch(8)] {
            let block = Block::sign(&key(2), DOMAIN, apart, refs.clone()).carrying(batch);
            assert_eq!(
                block.verify(&committee(), DOMAIN),
                Err(Unsound::OtherCommands),
                "commands that travel apart, too few to"
            );
        }
        let parcel = Parcel::new(&vec![3; Command::LIMIT + 1]).unwrap();
        apart.payload = parcel.payload();
        let named = Block::sign(&key(2), DOMAIN, apart, refs);
        let (_, rules) = named.verify(&committee(), DOMAIN).unwrap();
        assert_eq!(rules.load(), Some(parcel.named().size()));
        assert_eq!(rewritten(&named).as_ref(), Ok(&named), "round trip");
        assert_eq!(
            named.carrying(batch(8)).verify(&committee(), DOMAIN),
            Err(Unsound::OtherCommands),
            "commands that travel apart, and others with the block"
        );
    }

    #[test]
    fn references_are_written_in_order_each_once() {
        let block = block(1, &[1, 2]);
        let mut bytes = Vec::new();
        block.encode(&mut bytes).unwrap();
        let carried = lengthened(&batch(8));
        let names = bytes.len() - carried - 2 * super::CITED_LEN;
        let read = |written: &[u8]| Block::decode(&mut Reader::new(written));
        let mut twice = bytes.clone();
        twice.copy_within(names..names + super::CITED_LEN, names + super::CITED_LEN);
        assert_eq!(read(&twice), Err(DecodeError::Invalid), "one block twice");
        let mut unordered = bytes.clone();
        unordered[names] = 5;
        assert_eq!(read(&unordered), Err(DecodeError::Invalid), "out of order");
        assert_eq!(
            read(&bytes[..bytes.len() - 1]),
            Err(DecodeError::Truncated),
            "cut short"
        );
        assert_eq!(
            block.signature(),
            read(&bytes).unwrap().signature(),
            "signature"
        );
    }

    /// A block signed with ML-DSA-65, the algorithm the members of a
    /// committee sign their blocks with.
    #[test]
    fn a_block_is_signed_with_ml_dsa_65() {
        let key = SigningKey::from_seed(Algorithm::MlDsa65, [5; 32]);
        let members = [(NodeId::new(1), key.verifying_key())].into();
        let committee = Committee::new(members).unwrap();
        let refs = refs(&[1]);
        let block = Block::sign(&key, DOMAIN, header(1, &refs), refs).carrying(batch(8));
        assert_eq!(
            block.signature().algorithm(),
            Algorithm::MlDsa65,
            "algorithm"
        );
        assert!(block.verify(&committee, DOMAIN).is_ok(), "verifies");
        assert_eq!(rewritten(&block).as_ref(), Ok(&block), "round trip");
    }

    fn claim() -> impl Strategy<Value = Option<Claim>> {
        prop_oneof![
            Just(None),
            Just(Some(Claim::Skip)),
            any::<[u8; 32]>().prop_map(|block| Some(Claim::Commit(BlockId::new(block)))),
        ]
    }

    fn payload() -> impl Strategy<Value = Payload> {
        let carried = || {
            (any::<u32>(), any::<[u8; 32]>()).prop_map(|(len, d)| Carried::new(len, Digest::new(d)))
        };
        prop_oneof![
            Just(Payload::Empty),
            carried().prop_map(Payload::Inline),
            carried().prop_map(Payload::External),
        ]
    }

    fn applied() -> impl Strategy<Value = Applied> {
        (any::<u64>(), any::<[u8; 32]>())
            .prop_map(|(height, root)| Applied::new(Height::new(height), Digest::new(root)))
    }

    fn any_header() -> impl Strategy<Value = BlockHeader> {
        (
            any::<[u64; 4]>(),
            any::<[u8; 32]>(),
            proptest::array::uniform6(claim()),
            payload(),
            (applied(), applied()),
        )
            .prop_map(
                |([author, epoch, round, time], parents, claims, payload, applied)| BlockHeader {
                    origin: Origin::new(
                        NodeId::new(author),
                        Epoch::new(epoch),
                        Round::new(round),
                        Time::new(time),
                    ),
                    parents: Digest::new(parents),
                    claims: Claims(claims),
                    payload,
                    attested: Attested::new(applied.0, applied.1),
                },
            )
    }

    proptest! {
        #[test]
        fn a_header_survives_its_encoding(header in any_header()) {
            let bytes = header.encode();
            prop_assert_eq!(bytes.len(), HEADER_LEN);
            prop_assert_eq!(decoded(&bytes), Ok(header));
        }

        #[test]
        fn bytes_read_as_a_header_are_its_encoding(
            bytes in proptest::collection::vec(any::<u8>(), HEADER_LEN),
            tags in proptest::array::uniform7(0_u8..3),
        ) {
            // Random tags seldom name anything: set them, and leave the
            // rest to chance.
            let mut bytes = bytes;
            for (claim, tag) in bytes[CLAIMS_AT..PAYLOAD_AT].chunks_mut(33).zip(tags) {
                claim[0] = tag;
            }
            bytes[PAYLOAD_AT] = tags[6];
            if let Ok(header) = decoded(&bytes) {
                prop_assert_eq!(header.encode(), bytes);
            }
        }
    }
}

#[cfg(kani)]
mod proofs {
    use oleaph_codec::Reader;

    use super::Payload;
    use super::{BlockHeader, HASH_LEN, HEADER_LEN, put_claim, read_claim};

    /// Reading a header never panics, whatever the bytes and however
    /// many, and one read took a header's bytes.
    #[kani::proof]
    #[kani::unwind(34)]
    fn header_decode_is_total() {
        let buf: [u8; HEADER_LEN + 1] = kani::any();
        let len: usize = kani::any_where(|len| *len <= buf.len());
        let mut reader = Reader::new(&buf[..len]);
        if BlockHeader::decode(&mut reader).is_ok() {
            assert!(len >= HEADER_LEN, "a header's bytes at least");
        }
    }

    /// Bytes read as a claim are the claim's encoding: no two byte
    /// strings are one claim. With the payload's, and the other fields
    /// being numbers and hashes as they are, no two are one header.
    #[kani::proof]
    #[kani::unwind(34)]
    fn a_claim_has_one_encoding() {
        let buf: [u8; 1 + HASH_LEN] = kani::any();
        if let Ok(claim) = read_claim(&mut Reader::new(&buf)) {
            let mut out = Vec::new();
            put_claim(&mut out, claim);
            assert!(out.len() == buf.len(), "as long");
            assert!(out.iter().zip(&buf).all(|(a, b)| a == b), "the bytes read");
        }
    }

    /// Bytes read as a payload are the payload's encoding.
    #[kani::proof]
    #[kani::unwind(38)]
    fn a_payload_has_one_encoding() {
        let buf: [u8; 1 + 4 + HASH_LEN] = kani::any();
        if let Ok(payload) = Payload::decode(&mut Reader::new(&buf)) {
            let mut out = Vec::new();
            payload.encode(&mut out);
            assert!(out.len() == buf.len(), "as long");
            assert!(out.iter().zip(&buf).all(|(a, b)| a == b), "the bytes read");
        }
    }
}
