//! Blocks of commands, and a leader's proposal of one.

use std::collections::BTreeMap;
use std::hash::{BuildHasher as _, RandomState};
use std::io::{self, Write};
use std::sync::atomic::{AtomicU64, Ordering};

use oleaph_codec::{DecodeError, Reader};
use oleaph_consensus::NodeId;
use oleaph_crypto::{Signature, SigningKey};

use crate::committee::{ChangeCertificate, Committee, Domain};
use crate::rejection::Rejection;
use crate::timeout::TimeoutCertificate;
use crate::view::{Time, View};
use crate::vote::{BlockId, Justify};
use crate::wire::{
    put_commands, put_node, put_signature, put_view, read_commands, read_node, read_signature,
    read_view,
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

/// What a proposal's signature is over, after the domain.
const PROPOSAL: &[u8] = b"oleaph-bft proposal";

/// Commands proposed in a view, on top of the block its certificate
/// certifies: the parent. Blocks chain by their parents back to genesis.
///
/// The commands are opaque here: the shard above decides what they mean,
/// and applies them in the order their blocks commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Block {
    view: View,
    justify: Justify,
    time: Time,
    commands: Vec<Vec<u8>>,
    id: BlockId,
}

impl Block {
    /// The block of `commands` in `view`, extending the block `justify`
    /// certifies, proposed at `time` by its leader's clock.
    #[must_use]
    pub fn new(view: View, justify: Justify, time: Time, commands: Vec<Vec<u8>>) -> Self {
        let id = id(view, &justify, time, &commands);
        Self {
            view,
            justify,
            time,
            commands,
            id,
        }
    }

    /// The block of `commands` in `view`, at the start of time.
    #[cfg(test)]
    pub(crate) fn untimed(view: View, justify: Justify, commands: Vec<Vec<u8>>) -> Self {
        Self::new(view, justify, Time::ZERO, commands)
    }

    /// When its leader proposed it, by the leader's clock: no later than
    /// [`DRIFT`](crate::DRIFT) past the clock of any correct replica that
    /// voted for it, but maybe earlier than its parent.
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
        self.justify.encode(out)?;
        out.write_all(&self.time.get().to_le_bytes())?;
        put_commands(out, &self.commands)
    }

    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let view = read_view(reader)?;
        let justify = Justify::decode(reader)?;
        let time = Time::new(reader.read()?);
        Ok(Self::new(view, justify, time, read_commands(reader)?))
    }
}

/// What one command of a block asks: a command for the shard, or the
/// change of committee that ends the epoch.
///
/// It encodes as a tag byte, then the [`Ingress`], or the change
/// certificate.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Order {
    /// A command for the shard above, which decides what it means, as a
    /// client submitted it.
    Command(Ingress),
    /// A committee change, which ends the epoch at the block that holds
    /// it once the committee admits it.
    Change(ChangeCertificate),
}

const COMMAND: u8 = 0;
const CHANGE: u8 = 1;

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
        }
    }

    /// The order `bytes` encode.
    ///
    /// # Errors
    ///
    /// When they encode none: a faulty leader proposed them.
    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut reader = Reader::new(bytes);
        match reader.read::<u8>()? {
            COMMAND => Ok(Self::Command(Ingress::decode(&mut reader)?)),
            CHANGE => {
                let certificate = ChangeCertificate::decode(&mut reader)?;
                reader.finish()?;
                Ok(Self::Change(certificate))
            }
            other => Err(DecodeError::Tag(other)),
        }
    }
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
/// with a nonce and the time past which it may no longer apply.
///
/// A client may hand the same ingress to several replicas, since it
/// cannot tell which of them lie, and a faulty leader may propose one that
/// was decided before; the [`Ledger`](crate::Ledger) applies it once. The
/// nonce tells apart two submissions of the same command.
///
/// It encodes as its expiry, its nonce, and the command's bytes as they
/// are, to the end.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ingress {
    expiry: Time,
    nonce: Nonce,
    command: Vec<u8>,
}

impl Ingress {
    /// `command`, which may apply in no block whose time is past `expiry`.
    #[must_use]
    pub const fn new(expiry: Time, nonce: Nonce, command: Vec<u8>) -> Self {
        Self {
            expiry,
            nonce,
            command,
        }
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
            .update(&self.command);
        IngressId(*hasher.finalize().as_bytes())
    }

    pub(crate) fn encode(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.expiry.get().to_le_bytes());
        out.extend_from_slice(self.nonce.as_bytes());
        out.extend_from_slice(&self.command);
    }

    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let expiry = Time::new(reader.read()?);
        let nonce = Nonce(reader.read()?);
        Ok(Self::new(expiry, nonce, reader.rest().to_vec()))
    }
}

