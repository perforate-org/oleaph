//! Who decides: the replicas of a shard, their voting keys, how many of
//! them must agree, and who leads each view; and how a committee hands
//! the shard on to the next.
//!
//! A shard's committees follow one another in epochs. The charter names
//! the first, in epoch 0. A [`ChangeCertificate`], a quorum of one epoch's
//! committee signing the next one's, ends the epoch at the block that
//! carries it. The change names where each member of the next committee
//! listens and the key it proves itself with, so that every node learns
//! whom to reach, and whom to trust, from what the committee decided.

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::io::{self, Write};

use oleaph_codec::{DecodeError, Reader};
use oleaph_consensus::{NodeId, Peer, Tolerance};
use oleaph_crypto::merkle::Digest;
use oleaph_crypto::{Algorithm, ResistantKey, Signature, SigningKey, VerifyingKey};
use oleaph_levels::{Heading, Level, Pace, Release, Turn};
use oleaph_shard::ShardId;

use crate::rejection::Rejection;
use crate::view::{Epoch, Time};
use crate::wire::{
    put_count, put_key, put_node, put_signature, read_count, read_key, read_node, read_signature,
};

/// What every signature in one shard's consensus is bound to, so that a
/// vote in one shard, or one test, never counts in another.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Domain([u8; 32]);

impl Domain {
    /// The domain named by `id`: the same 32 bytes on every replica of
    /// the shard, different for every shard.
    #[must_use]
    pub const fn new(id: [u8; 32]) -> Self {
        Self(id)
    }

    /// The 32 bytes.
    #[must_use]
    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    /// The domain `text` spells in hex, as it shows.
    ///
    /// # Errors
    ///
    /// When `text` is not 64 hex digits.
    pub fn parse(text: &str) -> Result<Self, InvalidDomain> {
        oleaph_crypto::from_hex(text)
            .and_then(|bytes| <[u8; 32]>::try_from(bytes).ok())
            .map(Self)
            .ok_or(InvalidDomain)
    }

    /// The domain of shard `shard` decided by `committee`: a hash of the
    /// shard's id and every member's id and key, so that a signature
    /// counts neither in another shard nor under another committee.
    #[must_use]
    pub fn of(shard: ShardId, committee: &Committee) -> Self {
        let mut hasher = blake3::Hasher::new_derive_key(DOMAIN_CONTEXT);
        let _shard = hasher.update(&shard.get().to_le_bytes());
        committee.name(&mut hasher);
        Self(*hasher.finalize().as_bytes())
    }

    /// The domain of the epoch that `change` starts, after this one's: a
    /// hash of this domain and the change, so that the domains of a
    /// shard's epochs are all different, even when a committee returns.
    #[must_use]
    pub fn next(&self, change: &Change) -> Self {
        let mut hasher = blake3::Hasher::new_derive_key(NEXT_DOMAIN_CONTEXT);
        let _domain = hasher.update(&self.0);
        let _change = hasher.update(&change.statement());
        Self(*hasher.finalize().as_bytes())
    }
}

/// The key derivation context of the domains after the first. Fixed
/// forever.
const NEXT_DOMAIN_CONTEXT: &str = "oleaph 2026-11 bft next domain";

/// The key derivation context of the names of vouchers. Fixed forever.
const VOUCHERS_CONTEXT: &str = "oleaph 2026-12 bft vouchers";

/// The key derivation context of shard domains. Fixed forever.
const DOMAIN_CONTEXT: &str = "oleaph 2026-11 bft shard domain";

/// Shows the 32 bytes in lowercase hex.
impl fmt::Display for Domain {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.iter().try_for_each(|byte| write!(f, "{byte:02x}"))
    }
}

/// Why text is not a [`Domain`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("a domain is 64 hex digits")]
#[non_exhaustive]
pub struct InvalidDomain;

/// How many of a committee's members a
/// [`Certificate`](crate::dag::Certificate) is to be the word of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Weight {
    /// More than may be faulty, so that one of them is honest: enough for
    /// whoever knows that the committee sits.
    OneHonest,
    /// A quorum: enough for anyone, and for good.
    Quorum,
}

impl Weight {
    /// How many members that is of a committee of `tolerance`.
    #[must_use]
    pub const fn of(self, tolerance: Tolerance) -> usize {
        match self {
            Self::OneHonest => tolerance.one_honest(),
            Self::Quorum => tolerance.quorum(),
        }
    }
}

/// Who vouches for a shard's state: the epoch, its committee, and the
/// domain that signs in.
///
/// A reader that trusts these trusts a header
/// [`Certificate`](crate::dag::Certificate) they signed, and the proofs
/// that check against it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Vouchers {
    epoch: Epoch,
    committee: Committee,
    domain: Domain,
}

impl Vouchers {
    /// `committee`, which decides `epoch`, signing in `domain`.
    #[must_use]
    pub const fn new(epoch: Epoch, committee: Committee, domain: Domain) -> Self {
        Self {
            epoch,
            committee,
            domain,
        }
    }

    /// Who vouches for shard `shard` in its first epoch: `first`'s
    /// committee, signing in the domain of the shard and the committee.
    #[must_use]
    pub fn first(shard: ShardId, first: &Change) -> Self {
        let committee = first.committee.clone();
        let domain = Domain::of(shard, &committee);
        Self::new(first.epoch, committee, domain)
    }

    /// Who vouches for the shard in the epoch `change` starts, after
    /// this one: its committee, signing in the next domain.
    #[must_use]
    pub fn after(&self, change: &Change) -> Self {
        let domain = self.domain.next(change);
        Self::new(change.epoch, change.committee.clone(), domain)
    }

    /// The epoch.
    #[must_use]
    pub const fn epoch(&self) -> Epoch {
        self.epoch
    }

