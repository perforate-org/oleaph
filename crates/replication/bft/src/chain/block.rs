//! Blocks of commands, and a ranked proposer's proposal of one.

use std::collections::BTreeMap;
use std::hash::{BuildHasher as _, RandomState};
use std::io::{self, Write};
use std::sync::atomic::{AtomicU64, Ordering};

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_consensus::NodeId;
use oleaph_crypto::{Broken, Chain, Principal, Signature, SigningKey, Trust};
use oleaph_shard::Shard;

use crate::chain::evidence::Equivocation;
use crate::chain::vote::{BlockId, Introduction, Introductions, Justify, Seal, Sign};
use crate::committee::{
    Change, ChangeCertificate, Committee, Division, Domain, Endorsement, Ranking,
};
use crate::rejection::Rejection;
use crate::view::{Rank, Time, View};
use crate::wire::{
    put_chain, put_commands, put_count, put_signature, put_view, read_chain, read_commands,
    read_count, read_signature, read_view,
};

/// Forgets the blocks of `blocks` that can no longer matter once
/// `through`, of `view`, is decided: those of its view or earlier, other
/// than `through` itself, where a chain walk back now stops. Its
/// ancestors are decided, and every other block of those views lost.
pub(crate) fn prune(blocks: &mut BTreeMap<BlockId, Block>, through: BlockId, view: View) {
    blocks.retain(|id, block| *id == through || block.view() > view);
}

/// The key derivation context of block ids. Fixed forever.
const ID_CONTEXT: &str = "oleaph 2026-11 bft block id";

/// Commands proposed in a view by the proposer of a rank.
///
/// It extends the block of the view before that its certificate
/// notarizes: the parent. Blocks chain by their parents back to genesis,
/// a block in every view.
///
/// The commands are opaque here: the shard above decides what they mean,
/// and applies them in the order their blocks commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Block {
    view: View,
    rank: Rank,
    justify: Justify,
    time: Time,
    commands: Vec<Vec<u8>>,
    id: BlockId,
}

impl Block {
    /// The block of `commands` in `view`, by its proposer of `rank`,
    /// extending the block `justify` notarizes, proposed at `time` by its
    /// proposer's clock.
    #[must_use]
    pub fn new(
        (view, rank): (View, Rank),
        justify: Justify,
        time: Time,
        commands: Vec<Vec<u8>>,
    ) -> Self {
        let id = id((view, rank), &justify, time, &commands);
        Self {
            view,
            rank,
            justify,
            time,
            commands,
            id,
        }
    }

    /// The block of `commands` in `view`, at the start of time.
    #[cfg(test)]
    pub(crate) fn untimed(view: View, justify: Justify, commands: Vec<Vec<u8>>) -> Self {
        Self::new((view, Rank::TOP), justify, Time::ZERO, commands)
    }

    /// When its proposer proposed it, by the proposer's clock: no later than
    /// [`DRIFT`](crate::DRIFT) past the clock of any correct replica that
    /// notarized it, but maybe earlier than its parent.
    #[must_use]
    pub const fn time(&self) -> Time {
        self.time
    }

    /// Its id.
    #[must_use]
    pub const fn id(&self) -> BlockId {
        self.id
    }

    /// The view it is proposed in.
    #[must_use]
    pub const fn view(&self) -> View {
        self.view
    }

    /// The rank of its proposer in its view.
    #[must_use]
    pub const fn rank(&self) -> Rank {
        self.rank
    }

    /// The certificate of its parent.
    #[must_use]
    pub const fn justify(&self) -> &Justify {
        &self.justify
    }

    /// Its parent's id.
    #[must_use]
    pub const fn parent(&self) -> BlockId {
        self.justify.block()
    }

    /// Its commands, in order.
    #[must_use]
    pub fn commands(&self) -> &[Vec<u8>] {
        &self.commands
    }

    pub(crate) fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        put_view(out, self.view)?;
        out.write_all(&[self.rank.get()])?;
        self.justify.encode(out)?;
        out.write_all(&self.time.get().to_le_bytes())?;
        put_commands(out, &self.commands)
    }

    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let view = read_view(reader)?;
        let rank = Rank::new(reader.read()?).ok_or(DecodeError::Invalid)?;
        let justify = Justify::decode(reader)?;
        let time = Time::new(reader.read()?);
        Ok(Self::new(
            (view, rank),
            justify,
            time,
            read_commands(reader)?,
        ))
    }
}

/// What one command of a block asks: a command for the shard, alone or
/// with the grounds for it, the change of committee that ends the epoch,
/// or an amendment to the shard's terms.
///
/// It encodes as a tag byte, then the [`SignedIngress`]; the change
/// certificate; the grounds, `u32` length prefixed, and the signed
/// ingress; or the amendment's bytes, to the end.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Order {
    /// A command for the shard above, which decides what it means, as a
    /// client submitted and signed it.
    Command(SignedIngress),
    /// A committee change, which ends the epoch at the block that holds
    /// it once the committee admits it.
    Change(ChangeCertificate),
    /// A command for the shard, with the bytes of the
    /// [`Grounds`](crate::Grounds) its decision needs: proofs from other
    /// shards, which anyone may attach, so the client's signature does
    /// not cover them. The ledger reads them as it applies the command.
    Grounded(SignedIngress, Vec<u8>),
    /// The bytes of an [`AmendmentCertificate`](crate::AmendmentCertificate)
    /// to the shard's [`Terms`](crate::Terms), which the ledger reads and
    /// makes once it finds a quorum of the committee of the block's epoch
    /// signed it.
    Amend(Vec<u8>),
    /// The bytes of a [`Listed`](crate::Listed): proofs of what the
    /// registry the shard's terms follow lists for it, which the ledger
    /// takes once they check against the registry's committee.
    List(Vec<u8>),
    /// One member's endorsement of a committee change. The core gathers
    /// the endorsements of the decided blocks, each member's latest, and
    /// once a quorum endorse one change, offers the change, with their
    /// signatures, as a [`Order::Change`].
    Endorse(Change, Endorsement),
    /// One member's endorsement of a split of the shard's span. The core
    /// gathers them as it gathers endorsements of a change, each member's
    /// latest, for whoever records the split in the registry.
    Divide(Division, Endorsement),
    /// One step of an import of keys into the shard, as its sender
    /// submitted and signed it: the ingress's command is the
    /// [`ImportStep`](crate::ImportStep) as it encodes. The bytes are the
    /// [`Grounds`](crate::Grounds) a settle needs, which anyone may attach
    /// as to [`Order::Grounded`]; any other step needs none.
    Import(SignedIngress, Vec<u8>),
    /// A member's introduction of the LMS key it will sign its votes
    /// and proposals with, once a decided block holds it
    /// ([`Ballot`](crate::Ballot)).
    Introduce(Introduction),
    /// Proof that a member sealed two blocks in one view, which counts
    /// its turn there missed once a decided block holds it.
    Equivocate(Equivocation),
    /// Commands for the shard, as one client submitted and signed them
    /// together; each applies as a [`Order::Command`] does.
    Batch(SignedBatch),
}

