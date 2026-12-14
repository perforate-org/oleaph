//! Votes for blocks, and the certificates a quorum of them makes.
//!
//! A member signs its votes and proposals with a leaf of a
//! Leighton–Micali key ([`lms`]) when it can, and with its identity key
//! otherwise.
//!
//! An LMS key rests on hashing alone and signs in tens of microseconds,
//! but each of its leaves may sign one message, ever. A member signs at
//! most one proposal in a view, one notarization share for each rank and
//! one finalization share, and it makes each durable before it sends it:
//! [`Safety`](crate::Safety) records them. So the leaf is fixed by the
//! view and the [`Deed`]: leaf `8 (view - since) + step` of the key the member started
//! using in view `since`. A member that signed twice in a view under one
//! leaf, which lets anyone forge more under that leaf, said two things in
//! that view, which a committee tolerates of `f` members; and the forger
//! can say no more than that member could in that view.
//!
//! A member makes its key known with an [`Introduction`]: the key's root
//! and the view it starts in, signed with its identity key, which it hands
//! to the proposers as it hands them commands, so that a block holds it.
//! Introductions speak for themselves, so a replica learns them from any
//! block it holds, and the decided ones stay in the
//! [`Annals`](crate::Annals), which checkpoints carry. A member signs
//! with a leaf only once a block it decided holds its introduction: every
//! block it votes for after that descends from that block, so whoever
//! checks the vote holds the introduction too. Until then, at the start of
//! an epoch, after a key runs out of leaves, and after a member lost its
//! state and with it its key, it signs with its identity key, as every
//! member did before LMS.
//!
//! Checkpoint shares, attestations and endorsements are signed with the
//! identity key alone: they are bound to no view.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::io::{self, Write};

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_consensus::{NodeId, Tolerance};
use oleaph_crypto::lms::{self, Leaf};
use oleaph_crypto::{Signature, SigningKey};

use crate::committee::{Committee, Domain};
use crate::rejection::Rejection;
use crate::view::{Rank, View};
use crate::wire::{
    put_count, put_node, put_signature, put_view, read_count, read_node, read_signature, read_view,
};

/// What a vote's signature is over, after the domain.
const VOTE: &[u8] = b"oleaph-bft vote";
/// What a proposal's signature is over, after the domain.
const PROPOSAL: &[u8] = b"oleaph-bft proposal";

/// Names a block: the BLAKE3 hash of its view, its certificate's view and
/// block, and its commands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct BlockId([u8; 32]);

impl BlockId {
    /// The genesis block, which every chain starts from and nobody
    /// proposes.
    pub const GENESIS: Self = Self([0; 32]);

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

    pub(crate) fn encode(self, out: &mut dyn Write) -> io::Result<()> {
        out.write_all(&self.0)
    }

    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self(reader.read()?))
    }
}

impl fmt::Display for BlockId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for byte in self.0.iter().take(4) {
            write!(f, "{byte:02x}")?;
        }
        Ok(())
    }
}

/// The bytes a vote for `block` in `view` signs.
fn statement(domain: Domain, view: View, (stage, mark): (Stage, Mark), block: BlockId) -> Vec<u8> {
    [
        domain.as_bytes().as_slice(),
        VOTE,
        &view.get().to_le_bytes(),
        &stage.bytes(),
        &[mark.byte()],
        block.as_bytes(),
    ]
    .concat()
}

/// Whether a notarization share is its voter's fast vote too: the first
/// share it casts in its view, which the voter marks so as it signs it.
///
/// An honest member casts one fast vote in a view, so it costs no leaf of
/// its own. `n - p` fast votes for a block of the top rank finalize it in
/// one round trip; more than `f + p` for a block and those below the top
/// unlock it, which a replica needs to leave its view on it (see
/// [`Certificate::unlocked`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum Mark {
    /// A share, and no more: every finalization share, and every
    /// notarization share after a voter's first in its view.
    Plain,
    /// A voter's first notarization share in its view, its fast vote.
    Fast,
}

/// Tags of [`Mark`]'s encoding.
const PLAIN: u8 = 0;
const FAST: u8 = 1;

impl Mark {
    const fn byte(self) -> u8 {
        match self {
            Self::Plain => PLAIN,
            Self::Fast => FAST,
        }
    }

    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.read::<u8>()? {
            PLAIN => Ok(Self::Plain),
            FAST => Ok(Self::Fast),
            other => Err(DecodeError::Tag(other)),
        }
    }
}

/// What a vote is for: that a block of its rank is fit to be finalized
/// (notarization), or that it is the only block of its view its voter
/// notarized (finalization).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum Stage {
    /// A notarization share for a block of this rank. An honest member
    /// casts one for each rank of a view at most.
    Notarize(Rank),
    /// A finalization share. An honest member casts one in a view at
    /// most, and only when it notarized no other block of the view.
    Finalize,
}

/// Tags of [`Stage`]'s encoding.
const NOTARIZE: u8 = 0;
const FINALIZE: u8 = 1;

impl Stage {
    /// The deed a member signs with when it casts a vote of this stage.
    #[must_use]
    pub const fn deed(self) -> Deed {
        match self {
            Self::Notarize(rank) => Deed::Notarize(rank),
            Self::Finalize => Deed::Finalize,
        }
    }

    /// Its encoding: a tag, then the rank or zero.
    const fn bytes(self) -> [u8; 2] {
        match self {
            Self::Notarize(rank) => [NOTARIZE, rank.get()],
            Self::Finalize => [FINALIZE, 0],
        }
    }

    fn encode(self, out: &mut dyn Write) -> io::Result<()> {
        out.write_all(&self.bytes())
    }

    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let tag = reader.read::<u8>()?;
        let rank = reader.read::<u8>()?;
        match (tag, rank) {
            (NOTARIZE, rank) => Rank::new(rank)
                .map(Self::Notarize)
                .ok_or(DecodeError::Invalid),
            (FINALIZE, 0) => Ok(Self::Finalize),
            (FINALIZE, _) => Err(DecodeError::Invalid),
            (other, _) => Err(DecodeError::Tag(other)),
        }
    }
}

/// A member's vote for a block in a view, of a [`Stage`]. An honest
/// member casts each stage of a view once at most.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Vote {
    view: View,
    stage: Stage,
    mark: Mark,
    block: BlockId,
    voter: NodeId,
    ballot: Ballot,
}