    /// What tells them from any other shard's, epoch's or cluster's: a hash
    /// of the domain, which differs from epoch to epoch, and every member's id
    /// and key.
    ///
    /// The domain alone would not: whoever tells a client of them could put
    /// that of others beside a committee of its own.
    #[must_use]
    pub fn name(&self) -> Digest {
        let mut hasher = blake3::Hasher::new_derive_key(VOUCHERS_CONTEXT);
        let _domain = hasher.update(self.domain.as_bytes());
        self.committee.name(&mut hasher);
        Digest::new(*hasher.finalize().as_bytes())
    }

    /// The committee.
    #[must_use]
    pub const fn committee(&self) -> &Committee {
        &self.committee
    }

    /// The domain its members sign in.
    #[must_use]
    pub const fn domain(&self) -> Domain {
        self.domain
    }

    /// Writes the epoch, `u64`, then the domain, then the committee.
    ///
    /// # Errors
    ///
    /// When `out` fails, or the committee is too large for its prefix.
    pub fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        out.write_all(&self.epoch.get().to_le_bytes())?;
        out.write_all(self.domain.as_bytes())?;
        self.committee.encode(out)
    }

    /// Reads what [`Vouchers::encode`] wrote.
    ///
    /// # Errors
    ///
    /// When the bytes end early, or name no member, a member twice, or
    /// one key for two members.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let epoch = Epoch::new(reader.read()?);
        let domain = Domain::new(reader.read()?);
        let committee = Committee::decode(reader)?;
        Ok(Self::new(epoch, committee, domain))
    }
}

/// Why members make no [`Committee`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Unfit {
    /// There are no members.
    #[error("a committee needs a member")]
    Empty,
    /// Two members vote with the same key, so whoever holds it casts two
    /// votes: counting them as two replicas would let one fault count
    /// as two.
    #[error("{0} and {1} vote with the same key")]
    SharedKey(NodeId, NodeId),
    /// A member votes with a key a quantum computer breaks, so whoever
    /// holds one could forge its votes.
    #[error("{0} votes with a {1} key, which a quantum computer breaks")]
    Classical(NodeId, Algorithm),
}

/// The replicas that decide a shard, each with the public key it signs
/// votes with, one that resists a quantum computer.
///
/// Of `n` replicas, up to `f = (n - 1) / 3` may be faulty in any way, and
/// a quorum is `n - f`: any two quorums share at least `f + 1` replicas,
/// so at least one honest replica, which never votes for two blocks in a
/// view. That counts keys, not seats, so no two members share a key.
/// Whether two keys belong to one operator a committee cannot see: the
/// charter and proposal files name an operator per member and refuse a
/// second member of the same one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Committee {
    members: BTreeMap<NodeId, ResistantKey>,
    tolerance: Tolerance,
}

impl Committee {
    /// The committee of `members`.
    ///
    /// # Errors
    ///
    /// When there are none, two share a key, or one's key does not
    /// resist a quantum computer.
    pub fn new(members: BTreeMap<NodeId, VerifyingKey>) -> Result<Self, Unfit> {
        let tolerance = Tolerance::of(members.len()).ok_or(Unfit::Empty)?;
        let mut holders = HashMap::with_capacity(members.len());
        let mut resistant = BTreeMap::new();
        for (node, key) in members {
            let key = ResistantKey::new(key)
                .map_err(|classical| Unfit::Classical(node, classical.algorithm()))?;
            if let Some(first) = holders.insert(key.clone(), node) {
                return Err(Unfit::SharedKey(first, node));
            }
            drop(resistant.insert(node, key));
        }
        Ok(Self {
            members: resistant,
            tolerance,
        })
    }

    /// How many replicas decide.
    #[must_use]
    pub fn size(&self) -> usize {
        self.members.len()
    }

    /// Feeds `hasher` every member's id and key, in id order: what tells
    /// this committee from any other.
    fn name(&self, hasher: &mut blake3::Hasher) {
        for (node, key) in &self.members {
            let _member = hasher
                .update(&node.get().to_le_bytes())
                .update(&[key.key().algorithm().id()])
                .update(key.key().as_bytes());
        }
    }

    /// What the committee tolerates, and so how many must agree on what.
    #[must_use]
    pub const fn tolerance(&self) -> Tolerance {
        self.tolerance
    }

    /// How many faulty replicas the committee tolerates.
    #[must_use]
    pub const fn faults(&self) -> usize {
        self.tolerance.faults()
    }

    /// How many replicas must sign a certificate.
    #[must_use]
    pub const fn quorum(&self) -> usize {
        self.tolerance.quorum()
    }

    /// Every member with the key it votes with, in id order.
    pub fn seats(&self) -> impl Iterator<Item = (NodeId, &ResistantKey)> {
        self.members.iter().map(|(node, key)| (*node, key))
    }

    /// The key `node` votes with, if it is a member.
    #[must_use]
    pub fn key(&self, node: NodeId) -> Option<&VerifyingKey> {
        self.members.get(&node).map(ResistantKey::key)
    }

    /// Checks that `next` votes with no more of the committee's keys than
    /// members may be faulty.
    ///
    /// # Errors
    ///
    /// [`Rejection::Carried`].
    fn renewed(&self, next: &Self) -> Result<(), Rejection> {
        let held = |key: &&ResistantKey| self.members.values().any(|own| own == *key);
        let have = next.members.values().filter(held).count();
        let most = self.faults();
        if have > most {
            return Err(Rejection::Carried { have, most });
        }
        Ok(())
    }

    /// Checks that `heirs`, who are to decide a new shard, are its members,
    /// with fresh keys for all but as many as may be faulty.
    ///
    /// # Errors
    ///
    /// [`Rejection::Stranger`] of a member that is not both's, and
    /// [`Rejection::Carried`].
    pub(crate) fn succeeded(&self, heirs: &Self) -> Result<(), Rejection> {
        let lacks =
            |one: &Self, other: &Self| one.members().find(|member| other.key(*member).is_none());
        let stranger = lacks(self, heirs).or_else(|| lacks(heirs, self));
        stranger.map_or_else(
            || self.renewed(heirs),
            |stranger| Err(Rejection::Stranger(stranger)),
        )
    }