const COMMAND: u8 = 0;
const CHANGE: u8 = 1;
const GROUNDED: u8 = 2;
const AMEND: u8 = 3;
const LIST: u8 = 4;
const ENDORSE: u8 = 5;
const DIVIDE: u8 = 6;
const IMPORT: u8 = 7;
const INTRODUCE: u8 = 8;
const EQUIVOCATE: u8 = 9;
const BATCH: u8 = 10;

impl Order {
    /// Its bytes, as a block holds them.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        match self {
            Self::Command(ingress) => {
                let mut out = vec![COMMAND];
                ingress.encode(&mut out);
                out
            }
            Self::Change(certificate) => {
                let mut out = vec![CHANGE];
                // Writing to a vector does not fail, and a committee
                // holds fewer members than a `u32` counts.
                let _written = certificate.encode(&mut out);
                out
            }
            Self::Grounded(ingress, grounds) => grounded(GROUNDED, ingress, grounds),
            Self::Import(ingress, grounds) => grounded(IMPORT, ingress, grounds),
            Self::Amend(certificate) => [&[AMEND], certificate.as_slice()].concat(),
            Self::List(listed) => [&[LIST], listed.as_slice()].concat(),
            Self::Endorse(change, endorsement) => {
                let mut out = vec![ENDORSE];
                // Writing to a vector does not fail, and a committee
                // holds fewer members than a `u32` counts.
                let _change = change.encode(&mut out);
                let _endorsement = endorsement.encode(&mut out);
                out
            }
            Self::Divide(division, endorsement) => {
                let mut out = vec![DIVIDE];
                // Writing to a vector does not fail, and a key is shorter
                // than a `u32` counts.
                let _division = division.encode(&mut out);
                let _endorsement = endorsement.encode(&mut out);
                out
            }
            Self::Introduce(introduction) => {
                let mut out = vec![INTRODUCE];
                // Writing to a vector does not fail.
                let _introduction = introduction.encode(&mut out);
                out
            }
            Self::Equivocate(equivocation) => {
                let mut out = vec![EQUIVOCATE];
                // Writing to a vector does not fail.
                let _equivocation = equivocation.encode(&mut out);
                out
            }
            Self::Batch(batch) => {
                let mut out = vec![BATCH];
                batch.encode(&mut out);
                out
            }
        }
    }

    /// The introduction `bytes` encode, if they encode one: without
    /// reading any other order past its tag.
    #[must_use]
    pub fn introduction(bytes: &[u8]) -> Option<Introduction> {
        match bytes.first() {
            Some(&INTRODUCE) => match Self::decode(bytes) {
                Ok(Self::Introduce(introduction)) => Some(introduction),
                Ok(_) | Err(_) => None,
            },
            Some(_) | None => None,
        }
    }

    /// The order `bytes` encode.
    ///
    /// # Errors
    ///
    /// When they encode none: a faulty proposer proposed them.
    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut reader = Reader::new(bytes);
        match reader.read::<u8>()? {
            COMMAND => Ok(Self::Command(SignedIngress::decode(&mut reader)?)),
            CHANGE => {
                let certificate = ChangeCertificate::decode(&mut reader)?;
                reader.finish()?;
                Ok(Self::Change(certificate))
            }
            GROUNDED => {
                let grounds = reader.bytes()?.to_vec();
                Ok(Self::Grounded(SignedIngress::decode(&mut reader)?, grounds))
            }
            IMPORT => {
                let grounds = reader.bytes()?.to_vec();
                Ok(Self::Import(SignedIngress::decode(&mut reader)?, grounds))
            }
            AMEND => Ok(Self::Amend(bytes.get(1..).unwrap_or_default().to_vec())),
            LIST => Ok(Self::List(bytes.get(1..).unwrap_or_default().to_vec())),
            ENDORSE => {
                let change = Change::decode(&mut reader)?;
                let endorsement = Endorsement::decode(&mut reader)?;
                reader.finish()?;
                Ok(Self::Endorse(change, endorsement))
            }
            DIVIDE => {
                let division = Division::decode(&mut reader)?;
                let endorsement = Endorsement::decode(&mut reader)?;
                reader.finish()?;
                Ok(Self::Divide(division, endorsement))
            }
            INTRODUCE => {
                let introduction = Introduction::decode(&mut reader)?;
                reader.finish()?;
                Ok(Self::Introduce(introduction))
            }
            EQUIVOCATE => {
                let equivocation = Equivocation::decode(&mut reader)?;
                reader.finish()?;
                Ok(Self::Equivocate(equivocation))
            }
            BATCH => {
                let batch = SignedBatch::decode(&mut reader)?;
                reader.finish()?;
                Ok(Self::Batch(batch))
            }
            other => Err(DecodeError::Tag(other)),
        }
    }
}

/// The bytes of an order of `tag` that carries `ingress` and `grounds`:
/// `tag | grounds, with its length | ingress`.
fn grounded(tag: u8, ingress: &SignedIngress, grounds: &[u8]) -> Vec<u8> {
    let mut out = vec![tag];
    // Grounds longer than a `u32` counts, which no block holds, would
    // not decode.
    let len = u32::try_from(grounds.len()).unwrap_or(u32::MAX);
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(grounds);
    ingress.encode(&mut out);
    out
}

/// The key derivation context of ingress ids. Fixed forever.
const INGRESS_CONTEXT: &str = "oleaph 2026-11 bft ingress id";

/// What makes two submissions of the same command differ.
///
/// It needs to be unique, not secret: two submissions of one command
/// under one nonce and expiry apply once, as one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Nonce([u8; 16]);

impl Nonce {
    /// The nonce `bytes`.
    #[must_use]
    pub const fn new(bytes: [u8; 16]) -> Self {
        Self(bytes)
    }

    /// A nonce that no other call returns, in this process or, with
    /// overwhelming likelihood, any other: the standard library's random
    /// hasher keys over a count of the calls.
    #[must_use]
    pub fn fresh() -> Self {
        static CALLS: AtomicU64 = AtomicU64::new(0);
        let call = CALLS.fetch_add(1, Ordering::Relaxed);
        let keys = RandomState::new();
        let high = keys.hash_one(call).to_le_bytes();
        let low = call.to_le_bytes();
        let mut bytes = [0; 16];
        let (first, last) = bytes.split_at_mut(8);
        first.copy_from_slice(&high);
        last.copy_from_slice(&low);
        Self(bytes)
    }