impl Vote {
    /// `voter`'s vote of `stage` for `block` in `view`, marked `mark`,
    /// signed by `key`. A finalization share is never marked fast.
    #[must_use]
    pub fn sign(
        key: &impl Sign,
        domain: Domain,
        voter: NodeId,
        (view, stage, mark): (View, Stage, Mark),
        block: BlockId,
    ) -> Self {
        let mark = if stage == Stage::Finalize {
            Mark::Plain
        } else {
            mark
        };
        Self {
            view,
            stage,
            mark,
            block,
            voter,
            ballot: key.ballot(
                view,
                stage.deed(),
                &statement(domain, view, (stage, mark), block),
            ),
        }
    }

    /// The view it is cast in.
    #[must_use]
    pub const fn view(&self) -> View {
        self.view
    }

    /// What it is for.
    #[must_use]
    pub const fn stage(&self) -> Stage {
        self.stage
    }

    /// Whether it is its voter's fast vote too.
    #[must_use]
    pub const fn mark(&self) -> Mark {
        self.mark
    }

    /// The block it is for.
    #[must_use]
    pub const fn block(&self) -> BlockId {
        self.block
    }

    /// Who cast it.
    #[must_use]
    pub const fn voter(&self) -> NodeId {
        self.voter
    }

    /// Checks that a member cast it.
    ///
    /// # Errors
    ///
    /// When the voter is not a member, or the signature is not theirs
    /// under a key `introductions` holds.
    pub fn verify(
        &self,
        committee: &Committee,
        introductions: &Introductions,
        domain: Domain,
    ) -> Result<(), Rejection> {
        let message = statement(domain, self.view, (self.stage, self.mark), self.block);
        self.ballot.check(
            committee,
            introductions,
            (self.voter, self.view, self.stage.deed()),
            &message,
        )
    }

    /// The voter's signature.
    #[must_use]
    pub const fn ballot(&self) -> &Ballot {
        &self.ballot
    }

    pub(crate) fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        put_view(out, self.view)?;
        self.stage.encode(out)?;
        out.write_all(&[self.mark.byte()])?;
        self.block.encode(out)?;
        put_node(out, self.voter)?;
        self.ballot.encode(out)
    }

    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let view = read_view(reader)?;
        let stage = Stage::decode(reader)?;
        let mark = Mark::decode(reader)?;
        if stage == Stage::Finalize && mark == Mark::Fast {
            return Err(DecodeError::Invalid);
        }
        Ok(Self {
            view,
            stage,
            mark,
            block: BlockId::decode(reader)?,
            voter: read_node(reader)?,
            ballot: Ballot::decode(reader)?,
        })
    }
}

/// Proof that a quorum cast votes of one stage for a block in a view: a
/// notarization, or a finalization.
///
/// A view may notarize more than one block, of different ranks. But any
/// two quorums share an honest member, and an honest member that casts a
/// finalization share notarized no other block of the view: so a view
/// that finalizes a block notarizes no other.
///
/// A notarization says which of its shares are fast votes, and may carry
/// the fast votes for other blocks of its view that, with its own, unlock
/// its block ([`Certificate::unlocked`]). One whose block is of the top
/// rank and that `n - p` fast votes make finalizes its block too, on the
/// fast path ([`Certificate::finalizes`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Certificate {
    view: View,
    stage: Stage,
    block: BlockId,
    signatures: BTreeMap<NodeId, Ballot>,
    /// The signers whose shares are marked fast.
    fast: BTreeSet<NodeId>,
    /// Fast votes for other blocks of the view.
    backing: Vec<Backing>,
}

/// A fast vote for a block of a view, which helps unlock another block of
/// it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Backing {
    /// A notarization share marked fast.
    Vote(Vote),
    /// The proposal of a block of the view's top rank, which counts as its
    /// proposer's fast vote: should the proposer propose two blocks there,
    /// it counts for both, so that the honest members' fast votes unlock
    /// one, or the view.
    Top(BlockId, Seal),
}

/// Tags of [`Backing`]'s encoding.
const BACKING_VOTE: u8 = 0;
const BACKING_TOP: u8 = 1;

impl Backing {
    /// The fast vote it is, by the block and rank it backs: a proposal
    /// counts only if `top`, the view's top proposer if known, made it.
    fn vote(&self, top: Option<NodeId>) -> Option<((BlockId, Rank), NodeId)> {
        match self {
            Self::Vote(vote) => match (vote.stage, vote.mark) {
                (Stage::Notarize(rank), Mark::Fast) => Some(((vote.block, rank), vote.voter)),
                (Stage::Notarize(_) | Stage::Finalize, Mark::Plain | Mark::Fast) => None,
            },
            Self::Top(block, seal) => {
                (Some(seal.proposer()) == top).then_some(((*block, Rank::TOP), seal.proposer()))
            }
        }
    }

    fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        match self {
            Self::Vote(vote) => {
                out.write_all(&[BACKING_VOTE])?;
                vote.encode(out)
            }
            Self::Top(block, seal) => {
                out.write_all(&[BACKING_TOP])?;
                block.encode(out)?;
                seal.encode(out)
            }
        }
    }

    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.read::<u8>()? {
            BACKING_VOTE => Ok(Self::Vote(Vote::decode(reader)?)),
            BACKING_TOP => Ok(Self::Top(BlockId::decode(reader)?, Seal::decode(reader)?)),
            other => Err(DecodeError::Tag(other)),
        }
    }
}

/// Who cast a fast vote for each block of a view, by the block and the
/// rank it is of.
///
/// It holds the shares and proposals a replica holds, which need not be
/// all. More fast votes only unlock more, so a replica that finds a block
/// unlocked with some finds it so with all.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Support(BTreeMap<(BlockId, Rank), BTreeSet<NodeId>>);

impl Support {
    /// Counts `voter`'s fast vote for `block` of `rank`.
    pub fn back(&mut self, (block, rank): (BlockId, Rank), voter: NodeId) {
        let _new = self.0.entry((block, rank)).or_default().insert(voter);
    }