    /// Every member, in id order.
    pub fn members(&self) -> impl Iterator<Item = NodeId> + Clone + '_ {
        self.members.keys().copied()
    }

    /// Checks that `signature` is `signer`'s, on `message`.
    ///
    /// # Errors
    ///
    /// When `signer` is not a member, or the signature is not its.
    pub(crate) fn check(
        &self,
        signer: NodeId,
        message: &[u8],
        signature: &Signature,
    ) -> Result<(), Rejection> {
        let key = self.key(signer).ok_or(Rejection::Stranger(signer))?;
        if key.verify(message, signature) {
            Ok(())
        } else {
            Err(Rejection::Forged(signer))
        }
    }

    /// Writes the count of members, `u32`, then each member's id and
    /// key, in id order.
    ///
    /// # Errors
    ///
    /// When `out` fails, or there are more members than a `u32` counts.
    pub fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        put_count(out, self.members.len())?;
        self.members.iter().try_for_each(|(node, key)| {
            put_node(out, *node)?;
            put_key(out, key.key())
        })
    }

    /// Reads what [`Committee::encode`] wrote.
    ///
    /// # Errors
    ///
    /// When the bytes end early, or name no member, a member twice or out
    /// of order, one key for two members, or a key a quantum computer
    /// breaks.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let count = read_count(reader)?;
        let mut members = BTreeMap::new();
        for _ in 0..count {
            let node = read_node(reader)?;
            if members
                .last_key_value()
                .is_some_and(|(last, _): (&NodeId, _)| *last >= node)
            {
                return Err(DecodeError::Invalid);
            }
            let key = read_key(reader)?;
            drop(members.insert(node, key));
        }
        Self::new(members).map_err(|_unfit| DecodeError::Invalid)
    }
}

/// What a signature on a change is over, after the domain.
const CHANGE: &[u8] = b"oleaph-bft change";

/// That a change leaves the level as it is, or how the level goes on.
const STAYS: u8 = 0;

/// The committee that decides a shard from `epoch` on, where its members
/// are, and whether the shard does commands by another level from then on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    epoch: Epoch,
    committee: Committee,
    peers: BTreeMap<NodeId, Peer>,
    turn: Option<Turn>,
}

impl Change {
    /// `committee` decides from `epoch` on, its members at `peers`; or
    /// `None` unless `peers` names every member and no one else.
    #[must_use]
    pub fn new(epoch: Epoch, committee: Committee, peers: BTreeMap<NodeId, Peer>) -> Option<Self> {
        peers
            .keys()
            .copied()
            .eq(committee.members())
            .then_some(Self {
                epoch,
                committee,
                peers,
                turn: None,
            })
    }

    /// The same, from which on the level that the shard does commands by goes on
    /// as `turn` says.
    #[must_use]
    pub fn turning(self, turn: Turn) -> Self {
        Self {
            turn: Some(turn),
            ..self
        }
    }

    /// How the level that the shard does commands by goes on, if it does.
    #[must_use]
    pub const fn turn(&self) -> Option<Turn> {
        self.turn
    }

    /// The epoch it starts.
    #[must_use]
    pub const fn epoch(&self) -> Epoch {
        self.epoch
    }

    /// The committee of that epoch.
    #[must_use]
    pub const fn committee(&self) -> &Committee {
        &self.committee
    }

    /// Where each member of that committee listens, and the key it
    /// proves itself with.
    #[must_use]
    pub const fn peers(&self) -> &BTreeMap<NodeId, Peer> {
        &self.peers
    }

    /// Checks that `committee`, which decides `epoch`, can hand the shard
    /// on so: that it starts the epoch after, with fresh keys for all seats
    /// but as many as may be faulty (`carried` in `specs/tenure`). Whoever
    /// gathered the keys of the committee before then still lacks a member
    /// for any certificate of the next.
    ///
    /// # Errors
    ///
    /// [`Rejection::OtherEpoch`] and [`Rejection::Carried`].
    pub fn renews(&self, committee: &Committee, epoch: Epoch) -> Result<(), Rejection> {
        if epoch.next() != Some(self.epoch) {
            return Err(Rejection::OtherEpoch(self.epoch, epoch));
        }
        committee.renewed(&self.committee)
    }

    /// The bytes that name it, after the domain and [`CHANGE`].
    fn statement(&self) -> Vec<u8> {
        let mut bytes = Vec::new();
        // Writing to a vector does not fail, and a committee holds fewer
        // members than a `u32` counts.
        let _written = self.encode(&mut bytes);
        bytes
    }

    /// What a member of the committee before signs, in `domain`, to
    /// consent to it.
    pub(crate) fn signed(&self, domain: Domain) -> Vec<u8> {
        [domain.as_bytes().as_slice(), CHANGE, &self.statement()].concat()
    }

    /// Writes the epoch, `u64`, the committee, each member's peer, in the
    /// committee's order, and then how the level goes on, `u8`: 0 not at all, or
    /// the number of the [`Turn`].
    ///
    /// # Errors
    ///
    /// When `out` fails, or the committee is too large for its prefix.
    pub fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        out.write_all(&self.epoch.get().to_le_bytes())?;
        self.committee.encode(out)?;
        // In the committee's order, so each peer needs no id of its own.
        self.peers.values().try_for_each(|peer| {
            let mut bytes = Vec::new();
            peer.encode(&mut bytes);
            out.write_all(&bytes)
        })?;
        out.write_all(&[self.turn.map_or(STAYS, Turn::number)])
    }

    /// Reads what [`Change::encode`] wrote.
    ///
    /// # Errors
    ///
    /// When the bytes end early, or a part does not parse.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let epoch = Epoch::new(reader.read()?);
        let committee = Committee::decode(reader)?;
        let peers = committee
            .members()
            .map(|node| Ok((node, Peer::decode(reader)?)))
            .collect::<Result<_, DecodeError>>()?;
        let turn = match reader.read::<u8>()? {
            STAYS => None,
            number => Some(Turn::of_number(number).ok_or(DecodeError::Tag(number))?),
        };
        Ok(Self {
            epoch,
            committee,
            peers,
            turn,
        })
    }
}