    /// Its bytes.
    #[must_use]
    pub const fn as_bytes(&self) -> &[u8; 16] {
        &self.0
    }
}

/// The id of an [`Ingress`]: a hash over its encoding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct IngressId([u8; 32]);

impl IngressId {
    /// The id whose bytes are `bytes`.
    #[must_use]
    pub const fn new(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    /// Its bytes.
    #[must_use]
    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    pub(crate) fn encode(self, out: &mut (impl Write + ?Sized)) -> io::Result<()> {
        out.write_all(&self.0)
    }

    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self(reader.read()?))
    }
}

/// A command for the shard, as a client submits it: the shard's command
/// with a nonce, the time past which it may no longer apply, and the
/// principal it applies as.
///
/// A client may hand the same ingress to several replicas, since it
/// cannot tell which of them lie, and a faulty proposer may propose one that
/// was decided before; the [`Ledger`](crate::Ledger) applies it once. The
/// nonce tells apart two submissions of the same command.
///
/// It encodes as its expiry, its nonce, its sender's length, `u32`, and
/// bytes, and the command's bytes as they are, to the end.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ingress {
    expiry: Time,
    nonce: Nonce,
    sender: Principal,
    command: Vec<u8>,
}

impl Ingress {
    /// `command` from `sender`, which may apply in no block whose time is
    /// past `expiry`.
    #[must_use]
    pub const fn new(expiry: Time, nonce: Nonce, sender: Principal, command: Vec<u8>) -> Self {
        Self {
            expiry,
            nonce,
            sender,
            command,
        }
    }

    /// Who sent it: the principal it applies as.
    #[must_use]
    pub const fn sender(&self) -> Principal {
        self.sender
    }

    /// The last block time at which it may apply.
    #[must_use]
    pub const fn expiry(&self) -> Time {
        self.expiry
    }

    /// The shard's command, as it encodes.
    #[must_use]
    pub fn command(&self) -> &[u8] {
        &self.command
    }

    /// The shard's command, as it encodes, taken out.
    #[must_use]
    pub fn into_command(self) -> Vec<u8> {
        self.command
    }

    /// Its id.
    #[must_use]
    pub fn id(&self) -> IngressId {
        let mut hasher = blake3::Hasher::new_derive_key(INGRESS_CONTEXT);
        let _hashed = hasher
            .update(&self.expiry.get().to_le_bytes())
            .update(self.nonce.as_bytes())
            .update(&self.sender_len().to_le_bytes())
            .update(self.sender.as_bytes())
            .update(&self.command);
        IngressId(*hasher.finalize().as_bytes())
    }

    /// The length of its sender, which a principal keeps under 30.
    fn sender_len(&self) -> u32 {
        u32::try_from(self.sender.as_bytes().len()).unwrap_or(u32::MAX)
    }

    pub(crate) fn encode(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.expiry.get().to_le_bytes());
        out.extend_from_slice(self.nonce.as_bytes());
        out.extend_from_slice(&self.sender_len().to_le_bytes());
        out.extend_from_slice(self.sender.as_bytes());
        out.extend_from_slice(&self.command);
    }

    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let expiry = Time::new(reader.read()?);
        let nonce = Nonce(reader.read()?);
        let sender = Principal::from_bytes(reader.bytes()?).ok_or(DecodeError::Invalid)?;
        Ok(Self::new(expiry, nonce, sender, reader.rest().to_vec()))
    }
}

/// What an ingress signature is over, before the shard and the id.
const INGRESS_SIGNATURE: &[u8] = b"oleaph-bft ingress";

/// An [`Ingress`], signed for one shard by a key that speaks for its
/// sender: the sender's own, or the last of a [`Chain`] of delegations
/// from it, as Internet Identity's session keys are.
///
/// The signature is over the shard's namespace and id and the ingress's
/// id, so that it counts in no other shard. The sender is the principal
/// the chain's root authenticates ([`Chain::sender`]), and every
/// delegation must last until the block that holds the ingress.
///
/// It encodes as the chain (its root, a key or a canister's, then the
/// count of the other delegations and each one's key, its end as a `u64`
/// and its signature), the signature, then the ingress.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignedIngress {
    chain: Chain,
    signature: Signature,
    ingress: Ingress,
}

/// Why a signed ingress does not speak for its sender.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Forgery {
    /// The key does not authenticate the sender.
    #[error("the key is not the sender's")]
    Sender,
    /// The signature is not the key's, for this shard.
    #[error("the signature is not the key's, for this shard")]
    Signature,
    /// The delegations let no key speak for the sender when the block was
    /// made.
    #[error("the delegations let no key speak: {0}")]
    Delegation(Broken),
}

impl SignedIngress {
    /// `ingress`, for `shard`, signed by `key`, whose principal must be
    /// its sender.
    #[must_use]
    pub fn sign(key: &SigningKey, shard: &Shard, ingress: Ingress) -> Self {
        Self::delegated(Chain::direct(key.verifying_key()), key, shard, ingress)
    }

    /// `ingress`, for `shard`, signed by `session`, the key the last of
    /// `chain`'s delegations lets speak for its root, whose principal must
    /// be its sender.
    #[must_use]
    pub fn delegated(chain: Chain, session: &SigningKey, shard: &Shard, ingress: Ingress) -> Self {
        let signature = session.sign(&signed(shard, &ingress));
        Self {
            chain,
            signature,
            ingress,
        }
    }

    /// The ingress, once it shows it speaks for its sender in `shard`, in
    /// a block made at `time`, with `trust` to check a chain from a
    /// canister.
    ///
    /// # Errors
    ///
    /// The [`Forgery`] it is.
    pub fn verify(&self, shard: &Shard, time: Time, trust: &Trust) -> Result<&Ingress, Forgery> {
        if self.ingress.sender() != self.chain.sender() {
            return Err(Forgery::Sender);
        }
        let session = self
            .chain
            .session(time.get(), trust)
            .map_err(Forgery::Delegation)?;
        if !session.verify(&signed(shard, &self.ingress), &self.signature) {
            return Err(Forgery::Signature);
        }
        Ok(&self.ingress)
    }

    /// The ingress, whether or not it is signed.
    #[must_use]
    pub const fn ingress(&self) -> &Ingress {
        &self.ingress
    }

    /// The ingress, taken out.
    #[must_use]
    pub fn into_ingress(self) -> Ingress {
        self.ingress
    }