    /// The voters for the blocks for which `counts` holds.
    fn voters(&self, counts: impl Fn(&(BlockId, Rank)) -> bool) -> BTreeSet<NodeId> {
        self.0
            .iter()
            .filter(|(key, _)| counts(key))
            .flat_map(|(_, voters)| voters.iter().copied())
            .collect()
    }

    /// Whether `block` of `rank` is unlocked: more than `f + p` cast a
    /// fast vote for it or a block below the top, or for the blocks but
    /// any one of the top rank.
    #[must_use]
    pub fn unlocks(&self, (block, rank): (BlockId, Rank), tolerance: Tolerance) -> bool {
        let need = tolerance.unlocking();
        let below =
            |(other, of): &(BlockId, Rank)| (*other == block && *of == rank) || *of > Rank::TOP;
        if self.voters(below).len() >= need {
            return true;
        }
        // A top block the replica holds no fast vote for counts like one
        // missing from the votes: excluding it leaves them all.
        let tops: Vec<&(BlockId, Rank)> =
            self.0.keys().filter(|(_, of)| *of == Rank::TOP).collect();
        if self.voters(|_| true).len() < need {
            return false;
        }
        tops.iter()
            .all(|top| self.voters(|key| key != *top).len() >= need)
    }
}

impl Certificate {
    /// The certificate for `block` in `view` of `stage` that
    /// `signatures`, each a vote's, make, none marked fast.
    #[must_use]
    pub const fn new(
        (view, stage): (View, Stage),
        block: BlockId,
        signatures: BTreeMap<NodeId, Ballot>,
    ) -> Self {
        Self {
            view,
            stage,
            block,
            signatures,
            fast: BTreeSet::new(),
            backing: Vec::new(),
        }
    }

    /// The same, with the shares of `fast` marked fast.
    #[must_use]
    pub fn marked(self, fast: BTreeSet<NodeId>) -> Self {
        Self { fast, ..self }
    }

    /// The same, with `backing` for other blocks of its view.
    #[must_use]
    pub fn backed(self, backing: Vec<Backing>) -> Self {
        Self { backing, ..self }
    }

    /// The view of its votes.
    #[must_use]
    pub const fn view(&self) -> View {
        self.view
    }

    /// The stage of its votes.
    #[must_use]
    pub const fn stage(&self) -> Stage {
        self.stage
    }

    /// The block its votes are for.
    #[must_use]
    pub const fn block(&self) -> BlockId {
        self.block
    }

    /// The signers whose shares are fast votes.
    #[must_use]
    pub const fn fast(&self) -> &BTreeSet<NodeId> {
        &self.fast
    }

    /// Whether it finalizes its block: a finalization, or a notarization
    /// of a block of the top rank that `n - p` fast votes make, the fast
    /// path.
    #[must_use]
    pub fn finalizes(&self, tolerance: Tolerance) -> bool {
        match self.stage {
            Stage::Finalize => true,
            Stage::Notarize(rank) => {
                rank == Rank::TOP && self.fast.len() >= tolerance.fast_quorum()
            }
        }
    }

    /// The fast votes it holds, its own and those of its backing, with the
    /// proposal of a block of the top rank counted only if `top` made it:
    /// `top` is the view's top proposer, if known.
    #[must_use]
    pub fn support(&self, top: Option<NodeId>) -> Support {
        let mut support = Support::default();
        if let Stage::Notarize(rank) = self.stage {
            for voter in &self.fast {
                support.back((self.block, rank), *voter);
            }
        }
        for (key, voter) in self.backing.iter().filter_map(|backing| backing.vote(top)) {
            support.back(key, voter);
        }
        support
    }

    /// Whether the fast votes it holds unlock its block, a notarization's:
    /// `top` is its view's top proposer, if known.
    #[must_use]
    pub fn unlocked(&self, tolerance: Tolerance, top: Option<NodeId>) -> bool {
        match self.stage {
            Stage::Notarize(rank) => self.support(top).unlocks((self.block, rank), tolerance),
            Stage::Finalize => false,
        }
    }

    pub(crate) fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        put_view(out, self.view)?;
        self.stage.encode(out)?;
        self.block.encode(out)?;
        put_count(out, self.signatures.len())?;
        self.signatures.iter().try_for_each(|(signer, ballot)| {
            put_node(out, *signer)?;
            let mark = if self.fast.contains(signer) {
                Mark::Fast
            } else {
                Mark::Plain
            };
            out.write_all(&[mark.byte()])?;
            ballot.encode(out)
        })?;
        put_count(out, self.backing.len())?;
        self.backing
            .iter()
            .try_for_each(|backing| backing.encode(out))
    }

    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let view = read_view(reader)?;
        let stage = Stage::decode(reader)?;
        let block = BlockId::decode(reader)?;
        let (signatures, fast) = read_signatures(reader)?;
        if stage == Stage::Finalize && !fast.is_empty() {
            return Err(DecodeError::Invalid);
        }
        let count = read_count(reader)?;
        let backing = (0..count)
            .map(|_| Backing::decode(reader))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Self::new((view, stage), block, signatures)
            .marked(fast)
            .backed(backing))
    }

    /// Each signer's ballot.
    #[cfg(test)]
    pub(crate) const fn ballots(&self) -> &BTreeMap<NodeId, Ballot> {
        &self.signatures
    }

    /// Checks that a quorum of members signed it, each share as it is
    /// marked, and that the fast votes of its backing are members'.
    ///
    /// # Errors
    ///
    /// When a signer is not a member, a signature is not its signer's, the
    /// signers are fewer than a quorum, a share marked fast is not a
    /// signer's, or a fast vote of its backing is of another view, not a
    /// notarization share marked fast, or not its voter's.
    pub fn verify(
        &self,
        committee: &Committee,
        introductions: &Introductions,
        domain: Domain,
    ) -> Result<(), Rejection> {
        let need = committee.quorum();
        let have = self.signatures.len();
        if have < need {
            return Err(Rejection::Short { have, need });
        }
        if !self
            .fast
            .is_subset(&self.signatures.keys().copied().collect())
        {
            return Err(Rejection::Unjustified(self.view));
        }
        self.signatures.iter().try_for_each(|(signer, ballot)| {
            let mark = if self.fast.contains(signer) {
                Mark::Fast
            } else {
                Mark::Plain
            };
            let message = statement(domain, self.view, (self.stage, mark), self.block);
            ballot.check(
                committee,
                introductions,
                (*signer, self.view, self.stage.deed()),
                &message,
            )
        })?;
        self.backing.iter().try_for_each(|backing| match backing {
            Backing::Vote(vote) => {
                if vote.view != self.view
                    || vote.mark != Mark::Fast
                    || vote.stage == Stage::Finalize
                {
                    return Err(Rejection::Unjustified(self.view));
                }
                vote.verify(committee, introductions, domain)
            }
            Backing::Top(block, seal) => {
                seal.check(committee, introductions, domain, (self.view, *block))
            }
        })
    }
}

