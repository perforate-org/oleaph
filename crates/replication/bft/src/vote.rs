//! Votes for blocks, and the certificates a quorum of them makes.
//!
//! A member signs its votes and proposals with a leaf of a
//! Leighton–Micali key ([`lms`]) when it can, and with its identity key
//! otherwise.
//!
//! An LMS key rests on hashing alone and signs in tens of microseconds,
//! but each of its leaves may sign one message, ever. A member signs at
//! most one proposal and one vote in a view, and it makes that durable
//! before it sends either: [`Safety`](crate::Safety) records the last view
//! it proposed and voted in. So the leaf is fixed by the view and the
//! [`Deed`]: leaf `4 (view - since) + step` of the key the member started
//! using in view `since`. A member that signed twice in a view under one
//! leaf, which lets anyone forge more under that leaf, said two things in
//! that view, which a committee tolerates of `f` members; and the forger
//! can say no more than that member could in that view.
//!
//! A member makes its key known with an [`Introduction`]: the key's root
//! and the view it starts in, signed with its identity key, which it hands
//! to the leaders as it hands them commands, so that a block holds it.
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
//! Timeouts, checkpoint shares and endorsements are signed with the
//! identity key alone: a member may time out of a view more than once,
//! with a newer certificate each time, which one leaf does not allow.

use std::collections::BTreeMap;
use std::fmt;
use std::io::{self, Write};

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_consensus::NodeId;
use oleaph_crypto::lms::{self, Leaf};
use oleaph_crypto::{Signature, SigningKey};

use crate::committee::{Committee, Domain};
use crate::rejection::Rejection;
use crate::view::View;
use crate::wire::{
    put_count, put_node, put_signature, put_view, read_count, read_node, read_signature, read_view,
};

/// What a vote's signature is over, after the domain.
const VOTE: &[u8] = b"oleaph-bft vote";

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
fn statement(domain: Domain, view: View, block: BlockId) -> Vec<u8> {
    [
        domain.as_bytes().as_slice(),
        VOTE,
        &view.get().to_le_bytes(),
        block.as_bytes(),
    ]
    .concat()
}

/// A replica's vote for a block in a view. An honest replica votes once
/// in a view at most.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Vote {
    view: View,
    block: BlockId,
    voter: NodeId,
    ballot: Ballot,
}

impl Vote {
    /// `voter`'s vote for `block` in `view`, signed by `key`.
    #[must_use]
    pub fn sign(
        key: &impl Sign,
        domain: Domain,
        voter: NodeId,
        view: View,
        block: BlockId,
    ) -> Self {
        Self {
            view,
            block,
            voter,
            ballot: key.ballot(view, Deed::Vote, &statement(domain, view, block)),
        }
    }

    /// The view it is cast in.
    #[must_use]
    pub const fn view(&self) -> View {
        self.view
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
        let message = statement(domain, self.view, self.block);
        self.ballot.check(
            committee,
            introductions,
            (self.voter, self.view, Deed::Vote),
            &message,
        )
    }

    /// The voter's signature.
    #[must_use]
    pub const fn ballot(&self) -> &Ballot {
        &self.ballot
    }

    pub(crate) fn into_ballot(self) -> Ballot {
        self.ballot
    }

    pub(crate) fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        put_view(out, self.view)?;
        self.block.encode(out)?;
        put_node(out, self.voter)?;
        self.ballot.encode(out)
    }

    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            view: read_view(reader)?,
            block: BlockId::decode(reader)?,
            voter: read_node(reader)?,
            ballot: Ballot::decode(reader)?,
        })
    }
}

/// Proof that a quorum voted for a block in a view: a quorum certificate.
///
/// Since any two quorums share an honest replica, and an honest replica
/// votes once in a view, a view certifies at most one block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Certificate {
    view: View,
    block: BlockId,
    signatures: BTreeMap<NodeId, Ballot>,
}

impl Certificate {
    /// The certificate for `block` in `view` that `signatures`, each a
    /// vote's, make.
    #[must_use]
    pub const fn new(view: View, block: BlockId, signatures: BTreeMap<NodeId, Ballot>) -> Self {
        Self {
            view,
            block,
            signatures,
        }
    }

    /// Each signer's ballot.
    #[cfg(test)]
    pub(crate) const fn ballots(&self) -> &BTreeMap<NodeId, Ballot> {
        &self.signatures
    }

    /// Checks that a quorum of members signed it.
    ///
    /// # Errors
    ///
    /// When a signer is not a member, a signature is not its signer's, or
    /// the signers are fewer than a quorum.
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
        let message = statement(domain, self.view, self.block);
        self.signatures.iter().try_for_each(|(signer, ballot)| {
            ballot.check(
                committee,
                introductions,
                (*signer, self.view, Deed::Vote),
                &message,
            )
        })
    }
}