    pub(crate) fn encode(&self, out: &mut Vec<u8>) {
        // Writing to a vector does not fail, keys and signatures are
        // shorter than a `u32` counts, and a decoded chain's root is of a
        // kind this build encodes.
        let _chain = put_chain(out, &self.chain);
        let _signature = put_signature(out, &self.signature);
        self.ingress.encode(out);
    }

    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let chain = read_chain(reader)?;
        let signature = read_signature(reader)?;
        let ingress = Ingress::decode(reader)?;
        Ok(Self {
            chain,
            signature,
            ingress,
        })
    }
}

/// What the signature of `ingress` for `shard` is over.
fn signed(shard: &Shard, ingress: &Ingress) -> Vec<u8> {
    [
        INGRESS_SIGNATURE,
        &shard.namespace().get().to_le_bytes(),
        &shard.id().get().to_le_bytes(),
        ingress.id().as_bytes(),
    ]
    .concat()
}

/// The id of a block: a hash over every field, each length-prefixed so
/// that no two blocks share an encoding. The certificate counts by its
/// view and block alone: any of them shows the parent notarized.
fn id((view, rank): (View, Rank), justify: &Justify, time: Time, commands: &[Vec<u8>]) -> BlockId {
    let mut hasher = blake3::Hasher::new_derive_key(ID_CONTEXT);
    let _header = hasher
        .update(&view.get().to_le_bytes())
        .update(&[rank.get()])
        .update(&justify.view().get().to_le_bytes())
        .update(justify.block().as_bytes())
        .update(&time.get().to_le_bytes())
        .update(&len(commands.len()).to_le_bytes());
    for command in commands {
        let _command = hasher
            .update(&len(command.len()).to_le_bytes())
            .update(command);
    }
    BlockId::new(*hasher.finalize().as_bytes())
}

/// A length as the hash counts it.
fn len(len: usize) -> u64 {
    u64::try_from(len).unwrap_or(u64::MAX)
}

/// A ranked proposer proposes a block in its view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Proposal {
    block: Block,
    seal: Seal,
}

impl Proposal {
    /// `proposer`'s proposal of `block`.
    #[must_use]
    pub fn sign(key: &impl Sign, domain: Domain, proposer: NodeId, block: Block) -> Self {
        let seal = Seal::sign(key, domain, proposer, (block.view, block.id()));
        Self { block, seal }
    }

    /// The proposal that `block` and its `seal`, taken apart by
    /// [`Proposal::open`], make again.
    #[must_use]
    pub const fn sealed(block: Block, seal: Seal) -> Self {
        Self { block, seal }
    }

    /// The id of the block the proposed block extends, as the proposal
    /// says, verified or not.
    #[must_use]
    pub const fn extends(&self) -> BlockId {
        self.block.parent()
    }

    /// The block proposed.
    #[must_use]
    pub const fn block(&self) -> &Block {
        &self.block
    }

    /// Who proposed it.
    #[must_use]
    pub const fn proposer(&self) -> NodeId {
        self.seal.proposer()
    }

    /// Its proposer's signature: of a block of the top rank, its
    /// proposer's fast vote.
    #[must_use]
    pub const fn seal(&self) -> &Seal {
        &self.seal
    }

    /// Checks that the proposer of the block's rank in its view, as
    /// `ranking` draws them, signed it, and that the block extends a
    /// block of the view right before that its certificate notarizes and
    /// shows unlocked.
    ///
    /// # Errors
    ///
    /// When `ranking` cannot draw the view's proposers, the proposer does
    /// not hold the block's rank, the signature is not theirs, the parent
    /// is not of the view before, or its certificate does not check out
    /// or leaves its block locked.
    pub fn verify(
        &self,
        committee: &Committee,
        introductions: &Introductions,
        domain: Domain,
        ranking: impl Fn(View) -> Result<Ranking, Rejection>,
    ) -> Result<(), Rejection> {
        let view = self.block.view;
        let proposer = self.seal.proposer();
        if ranking(view)?.at(self.block.rank) != Some(proposer) {
            return Err(Rejection::NotLeader(proposer, view));
        }
        self.seal
            .check(committee, introductions, domain, (view, self.block.id))?;
        let before = self.block.justify.view();
        if !view.follows(before) {
            return Err(Rejection::Unjustified(view));
        }
        let top = match &self.block.justify {
            Justify::Genesis => None,
            Justify::Certified(_) => ranking(before)?.at(Rank::TOP),
        };
        self.block
            .justify
            .verify(committee, introductions, domain, top)
    }

    /// The block and its seal, once [`Proposal::verify`] finds it valid.
    ///
    /// # Errors
    ///
    /// As [`Proposal::verify`].
    pub fn open(
        self,
        committee: &Committee,
        introductions: &Introductions,
        domain: Domain,
        ranking: impl Fn(View) -> Result<Ranking, Rejection>,
    ) -> Result<(Block, Seal), Rejection> {
        self.verify(committee, introductions, domain, ranking)?;
        Ok((self.block, self.seal))
    }

    pub(crate) fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        self.block.encode(out)?;
        self.seal.encode(out)
    }

    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            block: Block::decode(reader)?,
            seal: Seal::decode(reader)?,
        })
    }
}

/// What a batch signature is over, before the shard and the ids.
const BATCH_SIGNATURE: &[u8] = b"oleaph-bft ingress batch";

/// [`Ingress`]es from one sender for one shard, signed together by a key
/// that speaks for the sender, as a [`SignedIngress`]
/// is signed alone.
///
/// The signature is over the shard's namespace and id, the count of the
/// ingresses and each one's id, in order: it counts in no other shard,
/// and for no other set of ingresses. Each ingress is its own, with its
/// own expiry and nonce: the [`Ledger`](crate::Ledger) applies each once,
/// keeps a receipt for each, and refuses one that expired or applied
/// before without refusing the rest.
///
/// It encodes as the chain, the signature, the count of the ingresses,
/// and each one with its length.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignedBatch {
    chain: Chain,
    signature: Signature,
    ingresses: Vec<Ingress>,
}

impl SignedBatch {
    /// The most ingresses a batch holds.
    pub const MAX: usize = 64;

    /// `ingresses`, for `shard`, signed by `session`, the key the last of
    /// `chain`'s delegations lets speak for its root, whose principal must
    /// be each one's sender. `None` when there are none, or more than
    /// [`SignedBatch::MAX`].
    #[must_use]
    pub fn delegated(
        chain: Chain,
        session: &SigningKey,
        shard: &Shard,
        ingresses: Vec<Ingress>,
    ) -> Option<Self> {
        if ingresses.is_empty() || ingresses.len() > Self::MAX {
            return None;
        }
        let signature = session.sign(&batch_signed(shard, &ingresses));
        Some(Self {
            chain,
            signature,
            ingresses,
        })
    }