/// What a block extends: the notarization of its parent.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Justify {
    /// The genesis block, notarized by definition.
    Genesis,
    /// A block a quorum notarized.
    Certified(Certificate),
}

impl Justify {
    /// The view of the certified block.
    #[must_use]
    pub const fn view(&self) -> View {
        match self {
            Self::Genesis => View::GENESIS,
            Self::Certified(certificate) => certificate.view,
        }
    }

    /// The certified block.
    #[must_use]
    pub const fn block(&self) -> BlockId {
        match self {
            Self::Genesis => BlockId::GENESIS,
            Self::Certified(certificate) => certificate.block,
        }
    }

    /// Checks the certificate, as [`Certificate::verify`] does, that it
    /// is a notarization, and that the fast votes it holds unlock its
    /// block, with `top` the top proposer of its view, if known. Genesis
    /// needs no signatures.
    ///
    /// # Errors
    ///
    /// As [`Certificate::verify`], when it is a finalization, and when it
    /// does not unlock its block.
    pub fn verify(
        &self,
        committee: &Committee,
        introductions: &Introductions,
        domain: Domain,
        top: Option<NodeId>,
    ) -> Result<(), Rejection> {
        match self {
            Self::Genesis => Ok(()),
            Self::Certified(certificate) => {
                if certificate.stage == Stage::Finalize {
                    return Err(Rejection::Unjustified(certificate.view));
                }
                certificate.verify(committee, introductions, domain)?;
                if certificate.unlocked(committee.tolerance(), top) {
                    Ok(())
                } else {
                    Err(Rejection::Locked(certificate.view))
                }
            }
        }
    }

    pub(crate) fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        match self {
            Self::Genesis => out.write_all(&[GENESIS]),
            Self::Certified(certificate) => {
                out.write_all(&[CERTIFIED])?;
                certificate.encode(out)
            }
        }
    }

    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.read::<u8>()? {
            GENESIS => Ok(Self::Genesis),
            CERTIFIED => Ok(Self::Certified(Certificate::decode(reader)?)),
            other => Err(DecodeError::Tag(other)),
        }
    }
}

const GENESIS: u8 = 0;
const CERTIFIED: u8 = 1;

/// Reads `count u32 | (node | mark | ballot)*`, in strictly increasing
/// node order, so that every set has one encoding: the ballots, and the
/// signers whose shares are marked fast.
fn read_signatures(
    reader: &mut Reader<'_>,
) -> Result<(BTreeMap<NodeId, Ballot>, BTreeSet<NodeId>), DecodeError> {
    let count = read_count(reader)?;
    let mut signatures = BTreeMap::new();
    let mut fast = BTreeSet::new();
    for _ in 0..count {
        let signer = read_node(reader)?;
        if signatures
            .last_key_value()
            .is_some_and(|(last, _)| *last >= signer)
        {
            return Err(DecodeError::Invalid);
        }
        if Mark::decode(reader)? == Mark::Fast {
            let _new = fast.insert(signer);
        }
        drop(signatures.insert(signer, Ballot::decode(reader)?));
    }
    Ok((signatures, fast))
}

/// What an introduction's signature is over, after the domain.
const INTRODUCTION: &[u8] = b"oleaph-bft introduction";

/// What a member signs in a view: each at most once.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum Deed {
    /// Its proposal, as one of the view's ranked proposers.
    Propose,
    /// Its notarization share for a block of this rank.
    Notarize(Rank),
    /// Its finalization share.
    Finalize,
}

impl Deed {
    /// The leaf a member signs this deed of `view` with, under the key it
    /// started using in view `since`: `8 (view - since) + step`, if the
    /// view is not before `since` and the leaf fits in a `u32`.
    #[must_use]
    pub fn leaf(self, since: View, view: View) -> Option<Leaf> {
        let index = view
            .get()
            .checked_sub(since.get())?
            .checked_mul(Self::PER_VIEW)?
            .checked_add(self.offset())?;
        u32::try_from(index).ok().map(Leaf::new)
    }

    /// How many leaves each view takes: its proposal, a notarization
    /// share for each of the [`Rank::COUNT`] ranks, and its finalization
    /// share.
    pub(crate) const PER_VIEW: u64 = 8;

    /// Its place among a view's leaves.
    fn offset(self) -> u64 {
        match self {
            Self::Propose => 0,
            Self::Notarize(rank) => u64::from(rank.get()).saturating_add(1),
            Self::Finalize => Self::PER_VIEW.saturating_sub(1),
        }
    }
}

/// The bytes an introduction of `root` from `since` by `node` signs.
fn introducing(domain: Domain, node: NodeId, since: View, root: &lms::Public) -> Vec<u8> {
    [
        domain.as_bytes().as_slice(),
        INTRODUCTION,
        &node.get().to_le_bytes(),
        &since.get().to_le_bytes(),
        &root.to_bytes(),
    ]
    .concat()
}

/// A member's word, under its identity key, that it signs with the LMS
/// key of `root` from view `since` on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Introduction {
    node: NodeId,
    since: View,
    root: lms::Public,
    signature: Signature,
}

impl Introduction {
    /// `node`'s introduction of `root` from `since`, signed with its
    /// identity key `key`.
    #[must_use]
    pub fn sign(
        key: &SigningKey,
        domain: Domain,
        node: NodeId,
        since: View,
        root: lms::Public,
    ) -> Self {
        let signature = key.sign(&introducing(domain, node, since, &root));
        Self {
            node,
            since,
            root,
            signature,
        }
    }

    /// Who introduces the key.
    #[must_use]
    pub const fn node(&self) -> NodeId {
        self.node
    }

    /// The first view the key signs in.
    #[must_use]
    pub const fn since(&self) -> View {
        self.since
    }