/// One member's consent to a [`Change`]: its signature, in the domain of
/// the epoch the change ends.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endorsement {
    signer: NodeId,
    signature: Signature,
}

impl Endorsement {
    /// `signer`, which signs with `key`, consents to `change` in `domain`.
    #[must_use]
    pub fn sign(key: &SigningKey, domain: Domain, signer: NodeId, change: &Change) -> Self {
        Self {
            signer,
            signature: key.sign(&change.signed(domain)),
        }
    }

    /// `signature`, which `signer` claims as its own: a certificate that
    /// holds it checks the claim.
    #[must_use]
    pub const fn new(signer: NodeId, signature: Signature) -> Self {
        Self { signer, signature }
    }

    /// Who signed it.
    #[must_use]
    pub const fn signer(&self) -> NodeId {
        self.signer
    }

    /// The signature.
    #[must_use]
    pub const fn signature(&self) -> &Signature {
        &self.signature
    }

    /// Checks that its signer, a member of `committee`, consents to
    /// `change` in `domain`.
    ///
    /// # Errors
    ///
    /// When the signer is not a member, or the signature is not its.
    pub fn verify(
        &self,
        committee: &Committee,
        domain: Domain,
        change: &Change,
    ) -> Result<(), Rejection> {
        committee.check(self.signer, &change.signed(domain), &self.signature)
    }

    /// Writes the signer, then the signature.
    ///
    /// # Errors
    ///
    /// When `out` fails.
    pub fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        put_node(out, self.signer)?;
        put_signature(out, &self.signature)
    }

    /// Reads what [`Endorsement::encode`] wrote.
    ///
    /// # Errors
    ///
    /// When the bytes end early, or the signature does not parse.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let signer = read_node(reader)?;
        Ok(Self::new(signer, read_signature(reader)?))
    }
}

/// What a signature on a member's next key is over, after the domain.
const NEXT: &[u8] = b"oleaph-bft next key";

/// What a member votes in with a key it posts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[non_exhaustive]
pub enum Tenure {
    /// The shard's epoch after the one the key is posted in.
    Next,
    /// The first epoch of the shard a split makes of the span as it is in
    /// this epoch of the span: were the new shard to know the member by the
    /// key it votes with here, that would be gone once the committee here
    /// goes on.
    Heir(oleaph_shard::Epoch),
    /// The first epoch of the shard that the committee founds in this
    /// [round](crate::Founding::round), for the same reason.
    Founder(u64),
}

impl Tenure {
    fn encode(self, out: &mut dyn Write) -> io::Result<()> {
        match self {
            Self::Next => out.write_all(&[0]),
            Self::Heir(span) => {
                out.write_all(&[1])?;
                out.write_all(&span.get().to_le_bytes())
            }
            Self::Founder(round) => {
                out.write_all(&[2])?;
                out.write_all(&round.to_le_bytes())
            }
        }
    }

    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.read::<u8>()? {
            0 => Ok(Self::Next),
            1 => Ok(Self::Heir(oleaph_shard::Epoch::new(reader.read()?))),
            2 => Ok(Self::Founder(reader.read()?)),
            tag => Err(DecodeError::Tag(tag)),
        }
    }
}

/// The release of Oleaph that a member runs.
///
/// It says so to the other members along with its next key. Once they all know
/// the next level, the committee may go on to it, and from then on no member
/// goes back to the release before alone. So a member may
/// [wait](Self::told_from) until it ran a while.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Running {
    release: Release,
    from: Time,
}

impl Running {
    /// `release`, which the member says at once.
    #[must_use]
    pub const fn new(release: Release) -> Self {
        Self {
            release,
            from: Time::ZERO,
        }
    }

    /// The same release, of which the member says nothing before `from`: until
    /// then it says that it runs the one before.
    #[must_use]
    pub const fn told_from(self, from: Time) -> Self {
        Self { from, ..self }
    }

    /// The release it runs.
    #[must_use]
    pub const fn release(self) -> Release {
        self.release
    }

    /// The release that it says at `now` it runs, where the shard is on
    /// `heading`. While the level is held, it says none that knows a later one,
    /// so that after the shard went back, its node may too.
    pub(crate) fn told(self, now: Time, heading: Heading) -> Release {
        if heading.pace() != Pace::ByItself {
            Release::of(heading.course().level())
        } else if now < self.from {
            self.release.before()
        } else {
            self.release
        }
    }
}

impl Default for Running {
    fn default() -> Self {
        Self::new(Release::OURS)
    }
}

/// A key a member is to vote with in another [`Tenure`] than its own, and the
/// release it runs.
///
/// It signs them with the key it votes with now, and with that one, so that no
/// member passes another's key off as its own. It posts it in the shard's blocks, with an
/// [`Order::Next`](crate::Order::Next), before the committee consents to
/// the change, or the split, that names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NextKey {
    tenure: Tenure,
    key: VerifyingKey,
    release: Release,
    posted: Endorsement,
    held: Signature,
}

impl NextKey {
    /// `signer`, which votes with `now` in `domain` and runs `release`, votes
    /// with `next` in `tenure`.
    #[must_use]
    pub fn sign(
        now: &SigningKey,
        domain: Domain,
        (signer, release): (NodeId, Release),
        (tenure, next): (Tenure, &SigningKey),
    ) -> Self {
        let key = next.verifying_key();
        let statement = Self::statement((domain, signer), tenure, (&key, release));
        Self {
            tenure,
            key,
            release,
            posted: Endorsement::new(signer, now.sign(&statement)),
            held: next.sign(&statement),
        }
    }

    /// Whose key it is.
    #[must_use]
    pub const fn member(&self) -> NodeId {
        self.posted.signer()
    }

    /// What it votes in with it.
    #[must_use]
    pub const fn tenure(&self) -> Tenure {
        self.tenure
    }

    /// The key.
    #[must_use]
    pub const fn key(&self) -> &VerifyingKey {
        &self.key
    }

    /// The release its member says it runs.
    #[must_use]
    pub const fn release(&self) -> Release {
        self.release
    }