    /// The ingresses, once they show they speak for their sender in
    /// `shard`, in a block made at `time`, with `trust` to check a chain
    /// from a canister.
    ///
    /// # Errors
    ///
    /// The [`Forgery`] it is: one ingress from another sender forges them
    /// all, as the signature covers them all.
    pub fn verified(
        self,
        shard: &Shard,
        time: Time,
        trust: &Trust,
    ) -> Result<Vec<Ingress>, Forgery> {
        let sender = self.chain.sender();
        if self
            .ingresses
            .iter()
            .any(|ingress| ingress.sender() != sender)
        {
            return Err(Forgery::Sender);
        }
        let session = self
            .chain
            .session(time.get(), trust)
            .map_err(Forgery::Delegation)?;
        if !session.verify(&batch_signed(shard, &self.ingresses), &self.signature) {
            return Err(Forgery::Signature);
        }
        Ok(self.ingresses)
    }

    /// The ingresses, whether or not they are signed.
    #[must_use]
    pub fn ingresses(&self) -> &[Ingress] {
        &self.ingresses
    }

    fn encode(&self, out: &mut Vec<u8>) {
        // Writing to a vector does not fail, keys and signatures are
        // shorter than a `u32` counts, a decoded chain's root is of a kind
        // this build encodes, and a batch holds at most `MAX` ingresses.
        let _chain = put_chain(out, &self.chain);
        let _signature = put_signature(out, &self.signature);
        let _count = put_count(out, self.ingresses.len());
        for ingress in &self.ingresses {
            let mut encoded = Vec::new();
            ingress.encode(&mut encoded);
            let _ingress = put_bytes(out, &encoded);
        }
    }

    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let chain = read_chain(reader)?;
        let signature = read_signature(reader)?;
        let count = usize::try_from(read_count(reader)?).map_err(|_| DecodeError::Invalid)?;
        if count == 0 || count > Self::MAX {
            return Err(DecodeError::Invalid);
        }
        let ingresses = (0..count)
            .map(|_| Ingress::decode(&mut Reader::new(reader.bytes()?)))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Self {
            chain,
            signature,
            ingresses,
        })
    }
}

/// What the signature of `ingresses` for `shard` is over.
fn batch_signed(shard: &Shard, ingresses: &[Ingress]) -> Vec<u8> {
    let count = u32::try_from(ingresses.len()).unwrap_or(u32::MAX);
    let mut message = [
        BATCH_SIGNATURE,
        &shard.namespace().get().to_le_bytes(),
        &shard.id().get().to_le_bytes(),
        &count.to_le_bytes(),
    ]
    .concat();
    for ingress in ingresses {
        message.extend_from_slice(ingress.id().as_bytes());
    }
    message
}

#[cfg(test)]
mod orders {
    use oleaph_codec::DecodeError;
    use proptest::prelude::*;

    use std::collections::BTreeSet;

    use oleaph_codec::Reader;

    use oleaph_crypto::ic::{CanisterKey, Rejection, RootKey};
    use oleaph_crypto::{
        Algorithm, Broken, CanisterRoot, Chain, Delegation, Principal, SignedDelegation,
        SigningKey, Trust,
    };
    use oleaph_shard::{NamespaceId, Shard, ShardId};

    use oleaph_consensus::NodeId;

    use super::{Forgery, Ingress, Nonce, Order, SignedIngress};
    use crate::chain::evidence::Equivocation;
    use crate::chain::vote::{BlockId, Seal};
    use crate::committee::Endorsement;
    use crate::fixture::{self, DOMAIN, change_to, key};
    use crate::view::Time;
    use crate::view::View;

    /// When the tests' blocks are made: before every delegation ends.
    const NOW: Time = Time::ZERO;

    /// Trust in keys alone.
    const KEYS: Trust = Trust::keys_only();

    #[test]
    fn fresh_nonces_differ() {
        let nonces: BTreeSet<Nonce> = (0..100).map(|_| Nonce::fresh()).collect();
        assert_eq!(nonces.len(), 100, "all different");
    }

    #[test]
    fn every_field_counts_in_the_id() {
        let one = Principal::from_bytes(&[4]).unwrap();
        let two = Principal::from_bytes(&[5]).unwrap();
        let ingress = Ingress::new(Time::new(5), Nonce::new([1; 16]), one, b"put".to_vec());
        let others = [
            Ingress::new(Time::new(6), Nonce::new([1; 16]), one, b"put".to_vec()),
            Ingress::new(Time::new(5), Nonce::new([2; 16]), one, b"put".to_vec()),
            Ingress::new(Time::new(5), Nonce::new([1; 16]), two, b"put".to_vec()),
            Ingress::new(Time::new(5), Nonce::new([1; 16]), one, b"pot".to_vec()),
        ];
        for other in others {
            assert_ne!(ingress.id(), other.id(), "{other:?}");
        }
        let again = Ingress::new(Time::new(5), Nonce::new([1; 16]), one, b"put".to_vec());
        assert_eq!(ingress.id(), again.id(), "the same");
        assert_eq!(ingress.expiry(), Time::new(5), "expiry");
        assert_eq!(ingress.sender(), one, "sender");
        assert_eq!(ingress.command(), b"put", "command");
    }

    proptest! {
        #[test]
        fn ingress_round_trips(
            expiry in any::<u64>(),
            nonce in any::<[u8; 16]>(),
            sender in proptest::collection::vec(any::<u8>(), 0..=29),
            command in proptest::collection::vec(any::<u8>(), 0..32),
        ) {
            let sender = Principal::from_bytes(&sender).unwrap();
            let ingress = Ingress::new(Time::new(expiry), Nonce::new(nonce), sender, command);
            let mut out = Vec::new();
            ingress.encode(&mut out);
            let mut reader = Reader::new(&out);
            prop_assert_eq!(Ingress::decode(&mut reader), Ok(ingress));
            prop_assert!(reader.finish().is_ok(), "all of it");
        }
    }