/// The id of a block: a hash over every field, each length-prefixed so
/// that no two blocks share an encoding. The certificate counts by its
/// view and block alone, since every certificate of one view certifies the
/// same block.
fn id(view: View, justify: &Justify, time: Time, commands: &[Vec<u8>]) -> BlockId {
    let mut hasher = blake3::Hasher::new_derive_key(ID_CONTEXT);
    let _header = hasher
        .update(&view.get().to_le_bytes())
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

/// The bytes a proposal of `block` signs.
fn statement(domain: Domain, block: BlockId) -> Vec<u8> {
    [domain.as_bytes().as_slice(), PROPOSAL, block.as_bytes()].concat()
}

/// A leader proposes a block in its view. When the view before ended in a
/// timeout, it shows the timeout certificate that let it start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Proposal {
    block: Block,
    timeout: Option<TimeoutCertificate>,
    proposer: NodeId,
    signature: Signature,
}

impl Proposal {
    /// `proposer`'s proposal of `block`, after `timeout` when the view
    /// before timed out.
    #[must_use]
    pub fn sign(
        key: &SigningKey,
        domain: Domain,
        proposer: NodeId,
        block: Block,
        timeout: Option<TimeoutCertificate>,
    ) -> Self {
        let signature = key.sign(&statement(domain, block.id()));
        Self {
            block,
            timeout,
            proposer,
            signature,
        }
    }

    /// The block proposed.
    #[must_use]
    pub const fn block(&self) -> &Block {
        &self.block
    }

    /// The timeout certificate of the view before, if it timed out.
    #[must_use]
    pub const fn timeout(&self) -> Option<&TimeoutCertificate> {
        self.timeout.as_ref()
    }

    /// Who proposed it.
    #[must_use]
    pub const fn proposer(&self) -> NodeId {
        self.proposer
    }

    /// Checks that the leader of the block's view signed it, that every
    /// certificate it carries checks out, and that they justify the view:
    /// the block extends a certificate from the view right before, or the
    /// view before timed out and the block extends a certificate at least
    /// as new as any signer of the timeout knew.
    ///
    /// # Errors
    ///
    /// When the proposer does not lead the view, the signature is not
    /// theirs, a certificate does not check out, or they do not justify
    /// the view.
    pub fn verify(&self, committee: &Committee, domain: Domain) -> Result<(), Rejection> {
        let view = self.block.view;
        if committee.leader(view) != Some(self.proposer) {
            return Err(Rejection::NotLeader(self.proposer, view));
        }
        let message = statement(domain, self.block.id);
        committee.check(self.proposer, &message, &self.signature)?;
        let extends = self.block.justify.view();
        let after_timeout = self
            .timeout
            .as_ref()
            .is_some_and(|timeout| timeout.justifies(view, extends));
        if !view.follows(extends) && !after_timeout {
            return Err(Rejection::Unjustified(view));
        }
        self.block.justify.verify(committee, domain)?;
        self.timeout
            .as_ref()
            .map_or(Ok(()), |timeout| timeout.verify(committee, domain))
    }

    /// The block and the timeout certificate, once [`Proposal::verify`]
    /// finds them valid.
    ///
    /// # Errors
    ///
    /// As [`Proposal::verify`].
    pub fn open(
        self,
        committee: &Committee,
        domain: Domain,
    ) -> Result<(Block, Option<TimeoutCertificate>), Rejection> {
        self.verify(committee, domain)?;
        Ok((self.block, self.timeout))
    }

    pub(crate) fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        self.block.encode(out)?;
        match &self.timeout {
            None => out.write_all(&[0])?,
            Some(timeout) => {
                out.write_all(&[1])?;
                timeout.encode(out)?;
            }
        }
        put_node(out, self.proposer)?;
        put_signature(out, &self.signature)
    }

    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let block = Block::decode(reader)?;
        let timeout = match reader.read::<u8>()? {
            0 => None,
            1 => Some(TimeoutCertificate::decode(reader)?),
            other => return Err(DecodeError::Tag(other)),
        };
        Ok(Self {
            block,
            timeout,
            proposer: read_node(reader)?,
            signature: read_signature(reader)?,
        })
    }
}

#[cfg(test)]
mod orders {
    use oleaph_codec::DecodeError;
    use proptest::prelude::*;

    use std::collections::BTreeSet;

    use oleaph_codec::Reader;

    use super::{Ingress, Nonce, Order};
    use crate::fixture::change_to;
    use crate::view::Time;

    #[test]
    fn fresh_nonces_differ() {
        let nonces: BTreeSet<Nonce> = (0..100).map(|_| Nonce::fresh()).collect();
        assert_eq!(nonces.len(), 100, "all different");
    }