    /// Checks that a member of `committee` posted it, in `domain`, holds
    /// it, and that no member votes with it now.
    ///
    /// # Errors
    ///
    /// When the signer is not a member, a signature is not its, or a
    /// member votes with the key already.
    pub fn verify(&self, committee: &Committee, domain: Domain) -> Result<(), Rejection> {
        let member = self.member();
        let used = |other| committee.key(other) == Some(&self.key);
        if committee.members().any(used) {
            return Err(Rejection::Unposted(member));
        }
        let statement = Self::statement((domain, member), self.tenure, (&self.key, self.release));
        committee.check(member, &statement, self.posted.signature())?;
        if self.key.verify(&statement, &self.held) {
            Ok(())
        } else {
            Err(Rejection::Forged(member))
        }
    }

    /// What `member`, which runs `release`, signs, in `domain`, to post `key`
    /// for `tenure`.
    fn statement(
        (domain, member): (Domain, NodeId),
        tenure: Tenure,
        (key, release): (&VerifyingKey, Release),
    ) -> Vec<u8> {
        let mut bytes = [domain.as_bytes().as_slice(), NEXT].concat();
        // Writing to a vector does not fail.
        let _member = put_node(&mut bytes, member);
        let _tenure = tenure.encode(&mut bytes);
        let _key = put_key(&mut bytes, key);
        bytes.extend_from_slice(&release.newest().get().to_le_bytes());
        bytes
    }

    /// Writes the tenure, the key, the newest level its member's release knows,
    /// `u32`, whose it is, and the signatures of the member's key of now and of
    /// the key itself.
    ///
    /// # Errors
    ///
    /// When `out` fails.
    pub fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        self.tenure.encode(out)?;
        put_key(out, &self.key)?;
        out.write_all(&self.release.newest().get().to_le_bytes())?;
        self.posted.encode(out)?;
        put_signature(out, &self.held)
    }

    /// Reads what [`NextKey::encode`] wrote.
    ///
    /// # Errors
    ///
    /// When the bytes end early, or a part does not parse.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let tenure = Tenure::decode(reader)?;
        let key = read_key(reader)?;
        let newest = Level::new(reader.read()?).ok_or(DecodeError::Invalid)?;
        let posted = Endorsement::decode(reader)?;
        let held = read_signature(reader)?;
        Ok(Self {
            tenure,
            key,
            release: Release::of(newest),
            posted,
            held,
        })
    }
}

/// Members' signatures on one statement, at most one each: a quorum of
/// them is what it takes for a committee to say something.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Signatures(BTreeMap<NodeId, Signature>);

impl Signatures {
    /// `signatures`, each the one its signer claims as its own; a later
    /// one of a signer replaces an earlier.
    #[must_use]
    pub fn new(signatures: impl IntoIterator<Item = (NodeId, Signature)>) -> Self {
        Self(signatures.into_iter().collect())
    }

    /// Checks that a quorum of `committee` signed `statement`.
    ///
    /// # Errors
    ///
    /// When a signer is not a member, a signature is not its signer's,
    /// or the signers are fewer than a quorum.
    pub fn verify(&self, committee: &Committee, statement: &[u8]) -> Result<(), Rejection> {
        let need = committee.quorum();
        let have = self.0.len();
        if have < need {
            return Err(Rejection::Short { have, need });
        }
        self.0
            .iter()
            .try_for_each(|(signer, signature)| committee.check(*signer, statement, signature))
    }

    /// The signature `signer` claims as its own, if there is one.
    #[must_use]
    pub fn of(&self, signer: NodeId) -> Option<&Signature> {
        self.0.get(&signer)
    }

    /// Takes in those of `others` it has none of the signer of, and that
    /// members of `committee` made on `statement`.
    pub(crate) fn gather(&mut self, others: &Self, committee: &Committee, statement: &[u8]) {
        for (signer, signature) in &others.0 {
            if !self.0.contains_key(signer)
                && committee.check(*signer, statement, signature).is_ok()
            {
                drop(self.0.insert(*signer, signature.clone()));
            }
        }
    }

    /// The members the signatures are of.
    pub(crate) fn signers(&self) -> impl Iterator<Item = NodeId> + '_ {
        self.0.keys().copied()
    }

    /// Whether it has fewer signatures than `others`.
    pub(crate) fn fewer(&self, others: &Self) -> bool {
        self.0.len() < others.0.len()
    }

    /// Whether it has a signature of every signer of `others`.
    pub(crate) fn covers(&self, others: &Self) -> bool {
        others.0.keys().all(|signer| self.0.contains_key(signer))
    }

    /// Writes the count, `u32`, then each signer and signature, in
    /// signer order.
    ///
    /// # Errors
    ///
    /// When `out` fails, or there are more than a `u32` counts.
    pub fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        put_count(out, self.0.len())?;
        self.0.iter().try_for_each(|(signer, signature)| {
            put_node(out, *signer)?;
            put_signature(out, signature)
        })
    }

    /// Reads what [`Signatures::encode`] wrote.
    ///
    /// # Errors
    ///
    /// When the bytes end early, a signature does not parse, or the
    /// signers are out of order or repeat.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let count = read_count(reader)?;
        let mut signatures = BTreeMap::new();
        for _ in 0..count {
            let signer = read_node(reader)?;
            if signatures
                .last_key_value()
                .is_some_and(|(last, _): (&NodeId, _)| *last >= signer)
            {
                return Err(DecodeError::Invalid);
            }
            drop(signatures.insert(signer, read_signature(reader)?));
        }
        Ok(Self(signatures))
    }
}

/// A [`Change`] with the consent of a quorum of the committee it follows:
/// what it takes to end an epoch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangeCertificate {
    change: Change,
    signatures: Signatures,
}

impl ChangeCertificate {
    /// `change`, with `endorsements`.
    #[must_use]
    pub fn new(change: Change, endorsements: impl IntoIterator<Item = Endorsement>) -> Self {
        let signatures = Signatures::new(
            endorsements
                .into_iter()
                .map(|endorsement| (endorsement.signer, endorsement.signature)),
        );
        Self { change, signatures }
    }