    #[test]
    fn an_ingress_speaks_for_its_sender_in_its_shard_alone() {
        let shard = fixture::shard();
        let ingress = fixture::ingress(5, 1, b"put".to_vec());
        let signed = SignedIngress::sign(&fixture::caller(), &shard, ingress.clone());
        assert_eq!(signed.verify(&shard, NOW, &KEYS), Ok(&ingress), "signed");
        assert_eq!(signed.ingress(), &ingress, "its ingress");
        let elsewhere = Shard::whole(NamespaceId::new(1), shard.id());
        assert_eq!(
            signed.verify(&elsewhere, NOW, &KEYS),
            Err(Forgery::Signature),
            "another namespace"
        );
        let other = Shard::whole(shard.namespace(), ShardId::new(7));
        assert_eq!(
            signed.verify(&other, NOW, &KEYS),
            Err(Forgery::Signature),
            "another shard"
        );
        let impostor = SignedIngress::sign(&key(1), &shard, ingress);
        assert_eq!(
            impostor.verify(&shard, NOW, &KEYS),
            Err(Forgery::Sender),
            "another's key"
        );
        let mut bytes = Order::Command(signed).encode();
        if let Some(last) = bytes.last_mut() {
            *last ^= 1;
        }
        let Ok(Order::Command(tampered)) = Order::decode(&bytes) else {
            panic!("still an order");
        };
        assert_eq!(
            tampered.verify(&shard, NOW, &KEYS),
            Err(Forgery::Signature),
            "tampered"
        );
        assert_eq!(tampered.into_ingress().command(), b"puu", "its command");
    }

    #[test]
    fn a_session_key_speaks_for_its_sender_while_its_delegation_lasts() {
        let shard = fixture::shard();
        let ingress = fixture::ingress(5, 1, b"put".to_vec());
        let session = SigningKey::from_seed(Algorithm::EcdsaP256, [3; 32]);
        let delegation = Delegation::new(session.verifying_key(), 10);
        let chain = Chain::new(
            fixture::caller().verifying_key(),
            vec![SignedDelegation::sign(&fixture::caller(), delegation)],
        );
        let signed = SignedIngress::delegated(chain.clone(), &session, &shard, ingress.clone());
        assert_eq!(
            signed.verify(&shard, Time::new(10), &KEYS),
            Ok(&ingress),
            "until it ends"
        );
        assert_eq!(
            signed.verify(&shard, Time::new(11), &KEYS),
            Err(Forgery::Delegation(Broken::Expired(0))),
            "after"
        );
        let order = Order::Command(signed);
        assert_eq!(Order::decode(&order.encode()), Ok(order), "round trip");
        let by_root = SignedIngress::delegated(chain, &fixture::caller(), &shard, ingress.clone());
        assert_eq!(
            by_root.verify(&shard, Time::new(10), &KEYS),
            Err(Forgery::Signature),
            "the root's own signature, past its delegation"
        );
        let unchained = Chain::new(
            fixture::caller().verifying_key(),
            vec![SignedDelegation::sign(
                &key(1),
                Delegation::new(session.verifying_key(), 10),
            )],
        );
        let stolen = SignedIngress::delegated(unchained, &session, &shard, ingress);
        assert_eq!(
            stolen.verify(&shard, Time::new(10), &KEYS),
            Err(Forgery::Delegation(Broken::Signature(0))),
            "a delegation from another key"
        );
    }

    #[test]
    fn a_chain_from_a_canister_round_trips_and_needs_the_internet_computer() {
        let shard = fixture::shard();
        let session = SigningKey::from_seed(Algorithm::EcdsaP256, [3; 32]);
        let canister = "rdmx6-jaaaa-aaaaa-aaadq-cai".parse().unwrap();
        let key = CanisterKey::new(canister, vec![9; 32]).unwrap();
        let sender = Principal::self_authenticating(&key.to_der());
        let ingress = Ingress::new(Time::new(5), Nonce::new([1; 16]), sender, b"put".to_vec());
        // Not a canister signature: the crypto crate's tests check real
        // ones; this one checks that the shard asks for one.
        let root = CanisterRoot::new(
            key,
            Delegation::new(session.verifying_key(), 10),
            b"not a signature".to_vec(),
        );
        let onward = SignedDelegation::sign(&session, Delegation::new(session.verifying_key(), 10));
        let chain = Chain::from_canister(root, vec![onward]);
        let signed = SignedIngress::delegated(chain, &session, &shard, ingress);
        let order = Order::Command(signed.clone());
        assert_eq!(Order::decode(&order.encode()), Ok(order), "round trip");
        assert_eq!(
            signed.verify(&shard, NOW, &KEYS),
            Err(Forgery::Delegation(Broken::Untrusted)),
            "no Internet Computer trusted"
        );
        assert_eq!(
            signed.verify(&shard, NOW, &Trust::internet_computer(RootKey::mainnet())),
            Err(Forgery::Delegation(Broken::Canister(Rejection::Malformed))),
            "checked against it"
        );
        let mut garbled = Order::Command(signed).encode();
        // The chain's tag follows the order's.
        assert_eq!(garbled[1], 1, "a canister's root");
        garbled[1] = 2;
        assert_eq!(
            Order::decode(&garbled),
            Err(DecodeError::Tag(2)),
            "another root"
        );
    }

    #[test]
    fn a_chain_of_more_than_twenty_does_not_decode() {
        let shard = fixture::shard();
        let ingress = fixture::ingress(5, 1, b"put".to_vec());
        let caller = fixture::caller();
        let link = SignedDelegation::sign(&caller, Delegation::new(caller.verifying_key(), 10));
        let chained = |count: usize| {
            let chain = Chain::new(caller.verifying_key(), vec![link.clone(); count]);
            Order::Command(SignedIngress::delegated(
                chain,
                &caller,
                &shard,
                ingress.clone(),
            ))
        };
        let longest = chained(Chain::MAX_DELEGATIONS);
        assert_eq!(Order::decode(&longest.encode()), Ok(longest), "twenty");
        let longer = chained(Chain::MAX_DELEGATIONS.checked_add(1).unwrap());
        assert_eq!(
            Order::decode(&longer.encode()),
            Err(DecodeError::Invalid),
            "twenty-one"
        );
    }

    #[test]
    fn a_proof_of_equivocation_round_trips_as_an_order() {
        let sealed = |id: u8| {
            let block = BlockId::new([id; 32]);
            let seal = Seal::sign(&key(2), DOMAIN, NodeId::new(2), (View::new(3), block));
            (block, seal)
        };
        let proof = Equivocation::new(View::new(3), sealed(1), sealed(2)).unwrap();
        let order = Order::Equivocate(proof);
        assert_eq!(
            Order::decode(&order.encode()),
            Ok(order.clone()),
            "round trip"
        );
        let mut longer = order.encode();
        longer.push(0);
        assert_eq!(
            Order::decode(&longer),
            Err(DecodeError::Trailing),
            "trailing"
        );
    }