    /// Checks that a member of `committee` signed it in `domain`.
    ///
    /// # Errors
    ///
    /// When its signer is not a member, or did not sign it.
    pub fn verify(&self, committee: &Committee, domain: Domain) -> Result<(), Rejection> {
        let message = introducing(domain, self.node, self.since, &self.root);
        committee.check(self.node, &message, &self.signature)
    }

    /// Whether a leaf of its key signed `message` with `signature`.
    fn verifies(&self, leaf: Leaf, message: &[u8], signature: &[u8]) -> bool {
        self.root.verify(leaf, message, signature)
    }

    /// Whether it introduces the key of `root`.
    fn is_of(&self, root: &lms::Public) -> bool {
        self.root == *root
    }

    /// Whether it introduces the key `other` does.
    fn same_key(&self, other: &Self) -> bool {
        self.root == other.root
    }

    pub(crate) fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        put_node(out, self.node)?;
        put_view(out, self.since)?;
        out.write_all(&self.root.to_bytes())?;
        put_signature(out, &self.signature)
    }

    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let node = read_node(reader)?;
        let since = read_view(reader)?;
        let root =
            lms::Public::from_bytes(reader.take(lms::PUBLIC_LEN)?).ok_or(DecodeError::Invalid)?;
        Ok(Self {
            node,
            since,
            root,
            signature: read_signature(reader)?,
        })
    }
}

/// The LMS keys that members introduced in an epoch, by member and the
/// view each starts in.
///
/// The [`Annals`](crate::Annals) keep the decided ones: the first a
/// decided block holds for a member and view, which every replica that
/// decided the same blocks agrees on. A replica checks ballots against
/// those and every one it heard of in a block it holds and has not
/// decided yet, so it may hold more than one key for a member and view
/// (a faulty member's) and accepts a ballot under any of them: one that
/// signed under two keys in a view equivocated, as it could anyway.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Introductions(BTreeMap<(NodeId, View), Vec<Introduction>>);

impl Introductions {
    /// How many keys of a member the decided ones keep: the newest.
    const KEPT: usize = 2;

    /// Takes in `introduction`, which the caller verified and a decided
    /// block holds, unless the member introduced a key from the same view
    /// before. Of each member's keys, it keeps the newest [`Self::KEPT`]:
    /// a member signs with its newest, and with the one before while the
    /// newest is not yet decided.
    pub(crate) fn decide(&mut self, introduction: &Introduction) {
        let node = introduction.node();
        let _first = self
            .0
            .entry((node, introduction.since()))
            .or_insert_with(|| vec![introduction.clone()]);
        let older: Vec<View> = self
            .member(node)
            .map(|(since, _)| since)
            .rev()
            .skip(Self::KEPT)
            .collect();
        for since in older {
            let _gone = self.0.remove(&(node, since));
        }
    }

    /// Takes in `introduction`, which the caller verified and a block it
    /// holds holds, beside any other key for the same member and view.
    pub(crate) fn hear(&mut self, introduction: &Introduction) {
        let heard = self
            .0
            .entry((introduction.node(), introduction.since()))
            .or_default();
        if !heard.iter().any(|other| other.same_key(introduction)) {
            heard.push(introduction.clone());
        }
    }

    /// Each key `node` introduced, by the view it starts in.
    fn member(
        &self,
        node: NodeId,
    ) -> impl DoubleEndedIterator<Item = (View, &[Introduction])> + '_ {
        self.0
            .range((node, View::GENESIS)..=(node, View::new(u64::MAX)))
            .map(|((_, since), heard)| (*since, heard.as_slice()))
    }

    /// The view the newest key `node` introduced starts in, if it
    /// introduced any.
    #[must_use]
    pub fn last(&self, node: NodeId) -> Option<View> {
        self.member(node).next_back().map(|(since, _)| since)
    }

    /// The introductions of `node`'s keys from `since`: none if it
    /// introduced none.
    fn keys(&self, node: NodeId, since: View) -> &[Introduction] {
        self.0.get(&(node, since)).map_or(&[], Vec::as_slice)
    }

    /// Whether `node` introduced the key `root` from `since`.
    pub(crate) fn introduces(&self, node: NodeId, since: View, root: &lms::Public) -> bool {
        self.keys(node, since)
            .iter()
            .any(|introduction| introduction.is_of(root))
    }

    /// Whether `node` introduced a key from `since`.
    #[must_use]
    pub fn introduced(&self, node: NodeId, since: View) -> bool {
        !self.keys(node, since).is_empty()
    }

    /// Writes the count, `u32`, then each introduction, by member and
    /// view.
    pub(crate) fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        put_count(out, self.0.values().map(Vec::len).sum())?;
        self.0
            .values()
            .flatten()
            .try_for_each(|introduction| introduction.encode(out))
    }

    /// Reads what [`Introductions::encode`] wrote.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let mut keys: BTreeMap<(NodeId, View), Vec<Introduction>> = BTreeMap::new();
        for _ in 0..read_count(reader)? {
            let introduction = Introduction::decode(reader)?;
            let at = (introduction.node(), introduction.since());
            let fresh = match keys.last_key_value() {
                None => true,
                Some((last, heard)) => {
                    *last < at
                        || (*last == at && !heard.iter().any(|other| other.same_key(&introduction)))
                }
            };
            if !fresh {
                return Err(DecodeError::Invalid);
            }
            keys.entry(at).or_default().push(introduction);
        }
        Ok(Self(keys))
    }
}

/// A member's signature on its proposal or vote.
#[derive(Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Ballot {
    /// With its identity key: before its LMS key is decided.
    Identity(Signature),
    /// With the leaf of the view and step, of the LMS key it introduced
    /// from view `since`.
    Leaf {
        /// The view the key starts in.
        since: View,
        /// The LMS signature.
        signature: Box<[u8]>,
    },
}

/// Tags of [`Ballot::encode`].
const IDENTITY: u8 = 0;
const LEAF: u8 = 1;