    /// The change.
    #[must_use]
    pub const fn change(&self) -> &Change {
        &self.change
    }

    /// The epoch it starts.
    #[must_use]
    pub const fn epoch(&self) -> Epoch {
        self.change.epoch
    }

    /// The committee of that epoch.
    #[must_use]
    pub const fn committee(&self) -> &Committee {
        &self.change.committee
    }

    /// Where each member of that committee is.
    pub fn peers(&self) -> impl Iterator<Item = (NodeId, Peer)> + '_ {
        self.change
            .peers
            .iter()
            .map(|(node, peer)| (*node, peer.clone()))
    }

    /// Checks that a quorum of the committee of `now` consents to the change,
    /// and that it is one the committee can make.
    ///
    /// # Errors
    ///
    /// As [`Change::renews`], or when a signer is not a member, a
    /// signature is not its signer's, or the signers are fewer than a
    /// quorum.
    pub fn verify(&self, now: &Vouchers) -> Result<(), Rejection> {
        self.change.renews(now.committee(), now.epoch())?;
        self.signatures
            .verify(now.committee(), &self.change.signed(now.domain()))
    }

    /// Writes the change, then its signatures.
    ///
    /// # Errors
    ///
    /// When `out` fails, or a part is too long for its prefix.
    pub fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        self.change.encode(out)?;
        self.signatures.encode(out)
    }

    /// Reads what [`ChangeCertificate::encode`] wrote.
    ///
    /// # Errors
    ///
    /// When the bytes end early, or a part does not parse.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let change = Change::decode(reader)?;
        let signatures = Signatures::decode(reader)?;
        Ok(Self { change, signatures })
    }
}

#[cfg(test)]
mod tests {
    use oleaph_levels::{Course, Heading, Level, Pace, Release};
    use std::collections::BTreeMap;
    use std::net::SocketAddr;

    use oleaph_consensus::{NodeId, Peer};
    use oleaph_crypto::{Algorithm, SigningKey};

    use oleaph_shard::ShardId;

    use oleaph_codec::{DecodeError, Reader, put_bytes};

    use super::Running;
    use super::{
        Change, ChangeCertificate, Committee, Domain, Endorsement, NextKey, Signatures, Tenure,
        Unfit, Vouchers,
    };
    use crate::fixture::{self, DOMAIN, change_to, key, key_in, keyed};
    use crate::rejection::Rejection;
    use crate::view::{Epoch, Time};
    use crate::wire::{put_count, put_key, put_node};

    fn committee(size: u64) -> Committee {
        let members = (1..=size)
            .map(|id| {
                let seed = [u8::try_from(id).unwrap(); 32];
                let key = SigningKey::from_seed(Algorithm::MlDsa65, seed).verifying_key();
                (NodeId::new(id.saturating_mul(10)), key)
            })
            .collect::<BTreeMap<_, _>>();
        Committee::new(members).unwrap()
    }

    #[test]
    fn a_member_tells_of_its_release_only_once_it_ran_a_while() {
        let second = Release::of(Level::FIRST.next());
        let running = Running::new(second).told_from(Time::new(5));
        assert_eq!(running.release(), second);
        let on = Heading::new(Course::settled_on(Level::FIRST));
        assert_eq!(running.told(Time::new(4), on), Release::of(Level::FIRST));
        assert_eq!(running.told(Time::new(5), on), second);
        assert_eq!(Running::new(second).told(Time::new(0), on), second);
        let held = running.told(Time::new(5), on.at(Pace::Held));
        assert_eq!(held, Release::of(Level::FIRST), "its node may go back");
    }

    #[test]
    fn vouchers_are_named_by_their_domain_and_each_members_id_and_key() {
        let vouchers = fixture::vouchers();
        assert_eq!(vouchers.name(), fixture::vouchers().name(), "alike");
        let members = |ids: [u64; 4], keys: [u64; 4]| {
            let keys = keys.map(|node| key(node).verifying_key());
            let members = ids.map(NodeId::new).into_iter().zip(keys).collect();
            Vouchers::new(Epoch::FIRST, Committee::new(members).unwrap(), DOMAIN)
        };
        assert_eq!(vouchers, members([1, 2, 3, 4], [1, 2, 3, 4]));
        let others = [
            Vouchers::new(Epoch::FIRST, fixture::committee(), Domain::new([2; 32])),
            members([1, 2, 3, 5], [1, 2, 3, 4]),
            members([1, 2, 3, 4], [1, 2, 3, 5]),
        ];
        for other in others {
            assert_ne!(vouchers.name(), other.name(), "{other:?}");
        }
    }

    #[test]
    fn a_domain_reads_as_it_shows() {
        let domain = Domain::new([0xab; 32]);
        let shown = domain.to_string();
        assert_eq!(shown, "ab".repeat(32), "hex");
        assert_eq!(Domain::parse(&shown), Ok(domain), "back");
        assert_eq!(
            Domain::parse(&shown.to_uppercase()),
            Ok(domain),
            "either case"
        );
        for wrong in ["", "ab", &"ab".repeat(33), &"zz".repeat(32)] {
            assert_eq!(Domain::parse(wrong), Err(super::InvalidDomain), "{wrong}");
        }
    }

    #[test]
    fn sizes_tolerate_a_third() {
        let four = committee(4);
        assert_eq!(four.size(), 4, "size");
        assert_eq!(four.faults(), 1, "faults");
        assert_eq!(four.quorum(), 3, "quorum");
        assert_eq!(committee(7).faults(), 2, "faults of seven");
    }

    #[test]
    fn a_committee_knows_its_members_and_has_one_at_least() {
        let four = committee(4);
        assert!(four.key(NodeId::new(20)).is_some(), "a member");
        assert!(four.key(NodeId::new(25)).is_none(), "a stranger");
        assert_eq!(four.members().count(), 4, "members");
        assert_eq!(Committee::new(BTreeMap::new()), Err(Unfit::Empty), "nobody");
    }