/// What a block extends: the certificate of its parent.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Justify {
    /// The genesis block, certified by definition.
    Genesis,
    /// A block a quorum voted for.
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

    /// Checks the certificate, as [`Certificate::verify`] does. Genesis
    /// needs no signatures.
    ///
    /// # Errors
    ///
    /// As [`Certificate::verify`].
    pub fn verify(
        &self,
        committee: &Committee,
        introductions: &Introductions,
        domain: Domain,
    ) -> Result<(), Rejection> {
        match self {
            Self::Genesis => Ok(()),
            Self::Certified(certificate) => certificate.verify(committee, introductions, domain),
        }
    }

    pub(crate) fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        match self {
            Self::Genesis => out.write_all(&[GENESIS]),
            Self::Certified(certificate) => {
                out.write_all(&[CERTIFIED])?;
                put_view(out, certificate.view)?;
                certificate.block.encode(out)?;
                put_count(out, certificate.signatures.len())?;
                certificate
                    .signatures
                    .iter()
                    .try_for_each(|(signer, ballot)| {
                        put_node(out, *signer)?;
                        ballot.encode(out)
                    })
            }
        }
    }

    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.read::<u8>()? {
            GENESIS => Ok(Self::Genesis),
            CERTIFIED => {
                let view = read_view(reader)?;
                let block = BlockId::decode(reader)?;
                let signatures = read_signatures(reader)?;
                Ok(Self::Certified(Certificate::new(view, block, signatures)))
            }
            other => Err(DecodeError::Tag(other)),
        }
    }
}

const GENESIS: u8 = 0;
const CERTIFIED: u8 = 1;

/// Reads `count u32 | (node | ballot)*`, in strictly increasing node
/// order, so that every set has one encoding.
fn read_signatures(reader: &mut Reader<'_>) -> Result<BTreeMap<NodeId, Ballot>, DecodeError> {
    let count = read_count(reader)?;
    let mut signatures = BTreeMap::new();
    for _ in 0..count {
        let signer = read_node(reader)?;
        if signatures
            .last_key_value()
            .is_some_and(|(last, _)| *last >= signer)
        {
            return Err(DecodeError::Invalid);
        }
        drop(signatures.insert(signer, Ballot::decode(reader)?));
    }
    Ok(signatures)
}

/// What an introduction's signature is over, after the domain.
const INTRODUCTION: &[u8] = b"oleaph-bft introduction";

/// What a member signs in a view: each at most once.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum Deed {
    /// The leader's proposal.
    Propose,
    /// A vote.
    Vote,
}

impl Deed {
    /// The leaf a member signs this deed of `view` with, under the key it
    /// started using in view `since`: `4 (view - since) + step`, if the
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

    /// How many leaves each view takes: one proposal, and room for
    /// [`Deed::VOTES`] votes, so that a member may later vote for the
    /// blocks of more than one ranked proposer in a view without another
    /// key format.
    pub(crate) const PER_VIEW: u64 = 1 + Self::VOTES;

    /// How many votes in a view the leaves leave room for. A member votes
    /// once in a view for now.
    const VOTES: u64 = 3;

    /// Its place among a view's leaves.
    const fn offset(self) -> u64 {
        match self {
            Self::Propose => 0,
            Self::Vote => 1,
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

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use oleaph_consensus::NodeId;

    use super::{BlockId, Certificate, Vote};
    use crate::committee::Domain;
    use crate::fixture::{DOMAIN, committee, key};
    use crate::rejection::Rejection;
    use crate::view::View;
    use oleaph_codec::{DecodeError, Reader};
    use oleaph_crypto::lms::{self, Height};

    use super::{Deed, Introduction, Introductions};
    use crate::block::Order;
    use crate::core::Recipe;
    use crate::fixture::mint;

    fn vote(node: u64, view: u64, block: u8) -> Vote {
        Vote::sign(
            &key(node),
            DOMAIN,
            NodeId::new(node),
            View::new(view),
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
            View::new(3),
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
                .map(|node| (NodeId::new(node), vote(node, view, block).into_ballot()))
                .collect()
        };
        let certificate = |view, block, signed: BTreeMap<_, _>| {
            Certificate::new(View::new(view), BlockId::new([block; 32]), signed)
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
    fn a_view_takes_a_proposal_and_three_votes() {
        let at = |since, view, step: Deed| {
            step.leaf(View::new(since), View::new(view))
                .map(lms::Leaf::index)
        };
        assert_eq!(at(3, 3, Deed::Propose), Some(0), "the first view");
        assert_eq!(at(3, 3, Deed::Vote), Some(1), "its vote");
        assert_eq!(at(3, 5, Deed::Propose), Some(8), "two views on");
        assert_eq!(at(3, 5, Deed::Vote), Some(9), "its vote");
        assert_eq!(at(3, 2, Deed::Vote), None, "before the key");
        assert_eq!(at(0, 1 << 30, Deed::Vote), None, "past a u32");
        assert_eq!(
            at(0, (1 << 30) - 1, Deed::Vote),
            Some(u32::MAX - 2),
            "the last view"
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
}