impl Ballot {
    /// Checks that `signer`, a member of `committee`, signed `message`
    /// for `step` of `view`, as `at` names them: with its identity key, or with the leaf of
    /// that step and view of a key in `introductions`.
    ///
    /// # Errors
    ///
    /// When the signer is not a member, did not sign it, or signed with
    /// a key this replica was not introduced to.
    pub(crate) fn check(
        &self,
        committee: &Committee,
        introductions: &Introductions,
        at: (NodeId, View, Deed),
        message: &[u8],
    ) -> Result<(), Rejection> {
        let (signer, view, step) = at;
        match self {
            Self::Identity(signature) => committee.check(signer, message, signature),
            Self::Leaf { since, signature } => {
                if committee.key(signer).is_none() {
                    return Err(Rejection::Stranger(signer));
                }
                let keys = introductions.keys(signer, *since);
                if keys.is_empty() {
                    return Err(Rejection::Unintroduced(signer, *since));
                }
                let valid = step.leaf(*since, view).is_some_and(|leaf| {
                    keys.iter()
                        .any(|key| key.verifies(leaf, message, signature))
                });
                if valid {
                    Ok(())
                } else {
                    Err(Rejection::Forged(signer))
                }
            }
        }
    }

    /// The number of bytes it takes in a message.
    #[must_use]
    pub fn len(&self) -> usize {
        match self {
            Self::Identity(signature) => signature.as_bytes().len(),
            Self::Leaf { signature, .. } => signature.len(),
        }
    }

    /// Whether it takes no bytes: never.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub(crate) fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        match self {
            Self::Identity(signature) => {
                out.write_all(&[IDENTITY])?;
                put_signature(out, signature)
            }
            Self::Leaf { since, signature } => {
                out.write_all(&[LEAF])?;
                put_view(out, *since)?;
                put_bytes(out, signature)
            }
        }
    }

    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.read::<u8>()? {
            IDENTITY => Ok(Self::Identity(read_signature(reader)?)),
            LEAF => Ok(Self::Leaf {
                since: read_view(reader)?,
                signature: Box::from(reader.bytes()?),
            }),
            other => Err(DecodeError::Tag(other)),
        }
    }
}

impl fmt::Debug for Ballot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Identity(signature) => f.debug_tuple("Identity").field(signature).finish(),
            Self::Leaf { since, signature } => f
                .debug_struct("Leaf")
                .field("since", since)
                .field("len", &signature.len())
                .finish(),
        }
    }
}

/// What signs a member's proposals and votes.
pub trait Sign {
    /// The ballot for `message`, the bytes of `step` in `view`.
    fn ballot(&self, view: View, step: Deed, message: &[u8]) -> Ballot;
}

impl Sign for SigningKey {
    /// Always with the identity key.
    fn ballot(&self, _view: View, _step: Deed, message: &[u8]) -> Ballot {
        Ballot::Identity(self.sign(message))
    }
}

/// The bytes a proposal of `block` in `view` signs. The view is there,
/// though the block's id commits to it, so that a seal alone tells the
/// view under any key: two seals of one proposer in one view prove it
/// equivocated ([`Equivocation`](crate::Equivocation)).
fn proposal(domain: Domain, (view, block): (View, BlockId)) -> Vec<u8> {
    [
        domain.as_bytes().as_slice(),
        PROPOSAL,
        &view.get().to_le_bytes(),
        block.as_bytes(),
    ]
    .concat()
}

/// What makes a block its proposer's proposal: who proposed it, and
/// their signature. A replica that holds the block keeps the seal of a
/// proposal it may have to pass on again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Seal {
    proposer: NodeId,
    ballot: Ballot,
}

impl Seal {
    /// `proposer`'s seal of `block` as its proposal in `view`.
    pub(crate) fn sign(
        key: &impl Sign,
        domain: Domain,
        proposer: NodeId,
        (view, block): (View, BlockId),
    ) -> Self {
        let ballot = key.ballot(view, Deed::Propose, &proposal(domain, (view, block)));
        Self { proposer, ballot }
    }

    /// Who proposed the block.
    #[must_use]
    pub const fn proposer(&self) -> NodeId {
        self.proposer
    }

    /// Checks that its proposer, a member, signed `block` as its proposal
    /// in `view`. Whether the proposer holds the block's rank there is for
    /// the caller to check.
    ///
    /// # Errors
    ///
    /// When the proposer is not a member, or the signature is not theirs.
    pub fn check(
        &self,
        committee: &Committee,
        introductions: &Introductions,
        domain: Domain,
        (view, block): (View, BlockId),
    ) -> Result<(), Rejection> {
        self.ballot.check(
            committee,
            introductions,
            (self.proposer, view, Deed::Propose),
            &proposal(domain, (view, block)),
        )
    }