    #[test]
    fn a_change_needs_a_quorum_of_the_committee_it_follows() {
        let four = fixture::committee();
        let change = change_to(1, &[1, 2, 3]);
        assert_eq!(
            change.verify(&Vouchers::new(Epoch::FIRST, four.clone(), DOMAIN)),
            Ok(()),
            "valid"
        );
        assert_eq!(
            change.verify(&Vouchers::new(Epoch::new(1), four.clone(), DOMAIN)),
            Err(Rejection::OtherEpoch(Epoch::new(1), Epoch::new(1))),
            "not the epoch after"
        );
        assert_eq!(
            change.verify(&Vouchers::new(
                Epoch::FIRST,
                four.clone(),
                Domain::new([7; 32])
            )),
            Err(Rejection::Forged(NodeId::new(1))),
            "another domain"
        );
        let two: Vec<_> = (1..=2)
            .map(|node| Endorsement::sign(&key(node), DOMAIN, NodeId::new(node), change.change()))
            .collect();
        let short = ChangeCertificate::new(change.change().clone(), two);
        assert_eq!(
            short.verify(&Vouchers::new(Epoch::FIRST, four.clone(), DOMAIN)),
            Err(Rejection::Short { have: 2, need: 3 }),
            "two of four"
        );
        let mut endorsements: Vec<_> = (1..=2)
            .map(|node| Endorsement::sign(&key(node), DOMAIN, NodeId::new(node), change.change()))
            .collect();
        endorsements.push(Endorsement::sign(
            &key(9),
            DOMAIN,
            NodeId::new(9),
            change.change(),
        ));
        assert_eq!(endorsements[2].signer(), NodeId::new(9), "its signer");
        let stranger = ChangeCertificate::new(change.change().clone(), endorsements);
        assert_eq!(
            stranger.verify(&Vouchers::new(Epoch::FIRST, four, DOMAIN)),
            Err(Rejection::Stranger(NodeId::new(9))),
            "a stranger"
        );
        assert_eq!(change.committee().size(), 3, "three");
        assert_eq!(Epoch::new(u64::MAX).next(), None, "the last epoch");
        assert_eq!(Epoch::new(4).to_string(), "epoch 4", "named");
    }

    #[test]
    fn every_epoch_signs_in_a_domain_of_its_own() {
        let one = change_to(1, &[1, 2, 3]);
        let other = change_to(1, &[1, 2, 4]);
        let next = DOMAIN.next(one.change());
        assert_ne!(next, DOMAIN, "not the one before");
        assert_ne!(next, DOMAIN.next(other.change()), "another committee");
        assert_ne!(next, next.next(one.change()), "the same change again");
    }

    #[test]
    fn changes_round_trip() {
        let change = change_to(1, &[1, 2, 3]);
        let mut bytes = Vec::new();
        change.encode(&mut bytes).unwrap();
        let mut reader = Reader::new(&bytes);
        assert_eq!(ChangeCertificate::decode(&mut reader), Ok(change), "same");
        assert_eq!(reader.finish(), Ok(()), "all of it");
        let mut empty = Vec::new();
        put_count(&mut empty, 0).unwrap();
        assert_eq!(
            Committee::decode(&mut Reader::new(&empty)),
            Err(DecodeError::Invalid),
            "nobody"
        );
        let mut twice = Vec::new();
        put_count(&mut twice, 2).unwrap();
        for _ in 0..2 {
            put_node(&mut twice, NodeId::new(1)).unwrap();
            twice.push(key(1).verifying_key().algorithm().id());
            put_bytes(&mut twice, key(1).verifying_key().as_bytes()).unwrap();
        }
        assert_eq!(
            Committee::decode(&mut Reader::new(&twice)),
            Err(DecodeError::Invalid),
            "a member twice"
        );
        let mut shared = Vec::new();
        put_count(&mut shared, 2).unwrap();
        for node in 1..=2 {
            put_node(&mut shared, NodeId::new(node)).unwrap();
            shared.push(key(1).verifying_key().algorithm().id());
            put_bytes(&mut shared, key(1).verifying_key().as_bytes()).unwrap();
        }
        assert_eq!(
            Committee::decode(&mut Reader::new(&shared)),
            Err(DecodeError::Invalid),
            "two members, one key"
        );
    }

    #[test]
    fn one_key_counts_as_one_replica_only() {
        let members = |keys: &[(u64, u64)]| -> BTreeMap<NodeId, _> {
            keys.iter()
                .map(|(node, seed)| (NodeId::new(*node), key(*seed).verifying_key()))
                .collect()
        };
        assert_eq!(
            Committee::new(members(&[(1, 1), (2, 2), (3, 1), (4, 4)])),
            Err(Unfit::SharedKey(NodeId::new(1), NodeId::new(3))),
            "the first holder and the second"
        );
        assert!(
            Committee::new(members(&[(1, 1), (2, 2), (3, 3), (4, 4)])).is_ok(),
            "four keys"
        );
    }

    #[test]
    fn only_keys_a_quantum_computer_cannot_break_vote() {
        let classical = |algorithm| SigningKey::from_seed(algorithm, [2; 32]).verifying_key();
        for algorithm in [
            Algorithm::Ed25519,
            Algorithm::EcdsaP256,
            Algorithm::EcdsaSecp256k1,
        ] {
            let members = BTreeMap::from([
                (NodeId::new(1), key(1).verifying_key()),
                (NodeId::new(2), classical(algorithm)),
            ]);
            assert_eq!(
                Committee::new(members),
                Err(Unfit::Classical(NodeId::new(2), algorithm)),
                "{algorithm:?}"
            );
        }
        let mut written = Vec::new();
        let ed25519 = classical(Algorithm::Ed25519);
        put_count(&mut written, 1).unwrap();
        put_node(&mut written, NodeId::new(1)).unwrap();
        put_key(&mut written, &ed25519).unwrap();
        assert_eq!(
            Committee::decode(&mut Reader::new(&written)),
            Err(DecodeError::Invalid),
            "nor read back"
        );
    }