    #[test]
    fn every_field_counts_in_the_id() {
        let ingress = Ingress::new(Time::new(5), Nonce::new([1; 16]), b"put".to_vec());
        let others = [
            Ingress::new(Time::new(6), Nonce::new([1; 16]), b"put".to_vec()),
            Ingress::new(Time::new(5), Nonce::new([2; 16]), b"put".to_vec()),
            Ingress::new(Time::new(5), Nonce::new([1; 16]), b"pot".to_vec()),
        ];
        for other in others {
            assert_ne!(ingress.id(), other.id(), "{other:?}");
        }
        let again = Ingress::new(Time::new(5), Nonce::new([1; 16]), b"put".to_vec());
        assert_eq!(ingress.id(), again.id(), "the same");
        assert_eq!(ingress.expiry(), Time::new(5), "expiry");
        assert_eq!(ingress.command(), b"put", "command");
    }

    proptest! {
        #[test]
        fn ingress_round_trips(
            expiry in any::<u64>(),
            nonce in any::<[u8; 16]>(),
            command in proptest::collection::vec(any::<u8>(), 0..32),
        ) {
            let ingress = Ingress::new(Time::new(expiry), Nonce::new(nonce), command);
            let mut out = Vec::new();
            ingress.encode(&mut out);
            let mut reader = Reader::new(&out);
            prop_assert_eq!(Ingress::decode(&mut reader), Ok(ingress));
            prop_assert!(reader.finish().is_ok(), "all of it");
        }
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
        assert_eq!(Order::decode(&[7, 1]), Err(DecodeError::Tag(7)), "unknown");
        assert!(Order::decode(&[]).is_err(), "empty");
    }

    proptest! {
        #[test]
        fn commands_round_trip(
            expiry in any::<u64>(),
            nonce in any::<[u8; 16]>(),
            bytes in proptest::collection::vec(any::<u8>(), 0..64),
        ) {
            let ingress = Ingress::new(Time::new(expiry), Nonce::new(nonce), bytes);
            let order = Order::Command(ingress);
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
    use crate::fixture::{DOMAIN, committee, key};
    use std::collections::BTreeMap;

    use super::{Block, Proposal, prune};
    use crate::committee::Domain;
    use crate::rejection::Rejection;
    use crate::timeout::TimeoutCertificate;
    use crate::view::Time;
    use crate::view::View;
    use crate::vote::{BlockId, Certificate, Justify};

    fn certified(view: u64, block: u8) -> Justify {
        Justify::Certified(Certificate::new(
            View::new(view),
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
                View::new(5),
                certified(4, 1),
                Time::new(1),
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
        let leader = committee().leader(View::new(5)).unwrap();
        let block = Block::untimed(View::new(5), Justify::Genesis, Vec::new());
        let short = TimeoutCertificate::new(View::new(4), BTreeMap::new(), Justify::Genesis);
        let proposal = Proposal::sign(
            &key(leader.get()),
            DOMAIN,
            leader,
            block.clone(),
            Some(short.clone()),
        );
        assert_eq!(proposal.timeout(), Some(&short), "its timeout");
        assert_eq!(
            proposal.verify(&committee(), DOMAIN),
            Err(Rejection::Short { have: 0, need: 3 }),
            "timeout"
        );
        let bad_justify = Block::untimed(View::new(5), certified(4, 1), Vec::new());
        let second = Proposal::sign(&key(leader.get()), DOMAIN, leader, bad_justify, None);
        assert_eq!(
            second.verify(&committee(), DOMAIN),
            Err(Rejection::Short { have: 0, need: 3 }),
            "justify"
        );
        let third = Proposal::sign(&key(leader.get()), DOMAIN, leader, block, None);
        assert_eq!(
            third.verify(&committee(), DOMAIN),
            Err(Rejection::Unjustified(View::new(5))),
            "skips views"
        );
        let first = committee().leader(View::new(1)).unwrap();
        let valid = Block::untimed(View::new(1), Justify::Genesis, Vec::new());
        let fourth = Proposal::sign(&key(first.get()), DOMAIN, first, valid.clone(), None);
        assert_eq!(fourth.verify(&committee(), DOMAIN), Ok(()), "valid");
        assert_eq!(fourth.timeout(), None, "no timeout");
        assert_eq!(
            fourth.verify(&committee(), Domain::new([9; 32])),
            Err(Rejection::Forged(first)),
            "another shard's"
        );
        assert_eq!(
            fourth.open(&committee(), DOMAIN),
            Ok((valid, None)),
            "opened"
        );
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