    pub(crate) fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        put_node(out, self.proposer)?;
        self.ballot.encode(out)
    }

    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            proposer: read_node(reader)?,
            ballot: Ballot::decode(reader)?,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use oleaph_consensus::NodeId;

    use super::{Backing, BlockId, Certificate, Mark, Support, Vote};
    use crate::committee::Domain;
    use crate::fixture::{DOMAIN, committee, key};
    use crate::rejection::Rejection;
    use crate::view::View;
    use oleaph_codec::{DecodeError, Reader};
    use oleaph_consensus::Tolerance;
    use oleaph_crypto::lms::{self, Height};

    use super::{Deed, Introduction, Introductions, Stage};
    use crate::chain::block::Order;
    use crate::core::Recipe;
    use crate::fixture::mint;
    use crate::view::Rank;

    fn vote(node: u64, view: u64, block: u8) -> Vote {
        Vote::sign(
            &key(node),
            DOMAIN,
            NodeId::new(node),
            (View::new(view), Stage::Notarize(Rank::TOP), Mark::Plain),
            BlockId::new([block; 32]),
        )
    }

    #[test]
    fn a_vote_is_its_voters_in_its_domain() {
        let committee = committee();
        assert_eq!(
            vote(1, 3, 7).verify(&committee, &Introductions::default(), DOMAIN),
            Ok(()),
            "valid"
        );
        assert_eq!(
            vote(1, 3, 7).verify(&committee, &Introductions::default(), Domain::new([2; 32])),
            Err(Rejection::Forged(NodeId::new(1))),
            "other domain"
        );
        let stolen = Vote {
            voter: NodeId::new(2),
            ..vote(1, 3, 7)
        };
        assert_eq!(
            stolen.verify(&committee, &Introductions::default(), DOMAIN),
            Err(Rejection::Forged(NodeId::new(2))),
            "another's name"
        );
        let stranger = Vote::sign(
            &key(9),
            DOMAIN,
            NodeId::new(9),
            (View::new(3), Stage::Finalize, Mark::Plain),
            BlockId::GENESIS,
        );
        assert_eq!(
            stranger.verify(&committee, &Introductions::default(), DOMAIN),
            Err(Rejection::Stranger(NodeId::new(9))),
            "stranger"
        );
    }

    #[test]
    fn a_signature_covers_its_view_and_block() {
        let committee = committee();
        let signatures = |view, block| -> BTreeMap<NodeId, _> {
            (1..=3)
                .map(|node| (NodeId::new(node), vote(node, view, block).ballot().clone()))
                .collect()
        };
        let certificate = |view, block, signed: BTreeMap<_, _>| {
            Certificate::new(
                (View::new(view), Stage::Notarize(Rank::TOP)),
                BlockId::new([block; 32]),
                signed,
            )
        };
        assert_eq!(
            certificate(3, 7, signatures(3, 7)).verify(
                &committee,
                &Introductions::default(),
                DOMAIN
            ),
            Ok(()),
            "valid"
        );
        let forged = Err(Rejection::Forged(NodeId::new(1)));
        assert_eq!(
            certificate(4, 7, signatures(3, 7)).verify(
                &committee,
                &Introductions::default(),
                DOMAIN
            ),
            forged,
            "other view"
        );
        assert_eq!(
            certificate(3, 8, signatures(3, 7)).verify(
                &committee,
                &Introductions::default(),
                DOMAIN
            ),
            forged,
            "other block"
        );
        let finalization = Certificate::new(
            (View::new(3), Stage::Finalize),
            BlockId::new([7; 32]),
            signatures(3, 7),
        );
        assert_eq!(
            finalization.verify(&committee, &Introductions::default(), DOMAIN),
            forged,
            "other stage"
        );
        let other_rank = Certificate::new(
            (View::new(3), Stage::Notarize(Rank::new(1).unwrap())),
            BlockId::new([7; 32]),
            signatures(3, 7),
        );
        assert_eq!(
            other_rank.verify(&committee, &Introductions::default(), DOMAIN),
            forged,
            "other rank"
        );
    }

    #[test]
    fn a_stage_round_trips_and_rejects_what_is_not_one() {
        let stages = [
            Stage::Notarize(Rank::TOP),
            Stage::Notarize(Rank::new(5).unwrap()),
            Stage::Finalize,
        ];
        for stage in stages {
            let mut bytes = Vec::new();
            stage.encode(&mut bytes).unwrap();
            assert_eq!(
                Stage::decode(&mut Reader::new(&bytes)),
                Ok(stage),
                "{stage:?}"
            );
        }
        for (bytes, error) in [
            ([0_u8, 6], DecodeError::Invalid),
            ([1, 1], DecodeError::Invalid),
            ([2, 0], DecodeError::Tag(2)),
        ] {
            assert_eq!(
                Stage::decode(&mut Reader::new(&bytes)),
                Err(error),
                "{bytes:?}"
            );
        }
        assert_eq!(Stage::Finalize.deed(), Deed::Finalize, "its deed");
        let rank = Rank::new(3).unwrap();
        assert_eq!(
            Stage::Notarize(rank).deed(),
            Deed::Notarize(rank),
            "its deed"
        );
    }

    fn root(node: u64, nonce: u8) -> lms::Public {
        Recipe::new([nonce; 16], Height::H5)
            .make(&mint(node))
            .public()
    }

    fn introduce(node: u64, since: u64, nonce: u8) -> Introduction {
        Introduction::sign(
            &key(node),
            DOMAIN,
            NodeId::new(node),
            View::new(since),
            root(node, nonce),
        )
    }

    #[test]
    fn a_view_takes_a_proposal_a_share_for_each_rank_and_a_finalization() {
        let at = |since, view, step: Deed| {
            step.leaf(View::new(since), View::new(view))
                .map(lms::Leaf::index)
        };
        let top = Deed::Notarize(Rank::TOP);
        let last = Deed::Notarize(Rank::new(Rank::COUNT - 1).unwrap());
        assert_eq!(at(3, 3, Deed::Propose), Some(0), "the first view");
        assert_eq!(at(3, 3, top), Some(1), "its top rank's share");
        assert_eq!(at(3, 3, last), Some(6), "its last rank's share");
        assert_eq!(at(3, 3, Deed::Finalize), Some(7), "its finalization");
        assert_eq!(at(3, 5, Deed::Propose), Some(16), "two views on");
        assert_eq!(at(3, 5, top), Some(17), "its share");
        assert_eq!(at(3, 2, top), None, "before the key");
        assert_eq!(at(0, 1 << 29, top), None, "past a u32");
        assert_eq!(
            at(0, (1 << 29) - 1, Deed::Finalize),
            Some(u32::MAX),
            "the last view"
        );
        assert_eq!(
            Deed::PER_VIEW,
            2 + u64::from(Rank::COUNT),
            "every deed a leaf"
        );
    }

    #[test]
    fn an_introduction_is_its_members_and_round_trips() {
        let committee = committee();
        let introduction = introduce(2, 4, 1);
        assert_eq!(introduction.verify(&committee, DOMAIN), Ok(()), "valid");
        assert_eq!(
            introduction.verify(&committee, Domain::new([7; 32])),
            Err(Rejection::Forged(NodeId::new(2))),
            "another domain"
        );
        let stranger = introduce(9, 4, 1);
        assert_eq!(
            stranger.verify(&committee, DOMAIN),
            Err(Rejection::Stranger(NodeId::new(9))),
            "a stranger"
        );
        let order = Order::Introduce(introduction.clone()).encode();
        assert_eq!(
            Order::decode(&order),
            Ok(Order::Introduce(introduction.clone())),
            "order"
        );
        assert_eq!(
            Order::introduction(&order),
            Some(introduction),
            "read alone"
        );
        assert_eq!(Order::introduction(&[0, 1]), None, "another order");
        assert_eq!(Order::introduction(&[]), None, "nothing");
        let mut longer = order;
        longer.push(0);
        assert_eq!(
            Order::decode(&longer),
            Err(DecodeError::Trailing),
            "trailing"
        );
    }

    #[test]
    fn decided_keys_keep_the_first_and_the_newest_two() {
        let mut known = Introductions::default();
        known.decide(&introduce(2, 4, 1));
        known.decide(&introduce(2, 4, 2));
        let node = NodeId::new(2);
        assert!(
            known.introduces(node, View::new(4), &root(2, 1)),
            "the first"
        );
        assert!(
            !known.introduces(node, View::new(4), &root(2, 2)),
            "not the second"
        );
        assert!(
            !known.introduces(node, View::new(5), &root(2, 1)),
            "another view"
        );
        known.decide(&introduce(2, 9, 3));
        known.decide(&introduce(2, 20, 4));
        assert!(
            !known.introduced(NodeId::new(2), View::new(4)),
            "the oldest went"
        );
        assert!(known.introduced(NodeId::new(2), View::new(9)), "kept");
        assert_eq!(
            known.last(NodeId::new(2)),
            Some(View::new(20)),
            "the newest"
        );
        assert_eq!(known.last(NodeId::new(3)), None, "none");
        known.hear(&introduce(3, 1, 1));
        known.hear(&introduce(3, 1, 2));
        known.hear(&introduce(3, 1, 2));
        assert_eq!(
            known.keys(NodeId::new(3), View::new(1)).len(),
            2,
            "both heard, once"
        );
    }

    #[test]
    fn introductions_round_trip() {
        let mut known = Introductions::default();
        known.decide(&introduce(2, 4, 1));
        known.hear(&introduce(3, 1, 1));
        known.hear(&introduce(3, 1, 2));
        let mut bytes = Vec::new();
        known.encode(&mut bytes).unwrap();
        assert_eq!(
            Introductions::decode(&mut Reader::new(&bytes)),
            Ok(known),
            "round trip"
        );
        // Introductions, counted, as they encode.
        let listed = |introductions: &[Introduction]| {
            let mut encoded = u32::try_from(introductions.len())
                .unwrap()
                .to_le_bytes()
                .to_vec();
            for introduction in introductions {
                introduction.encode(&mut encoded).unwrap();
            }
            Introductions::decode(&mut Reader::new(&encoded))
        };
        assert!(
            listed(&[introduce(3, 1, 1), introduce(3, 1, 2)]).is_ok(),
            "two keys for a view"
        );
        assert_eq!(
            listed(&[introduce(2, 4, 1), introduce(2, 4, 1)]),
            Err(DecodeError::Invalid),
            "repeated"
        );
        assert_eq!(
            listed(&[introduce(2, 4, 1), introduce(2, 3, 1)]),
            Err(DecodeError::Invalid),
            "out of order"
        );
        assert_eq!(
            listed(&[introduce(3, 1, 1), introduce(2, 4, 1)]),
            Err(DecodeError::Invalid),
            "members out of order"
        );
    }

    /// Fast votes of nodes `voters` for the blocks `(block, rank)`, of a
    /// committee of four: three unlock (f + p + 1).
    fn support(backs: &[((u8, Rank), &[u64])]) -> Support {
        let mut support = Support::default();
        for ((block, rank), voters) in backs {
            for voter in *voters {
                support.back((BlockId::new([*block; 32]), *rank), NodeId::new(*voter));
            }
        }
        support
    }

    #[test]
    fn a_block_is_unlocked_by_more_than_f_plus_p_fast_votes_for_it_or_later_ranks() {
        let four = Tolerance::of(4).unwrap();
        let second = Rank::TOP.next().unwrap();
        let (top, other) = ((1, Rank::TOP), (2, Rank::TOP));
        let unlocks = |support: &Support, (block, rank): (u8, Rank)| {
            support.unlocks((BlockId::new([block; 32]), rank), four)
        };
        assert!(
            !unlocks(&Support::default(), top),
            "no votes unlock nothing"
        );
        assert!(unlocks(&support(&[(top, &[1, 2, 3])]), top), "its own");
        assert!(
            unlocks(&support(&[(top, &[1]), ((3, second), &[2, 3])]), top),
            "with a later rank's"
        );
        assert!(
            !unlocks(&support(&[(top, &[1, 2, 3])]), (4, Rank::TOP)),
            "not by another top block's"
        );
        // Whichever top block is left out, three remain: the round is
        // unlocked, every block of it.
        let round = support(&[(top, &[1]), (other, &[2]), ((3, second), &[3, 4])]);
        assert!(unlocks(&round, (4, Rank::TOP)), "three left without either");
        let spread = support(&[(top, &[1]), (other, &[2]), ((3, second), &[3])]);
        assert!(
            !unlocks(&spread, (4, Rank::TOP)),
            "two left without the first"
        );
        let one = support(&[(top, &[1, 2, 3, 4]), ((3, second), &[1])]);
        assert!(!unlocks(&one, (4, Rank::TOP)), "all but one top block's");
        let both = support(&[(top, &[1, 2, 3]), (other, &[1, 2, 3])]);
        assert!(
            unlocks(&both, (4, Rank::TOP)),
            "three left without either top block"
        );
    }

    #[test]
    fn a_backing_is_of_fast_notarization_shares_of_its_view() {
        let committee = committee();
        let block = BlockId::new([7; 32]);
        let shares = (1..=3)
            .map(|node| (NodeId::new(node), vote(node, 3, 7).ballot().clone()))
            .collect();
        let certificate =
            Certificate::new((View::new(3), Stage::Notarize(Rank::TOP)), block, shares);
        let backed = |view, stage, mark| {
            let fast = Vote::sign(
                &key(4),
                DOMAIN,
                NodeId::new(4),
                (View::new(view), stage, mark),
                block,
            );
            certificate
                .clone()
                .backed(vec![Backing::Vote(fast)])
                .verify(&committee, &Introductions::default(), DOMAIN)
        };
        let notarize = Stage::Notarize(Rank::TOP);
        assert_eq!(backed(3, notarize, Mark::Fast), Ok(()), "a fast vote");
        let unjustified = Err(Rejection::Unjustified(View::new(3)));
        assert_eq!(
            backed(4, notarize, Mark::Fast),
            unjustified,
            "of another view"
        );
        assert_eq!(backed(3, notarize, Mark::Plain), unjustified, "unmarked");
        assert_eq!(
            backed(3, Stage::Finalize, Mark::Fast),
            unjustified,
            "a finalization share"
        );
    }
}