    #[test]
    fn an_order_is_a_command_or_a_change() {
        let change = Order::Change(change_to(1, &[1, 2, 3]));
        assert_eq!(
            Order::decode(&change.encode()),
            Ok(change.clone()),
            "change"
        );
        let mut longer = change.encode();
        longer.push(0);
        assert_eq!(
            Order::decode(&longer),
            Err(DecodeError::Trailing),
            "trailing"
        );
        assert_eq!(
            Order::decode(&[11, 1]),
            Err(DecodeError::Tag(11)),
            "unknown"
        );
        assert!(Order::decode(&[]).is_err(), "empty");
        let certificate = change_to(1, &[1, 2, 3]);
        let endorsement = Endorsement::sign(&key(2), DOMAIN, NodeId::new(2), certificate.change());
        let endorse = Order::Endorse(certificate.change().clone(), endorsement);
        assert_eq!(
            Order::decode(&endorse.encode()),
            Ok(endorse.clone()),
            "endorsement"
        );
        let mut trailing = endorse.encode();
        trailing.push(0);
        assert_eq!(
            Order::decode(&trailing),
            Err(DecodeError::Trailing),
            "a trailing endorsement"
        );
    }

    proptest! {
        #[test]
        fn commands_round_trip(
            expiry in any::<u64>(),
            nonce in any::<u8>(),
            bytes in proptest::collection::vec(any::<u8>(), 0..64),
        ) {
            let ingress = fixture::ingress(expiry, nonce, bytes.clone());
            let signed = SignedIngress::sign(&fixture::caller(), &fixture::shard(), ingress);
            let import = Order::Import(signed.clone(), bytes);
            prop_assert_eq!(Order::decode(&import.encode()), Ok(import));
            let order = Order::Command(signed);
            prop_assert_eq!(Order::decode(&order.encode()), Ok(order));
        }

        #[test]
        fn grounded_commands_round_trip(
            nonce in any::<u8>(),
            bytes in proptest::collection::vec(any::<u8>(), 0..64),
            grounds in proptest::collection::vec(any::<u8>(), 0..64),
        ) {
            let ingress = fixture::ingress(1, nonce, bytes);
            let signed = SignedIngress::sign(&fixture::caller(), &fixture::shard(), ingress);
            let order = Order::Grounded(signed, grounds);
            prop_assert_eq!(Order::decode(&order.encode()), Ok(order));
        }

        #[test]
        fn amendments_round_trip(bytes in proptest::collection::vec(any::<u8>(), 0..64)) {
            let order = Order::Amend(bytes);
            prop_assert_eq!(Order::decode(&order.encode()), Ok(order));
        }

        #[test]
        fn decoding_never_panics(bytes in proptest::collection::vec(any::<u8>(), 0..256)) {
            let _decoded = Order::decode(&bytes);
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::chain::vote::Introductions;
    use crate::fixture::{DOMAIN, committee, key, ranking};
    use std::collections::BTreeMap;

    use super::{Block, Proposal, prune};
    use crate::chain::vote::{BlockId, Certificate, Justify, Stage};
    use crate::committee::Domain;
    use crate::rejection::Rejection;
    use crate::view::Time;
    use crate::view::{Rank, View};

    fn certified(view: u64, block: u8) -> Justify {
        Justify::Certified(Certificate::new(
            (View::new(view), Stage::Notarize(Rank::TOP)),
            BlockId::new([block; 32]),
            BTreeMap::new(),
        ))
    }

    #[test]
    fn every_field_counts_in_the_id() {
        let commands = vec![b"ab".to_vec(), b"c".to_vec()];
        let block = Block::untimed(View::new(5), certified(4, 1), commands.clone());
        let same = Block::untimed(View::new(5), certified(4, 1), commands.clone());
        assert_eq!(block.id(), same.id(), "deterministic");
        let others = [
            Block::untimed(View::new(6), certified(4, 1), commands.clone()),
            Block::untimed(View::new(5), certified(3, 1), commands.clone()),
            Block::untimed(View::new(5), certified(4, 2), commands.clone()),
            Block::untimed(
                View::new(5),
                certified(4, 1),
                vec![b"a".to_vec(), b"bc".to_vec()],
            ),
            Block::untimed(View::new(5), certified(4, 1), vec![b"abc".to_vec()]),
            Block::untimed(View::new(5), certified(4, 1), Vec::new()),
            Block::new(
                (View::new(5), Rank::TOP),
                certified(4, 1),
                Time::new(1),
                commands.clone(),
            ),
            Block::new(
                (View::new(5), Rank::new(1).unwrap()),
                certified(4, 1),
                Time::ZERO,
                commands.clone(),
            ),
        ];
        for other in others {
            assert_ne!(block.id(), other.id(), "{other:?}");
        }
        let empty_last = Block::untimed(
            View::new(5),
            certified(4, 1),
            vec![b"a".to_vec(), Vec::new()],
        );
        for length in [0_u64, 1] {
            let mut padded = b"a".to_vec();
            padded.extend_from_slice(&length.to_le_bytes());
            let one = Block::untimed(View::new(5), certified(4, 1), vec![padded]);
            assert_ne!(empty_last.id(), one.id(), "lengths count: {length}");
        }
        assert_ne!(block.id(), BlockId::GENESIS, "not genesis");
        assert_eq!(block.parent(), BlockId::new([1; 32]), "parent");
        assert_eq!(block.commands(), commands, "commands");
        assert_eq!(block.time(), Time::ZERO, "untimed");
        assert_eq!(block.id().to_string().len(), 8, "short display");
        assert_eq!(BlockId::new([0xab; 32]).to_string(), "abababab", "hex");
    }

    #[test]
    fn a_proposal_checks_what_it_carries() {
        let top = ranking(View::new(5)).top().unwrap();
        let none = Introductions::default();
        let bad_justify = Block::untimed(View::new(5), certified(4, 1), Vec::new());
        let second = Proposal::sign(&key(top.get()), DOMAIN, top, bad_justify);
        assert_eq!(
            second.verify(&committee(), &none, DOMAIN, |view| Ok(ranking(view))),
            Err(Rejection::Short { have: 0, need: 3 }),
            "justify"
        );
        let finalized = Justify::Certified(Certificate::new(
            (View::new(4), Stage::Finalize),
            BlockId::new([1; 32]),
            BTreeMap::new(),
        ));
        let on_finalized = Block::untimed(View::new(5), finalized, Vec::new());
        let finalization = Proposal::sign(&key(top.get()), DOMAIN, top, on_finalized);
        assert_eq!(
            finalization.verify(&committee(), &none, DOMAIN, |view| Ok(ranking(view))),
            Err(Rejection::Unjustified(View::new(4))),
            "a finalization is no notarization"
        );
        let block = Block::untimed(View::new(5), Justify::Genesis, Vec::new());
        let third = Proposal::sign(&key(top.get()), DOMAIN, top, block);
        assert_eq!(
            third.verify(&committee(), &none, DOMAIN, |view| Ok(ranking(view))),
            Err(Rejection::Unjustified(View::new(5))),
            "skips views"
        );
        let first = ranking(View::new(1)).top().unwrap();
        let valid = Block::untimed(View::new(1), Justify::Genesis, Vec::new());
        let fourth = Proposal::sign(&key(first.get()), DOMAIN, first, valid.clone());
        assert_eq!(
            fourth.verify(&committee(), &none, DOMAIN, |view| Ok(ranking(view))),
            Ok(()),
            "valid"
        );
        assert_eq!(fourth.proposer(), first, "its proposer");
        let second_rank = ranking(View::new(1)).at(Rank::new(1).unwrap()).unwrap();
        let ranked = Proposal::sign(&key(second_rank.get()), DOMAIN, second_rank, valid.clone());
        assert_eq!(
            ranked.verify(&committee(), &none, DOMAIN, |view| Ok(ranking(view))),
            Err(Rejection::NotLeader(second_rank, View::new(1))),
            "of another rank"
        );
        assert_eq!(
            fourth.verify(&committee(), &none, Domain::new([9; 32]), |view| Ok(
                ranking(view)
            )),
            Err(Rejection::Forged(first)),
            "another shard's"
        );
        let (opened, seal) = fourth
            .clone()
            .open(&committee(), &none, DOMAIN, |view| Ok(ranking(view)))
            .unwrap();
        assert_eq!(opened, valid, "opened");
        assert_eq!(Proposal::sealed(opened, seal), fourth, "and sealed again");
    }

    #[test]
    fn a_decided_block_leaves_its_view_and_those_before_behind() {
        let block = |view, command: &[u8]| {
            Block::untimed(View::new(view), Justify::Genesis, vec![command.to_vec()])
        };
        let earlier = block(1, b"a");
        let through = block(2, b"b");
        let rival = block(2, b"c");
        let later = block(3, b"d");
        let all: BTreeMap<BlockId, Block> = [&earlier, &through, &rival, &later]
            .into_iter()
            .map(|each| (each.id(), each.clone()))
            .collect();
        let mut blocks = all;
        prune(&mut blocks, through.id(), through.view());
        let kept: Vec<BlockId> = blocks.into_keys().collect();
        let mut expected = vec![through.id(), later.id()];
        expected.sort_unstable();
        assert_eq!(kept, expected, "it and what came after");
    }
}

#[cfg(test)]
mod batches {
    use oleaph_codec::DecodeError;
    use oleaph_crypto::{Chain, Trust};
    use oleaph_shard::{Shard, ShardId};

    use super::SignedBatch;
    use crate::chain::block::{Forgery, Ingress, Order};
    use crate::fixture::{self, key};
    use crate::view::Time;

    const KEYS: Trust = Trust::keys_only();

    /// A batch of `ingresses` the tests' client signs for `shard`.
    fn batch(shard: &Shard, ingresses: Vec<Ingress>) -> Option<SignedBatch> {
        let caller = fixture::caller();
        SignedBatch::delegated(
            Chain::new(caller.verifying_key(), Vec::new()),
            &caller,
            shard,
            ingresses,
        )
    }

    fn ingresses(count: u8) -> Vec<Ingress> {
        (0..count)
            .map(|nonce| fixture::ingress(5, nonce, vec![nonce]))
            .collect()
    }

    #[test]
    fn a_batch_speaks_for_its_sender_in_its_shard_alone() {
        let shard = fixture::shard();
        let signed = batch(&shard, ingresses(3)).unwrap();
        assert_eq!(signed.ingresses(), ingresses(3), "its ingresses");
        assert_eq!(
            signed.clone().verified(&shard, Time::ZERO, &KEYS),
            Ok(ingresses(3)),
            "signed"
        );
        let other = Shard::whole(shard.namespace(), ShardId::new(7));
        assert_eq!(
            signed.clone().verified(&other, Time::ZERO, &KEYS),
            Err(Forgery::Signature),
            "another shard"
        );
        // One ingress of another sender forges them all.
        let mut mixed = ingresses(2);
        mixed.push(Ingress::new(
            Time::new(5),
            crate::chain::block::Nonce::new([9; 16]),
            oleaph_crypto::Principal::of(&key(1).verifying_key()),
            b"x".to_vec(),
        ));
        assert_eq!(
            batch(&shard, mixed)
                .unwrap()
                .verified(&shard, Time::ZERO, &KEYS),
            Err(Forgery::Sender),
            "another sender"
        );
        // The signature covers which ingresses, in which order.
        let mut swapped = ingresses(3);
        swapped.swap(0, 1);
        let forged = SignedBatch {
            ingresses: swapped,
            ..signed.clone()
        };
        assert_eq!(
            forged.verified(&shard, Time::ZERO, &KEYS),
            Err(Forgery::Signature),
            "reordered"
        );
        let fewer = SignedBatch {
            ingresses: ingresses(2),
            ..signed
        };
        assert_eq!(
            fewer.verified(&shard, Time::ZERO, &KEYS),
            Err(Forgery::Signature),
            "one dropped"
        );
    }

    #[test]
    fn a_batch_holds_one_to_its_most() {
        let shard = fixture::shard();
        assert_eq!(batch(&shard, Vec::new()), None, "none");
        let most = u8::try_from(SignedBatch::MAX).unwrap();
        assert!(batch(&shard, ingresses(most)).is_some(), "the most");
        assert_eq!(
            batch(&shard, ingresses(most + 1)),
            None,
            "more than the most"
        );
    }

    #[test]
    fn a_batch_round_trips_as_an_order() {
        let shard = fixture::shard();
        let most = u8::try_from(SignedBatch::MAX).unwrap();
        for count in [1, 2, most] {
            let order = Order::Batch(batch(&shard, ingresses(count)).unwrap());
            assert_eq!(Order::decode(&order.encode()), Ok(order.clone()), "{count}");
            let mut longer = order.encode();
            longer.push(0);
            assert_eq!(
                Order::decode(&longer),
                Err(DecodeError::Trailing),
                "trailing"
            );
        }
        // A count of none, or past the most, does not decode.
        let one = Order::Batch(batch(&shard, ingresses(1)).unwrap()).encode();
        let signed = batch(&shard, ingresses(1)).unwrap();
        let mut head = vec![one[0]];
        crate::wire::put_chain(&mut head, &signed.chain).unwrap();
        crate::wire::put_signature(&mut head, &signed.signature).unwrap();
        for count in [0_u32, 65] {
            let mut bytes = head.clone();
            bytes.extend_from_slice(&count.to_le_bytes());
            assert_eq!(Order::decode(&bytes), Err(DecodeError::Invalid), "{count}");
        }
    }
}