    #[test]
    fn every_member_has_a_seat_with_the_key_it_votes_with() {
        let committee = fixture::committee();
        let seated: Vec<_> = committee.seats().collect();
        let nodes: Vec<_> = seated.iter().map(|(node, _)| *node).collect();
        assert_eq!(nodes, [1, 2, 3, 4].map(NodeId::new));
        for (node, key) in seated {
            assert_eq!(committee.key(node), Some(key.key()));
        }
    }

    #[test]
    fn a_change_names_where_every_member_is_and_no_one_else() {
        let committee = fixture::committee();
        let change = |members: &[u64]| {
            Change::new(Epoch::new(1), committee.clone(), fixture::peers(members))
        };
        let named = change(&[1, 2, 3, 4]).unwrap();
        assert_eq!(
            named.peers(),
            &fixture::peers(&[1, 2, 3, 4]),
            "every member"
        );
        assert_eq!(change(&[1, 2, 3]), None, "one missing");
        assert_eq!(change(&[1, 2, 3, 4, 5]), None, "one more");
        // Where a member listens is signed with the committee.
        let elsewhere = Change::new(
            Epoch::new(1),
            committee,
            fixture::peers(&[1, 2, 3, 4])
                .into_iter()
                .map(|(node, peer)| {
                    let addr = SocketAddr::from(([10, 0, 0, 1], peer.addr().port()));
                    (node, Peer::new(addr, peer.key().clone()))
                })
                .collect(),
        )
        .unwrap();
        assert_ne!(
            named.signed(DOMAIN),
            elsewhere.signed(DOMAIN),
            "the addresses signed"
        );
    }

    #[test]
    fn a_change_a_quorum_signed_names_the_same_peers() {
        let certificate = change_to(1, &[1, 2, 3, 4]);
        let peers: BTreeMap<_, _> = certificate.peers().collect();
        assert_eq!(&peers, certificate.change().peers());
        assert_eq!(peers.len(), 4);
    }

    #[test]
    fn domains_are_their_bytes() {
        assert_eq!(Domain::new([3; 32]).as_bytes(), &[3; 32], "bytes");
    }

    #[test]
    fn a_domain_names_its_shard_and_its_committee() {
        let four = committee(4);
        let first = Domain::of(ShardId::new(1), &four);
        assert_eq!(first, Domain::of(ShardId::new(1), &committee(4)), "fixed");
        assert_ne!(first, Domain::of(ShardId::new(2), &four), "another shard");
        assert_ne!(
            first,
            Domain::of(ShardId::new(1), &committee(5)),
            "another committee"
        );
    }

    //= docs/bft.md#change-the-committee
    //# No more members than the faults it survives may keep their old vote key.
    #[test]
    fn a_change_lets_no_more_seats_keep_their_key_than_may_be_faulty() {
        let now = fixture::committee();
        let to = |next: Committee| {
            Change::new(Epoch::new(1), next, fixture::peers(&[1, 2, 3, 4])).unwrap()
        };
        let made = |next| to(next).renews(&now, Epoch::FIRST);
        assert_eq!(made(keyed([1, 1, 1, 1])), Ok(()), "all fresh");
        assert_eq!(made(keyed([1, 1, 1, 0])), Ok(()), "one of four");
        let refused = Err(Rejection::Carried { have: 2, most: 1 });
        assert_eq!(made(keyed([1, 1, 0, 0])), refused);
        // Whoever holds it: a key is the same under another id.
        let mut swapped = BTreeMap::new();
        for (node, by) in [
            (1, key(2)),
            (2, key(1)),
            (3, key_in(1, 3)),
            (4, key_in(1, 4)),
        ] {
            let _new = swapped.insert(NodeId::new(node), by.verifying_key());
        }
        assert_eq!(made(Committee::new(swapped).unwrap()), refused);
        // A quorum's consent does not make it another.
        let change = to(keyed([1, 1, 0, 0]));
        let signed =
            [1, 2, 3].map(|node| Endorsement::sign(&key(node), DOMAIN, NodeId::new(node), &change));
        let certificate = ChangeCertificate::new(change, signed);
        assert_eq!(
            certificate.verify(&Vouchers::new(Epoch::FIRST, now.clone(), DOMAIN)),
            refused
        );
    }

    #[test]
    fn a_key_posted_counts_for_the_one_tenure_of_its_member_in_the_epoch_it_names() {
        let four = fixture::committee();
        let (first, tenure) = (NodeId::new(1), Tenure::Next);
        let next = key_in(1, 1);
        let posted = NextKey::sign(&key(1), DOMAIN, (first, Release::OURS), (tenure, &next));
        assert_eq!(posted.verify(&four, DOMAIN), Ok(()), "its own");
        let forged = Err(Rejection::Forged(first));
        let elsewhere = Domain::new([7; 32]);
        assert_eq!(posted.verify(&four, elsewhere), forged, "another epoch");
        let mut heir = posted.clone();
        heir.tenure = Tenure::Heir(oleaph_shard::Epoch::new(0));
        assert_eq!(heir.verify(&four, DOMAIN), forged, "another tenure");
        let mut other = posted.clone();
        other.key = key_in(2, 1).verifying_key();
        assert_eq!(other.verify(&four, DOMAIN), forged, "another key");
        // The second posts the first's key: it does not hold it.
        let mut taken = NextKey::sign(
            &key(2),
            DOMAIN,
            (NodeId::new(2), Release::OURS),
            (tenure, &next),
        );
        taken.held = posted.held;
        let refused = Err(Rejection::Forged(NodeId::new(2)));
        assert_eq!(taken.verify(&four, DOMAIN), refused, "another member's");
    }

    #[test]
    fn a_signature_is_found_by_who_claims_it() {
        let signature = key(1).sign(b"said");
        let signed = Signatures::new([(NodeId::new(1), signature.clone())]);
        assert_eq!(signed.of(NodeId::new(1)), Some(&signature));
        assert_eq!(signed.of(NodeId::new(2)), None);
    }
}
