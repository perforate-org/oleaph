//! What a replica asks its driver to do after each event, in an order the
//! types enforce: make the safety state durable, then send.

use std::collections::{BTreeMap, BTreeSet};

use super::annals::Annals;
use super::leaves::{Forge, Recipe};
use crate::attest::StateCertificate;
use crate::chain::block::{Block, prune};
use crate::chain::vote::Seal;
use crate::checkpoint::{CheckpointCertificate, Height, Succession};
use crate::committee::Vouchers;
use crate::core::Message;
use crate::rejection::Rejection;
use std::io::{self, Write};

use oleaph_codec::{DecodeError, Reader};

use crate::chain::vote::{BlockId, Vote};
use crate::view::{Rank, View};
use crate::wire::{put_count, put_view, read_count, read_view};

/// What a replica must not forget across a crash, so that it signs with
/// no LMS leaf twice and keeps its word.
///
/// The view it is in, so that it never shares notarization in a view it
/// left, nor finalization in one it left before; the block of each rank
/// it shared notarization for there, so that it shares for no second one
/// of a rank, and shares finalization only for a block it notarized
/// alone; and the last view it proposed in, so that it never proposes two
/// blocks in a view.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Safety {
    view: View,
    noted: BTreeSet<(Rank, BlockId)>,
    proposed: View,
}

impl Safety {
    pub(crate) const fn new(view: View, noted: BTreeSet<(Rank, BlockId)>, proposed: View) -> Self {
        Self {
            view,
            noted,
            proposed,
        }
    }

    /// The view the replica is in.
    #[must_use]
    pub const fn view(&self) -> View {
        self.view
    }

    /// The blocks the replica shared notarization for in its view, by
    /// rank: one of each rank, but of the top rank, when its proposer
    /// equivocated.
    #[must_use]
    pub const fn noted(&self) -> &BTreeSet<(Rank, BlockId)> {
        &self.noted
    }

    /// The last view the replica proposed in.
    #[must_use]
    pub const fn proposed(&self) -> View {
        self.proposed
    }

    pub(crate) fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        put_view(out, self.view)?;
        put_view(out, self.proposed)?;
        put_count(out, self.noted.len())?;
        self.noted.iter().try_for_each(|(rank, block)| {
            out.write_all(&[rank.get()])?;
            block.encode(out)
        })
    }

    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let view = read_view(reader)?;
        let proposed = read_view(reader)?;
        let mut noted = BTreeSet::new();
        for _ in 0..read_count(reader)? {
            let rank = Rank::new(reader.read()?).ok_or(DecodeError::Invalid)?;
            let share = (rank, BlockId::decode(reader)?);
            if noted.last().is_some_and(|last| *last >= share) {
                return Err(DecodeError::Invalid);
            }
            let _first = noted.insert(share);
        }
        Ok(Self {
            view,
            noted,
            proposed,
        })
    }
}

/// Where a message goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum To {
    /// Every other member.
    Others,
    /// One other member.
    One(oleaph_consensus::NodeId),
}

/// A message to send.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Outgoing {
    to: To,
    message: Message,
}

impl Outgoing {
    pub(crate) const fn new(to: To, message: Message) -> Self {
        Self { to, message }
    }

    /// Where it goes.
    #[cfg(test)]
    pub(crate) const fn to(&self) -> To {
        self.to
    }

    /// What it says.
    #[cfg(test)]
    pub(crate) const fn message(&self) -> &Message {
        &self.message
    }
}

/// A timer to arm.
///
/// When it expires, the driver hands the replica
/// [`Event::Expired`](crate::Event::Expired) with its view.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Timer {
    view: View,
    wait: Wait,
}

/// How long a timer runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[non_exhaustive]
pub enum Wait {
    /// The driver's delay between ranks: the next rank's turn comes.
    Rank,
    /// The driver's base timeout doubled this many times, at most three:
    /// the view made no progress, and the replica sends again what it
    /// sent, in case it was lost.
    Stall(u32),
}

impl Timer {
    pub(crate) const fn new(view: View, wait: Wait) -> Self {
        Self { view, wait }
    }

    /// The view it is for.
    #[must_use]
    pub const fn view(&self) -> View {
        self.view
    }

    /// How long it runs.
    #[must_use]
    pub const fn wait(&self) -> Wait {
        self.wait
    }
}

/// What carries out a step's [`Effects`]: the node a replica runs on.
pub trait Act {
    /// Applies `block`, the next decided block, after which `annals`
    /// holds what the epoch's decided blocks record, which a checkpoint
    /// there keeps. Every
    /// honest replica decides the same blocks in the same order.
    fn decide(&mut self, block: &Block, annals: &Annals);

    /// Learns that `block`, the last block decided, ends the epoch: the
    /// state there, with `annals`, is a checkpoint, wherever the
    /// interval falls, for the committee to certify and the next one to
    /// start from.
    fn end(&mut self, block: BlockId, annals: &Annals);

    /// Learns that a quorum certified `certificate`'s checkpoint, which
    /// the state it applied must match at that height.
    fn certify(&mut self, certificate: &CheckpointCertificate);

    /// Learns that more than `f` members attested the state it is at
    /// with `certificate`, which a client may take as the committee's word
    /// for it.
    fn attest(&mut self, certificate: &StateCertificate);

    /// Sends `message` where `to` says.
    fn send(&mut self, to: To, message: &Message);

    /// Arms `timer`, replacing any armed before.
    fn wait(&mut self, timer: Timer);

    /// Makes the LMS key `forge` asks for, away from the replica, and
    /// hands it back as an [`Event::Forged`](crate::Event::Forged). A
    /// driver that never does signs with the identity key alone.
    fn forge(&mut self, forge: Forge);
}

/// What a replica asks of its driver after an event, once its
/// [`Safety`] is durable.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Effects {
    messages: Vec<Outgoing>,
    /// Each with the turns on record after it.
    decided: Vec<(Block, Annals)>,
    end: Option<(BlockId, Annals)>,
    certified: Option<CheckpointCertificate>,
    attested: Option<StateCertificate>,
    timer: Option<Timer>,
    forges: Vec<Forge>,
    rejected: Option<Rejection>,
}

/// When the records of a step must be durable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Due {
    /// Before its effects are carried out: they tell others what the
    /// replica may not take back after a crash, a share above all, or
    /// start what it must find again on restart.
    Now,
    /// With the next sync: its effects promise nothing it alone stands
    /// behind, as applying a block a quorum finalized, and the log's
    /// order makes that sync cover them before anything it sends next.
    Later,
}

impl Effects {
    /// When the records of the step that asks for these effects must be
    /// durable.
    pub(crate) const fn due(&self) -> Due {
        if self.messages.is_empty() && self.end.is_none() && self.forges.is_empty() {
            Due::Later
        } else {
            Due::Now
        }
    }

    pub(crate) fn send(&mut self, to: To, message: Message) {
        self.messages.push(Outgoing::new(to, message));
    }

    pub(crate) fn decide(&mut self, block: Block, annals: Annals) {
        self.decided.push((block, annals));
    }

    /// Has the driver take the state at `block`, which ends the epoch,
    /// with `annals`. An epoch ends at one block, so the first one
    /// stands.
    pub(crate) fn end(&mut self, block: BlockId, annals: Annals) {
        let _first = self.end.get_or_insert((block, annals));
    }

    /// Hands on `certificate`. Should a step certify two checkpoints,
    /// the newer one says all the older one does.
    pub(crate) fn certify(&mut self, certificate: CheckpointCertificate) {
        let newer = self
            .certified
            .as_ref()
            .is_none_or(|older| certificate.supersedes(older));
        if newer {
            self.certified = Some(certificate);
        }
    }

    /// Hands on `certificate`, unless the step attested more already.
    pub(crate) fn attest(&mut self, certificate: StateCertificate) {
        let newer = self
            .attested
            .as_ref()
            .is_none_or(|older| certificate.supersedes(older));
        if newer {
            self.attested = Some(certificate);
        }
    }

    /// Arms `timer`. A step waits in one view only, the newest it
    /// reached, so the timer of a later view, or a later attempt in the
    /// same view, replaces an earlier one, and never the other way round.
    pub(crate) fn arm(&mut self, timer: Timer) {
        self.timer = self.timer.max(Some(timer));
    }

    pub(crate) fn forge(&mut self, forge: Forge) {
        self.forges.push(forge);
    }

    pub(crate) fn reject(&mut self, rejection: Rejection) {
        let _first: &mut Rejection = self.rejected.get_or_insert(rejection);
    }

    /// Has `act` carry the effects out: apply the decided blocks, in
    /// order, then take the state at the end of the epoch, then take in
    /// the certified checkpoint and the attested state, then send the messages, in order, then
    /// arm the timer, then make the keys asked for.
    pub fn carry_out(&self, act: &mut impl Act) {
        for (block, annals) in &self.decided {
            act.decide(block, annals);
        }
        if let Some((block, annals)) = &self.end {
            act.end(*block, annals);
        }
        if let Some(certificate) = &self.certified {
            act.certify(certificate);
        }
        if let Some(certificate) = &self.attested {
            act.attest(certificate);
        }
        for outgoing in &self.messages {
            act.send(outgoing.to, &outgoing.message);
        }
        if let Some(timer) = self.timer {
            act.wait(timer);
        }
        for forge in &self.forges {
            act.forge(*forge);
        }
    }

    /// The keys to make.
    #[cfg(test)]
    pub(crate) fn forges(&self) -> &[Forge] {
        &self.forges
    }

    /// The messages to send, in order.
    #[cfg(test)]
    pub(crate) fn messages(&self) -> &[Outgoing] {
        &self.messages
    }

    /// The state attested, if a certificate came of it.
    #[cfg(test)]
    pub(crate) const fn attested(&self) -> Option<&StateCertificate> {
        self.attested.as_ref()
    }

    /// The checkpoint certified, if one was.
    #[cfg(test)]
    pub(crate) const fn certified(&self) -> Option<&CheckpointCertificate> {
        self.certified.as_ref()
    }

    /// The block that ends the epoch, if the step reached it.
    #[cfg(test)]
    pub(crate) fn ended(&self) -> Option<BlockId> {
        self.end.as_ref().map(|(block, _)| *block)
    }

    /// The blocks decided, in the order to apply them.
    #[cfg(test)]
    pub(crate) fn decided(&self) -> Vec<Block> {
        self.decided
            .iter()
            .map(|(block, _)| block.clone())
            .collect()
    }

    /// The timer to arm, replacing any armed before.
    #[cfg(test)]
    pub(crate) const fn timer(&self) -> Option<Timer> {
        self.timer
    }

    /// Why the replica ignored the message of the event, if it did.
    #[must_use]
    pub const fn rejected(&self) -> Option<Rejection> {
        self.rejected
    }
}

/// One thing a replica must not forget.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Record {
    /// A block whose body it holds.
    Block(Block),
    /// The seal of the proposal of a block of its view or a later one,
    /// which it holds: it may have to pass the proposal on again, to
    /// replicas it did not reach, after a restart too.
    Seal(View, BlockId, Seal),
    /// A share it cast, which it may have to send again, after a restart
    /// too: a certificate it helped to form may be one no replica holds
    /// any longer.
    Vote(Vote),
    /// Its safety state.
    Safety(Safety),
    /// The last block it decided, and its view.
    Committed(BlockId, View),
    /// The newest checkpoint the committee certified that the replica
    /// keeps the state of: the blocks it decided up to it are forgotten.
    Checkpoint(CheckpointCertificate),
    /// How an epoch succeeded the one before. Once a new one is written,
    /// all the replica knew of the epoch before but its end is forgotten.
    Epoch(Succession),
    /// How it made its LMS key that signs from the view, in this epoch.
    Leaf(View, Recipe),
}

/// Blocks by their ids.
pub(crate) type Blocks = BTreeMap<BlockId, Block>;

/// The seals of the proposals of blocks, by their views and ids.
pub(crate) type Heard = BTreeMap<(View, BlockId), Seal>;

/// What a replica sent that it may have to send again: the proposals it
/// heard, and the shares it cast.
pub(crate) type Sent = (Heard, Vec<Vote>);

/// What a replica recovers, taken apart: its safety state, the blocks it
/// holds and what it sent, the last block it decided and its view, the
/// newest checkpoint certified, and how each epoch succeeded the one
/// before.
pub(crate) type Parts = (
    Safety,
    (Blocks, Sent),
    (BlockId, View),
    Option<CheckpointCertificate>,
    Vec<Succession>,
);

/// What a replica remembers from before it stopped: enough to rejoin
/// without voting twice in a view, voting against its lock or deciding a
/// block again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Recovered {
    safety: Safety,
    blocks: BTreeMap<BlockId, Block>,
    /// The seals of the proposals of blocks it holds.
    heard: Heard,
    /// The shares it cast of views it did not decide.
    cast: Vec<Vote>,
    committed: (BlockId, View),
    /// The newest certified checkpoint it keeps the state of, and that
    /// state's bytes, which the certificate names, once the journal loaded
    /// them.
    base: Option<(CheckpointCertificate, Option<Vec<u8>>)>,
    /// How each epoch since the charter's succeeded the one before,
    /// oldest first.
    eras: Vec<Succession>,
    /// The turns on record at that checkpoint.
    annals: Annals,
    /// How it made its LMS keys of the epoch, by the view each signs
    /// from.
    leaves: BTreeMap<View, Recipe>,
}

impl Default for Recovered {
    /// A replica that never ran.
    fn default() -> Self {
        Self {
            safety: Safety::default(),
            blocks: BTreeMap::new(),
            heard: BTreeMap::new(),
            cast: Vec::new(),
            committed: (BlockId::GENESIS, View::GENESIS),
            base: None,
            eras: Vec::new(),
            annals: Annals::default(),
            leaves: BTreeMap::new(),
        }
    }
}

impl Recovered {
    /// Takes in `record`, written after every record before it.
    pub(crate) fn note(&mut self, record: Record) {
        match record {
            Record::Block(block) => {
                let _stored: &mut Block = self.blocks.entry(block.id()).or_insert(block);
            }
            Record::Seal(view, block, seal) => {
                let _heard: Option<Seal> = self.heard.insert((view, block), seal);
            }
            Record::Vote(vote) => self.cast.push(vote),
            Record::Safety(safety) => self.safety = safety,
            Record::Committed(block, view) => self.committed = (block, view),
            Record::Checkpoint(certificate) => {
                prune(&mut self.blocks, certificate.block(), certificate.view());
                self.base = Some((certificate, None));
                self.annals = Annals::default();
            }
            // Written again with every compaction, so only a new one starts
            // afresh. It follows the checkpoint that ended the epoch
            // before, whose state it starts from.
            Record::Leaf(since, recipe) => {
                let _replaced: Option<Recipe> = self.leaves.insert(since, recipe);
            }
            Record::Epoch(succession) => {
                if !self.eras.contains(&succession) {
                    let mut eras = std::mem::take(&mut self.eras);
                    eras.push(succession);
                    *self = Self {
                        eras,
                        base: self.base.take(),
                        ..Self::default()
                    };
                }
            }
        }
    }

    /// How each epoch since the charter's succeeded the one before.
    #[cfg(test)]
    pub(crate) fn eras(&self) -> &[Succession] {
        &self.eras
    }

    /// Who decided [`Recovered::decided`]: the committee the last change
    /// it holds made, in that epoch's domain, or else the charter's,
    /// `charter`.
    #[must_use]
    pub fn vouchers(&self, charter: Vouchers) -> Vouchers {
        self.eras.last().map_or(charter, Succession::vouchers)
    }

    /// The certified checkpoint whose state the replica kept, if any.
    pub(crate) fn checkpoint(&self) -> Option<&CheckpointCertificate> {
        self.base.as_ref().map(|(certificate, _)| certificate)
    }

    /// Takes in `state`, the bytes of the state at its checkpoint, which
    /// holds `annals`.
    pub(crate) fn rest_on(&mut self, state: Vec<u8>, annals: Annals) {
        if let Some((_, base)) = &mut self.base {
            *base = Some(state);
            self.annals = annals;
        }
    }

    /// How it made its LMS keys of the epoch, by the view each signs
    /// from.
    pub(crate) fn leaves(&self) -> impl Iterator<Item = (View, Recipe)> + '_ {
        self.leaves.iter().map(|(since, recipe)| (*since, *recipe))
    }

    /// The turns on record at its checkpoint: none before any.
    pub(crate) const fn annals(&self) -> &Annals {
        &self.annals
    }

    /// The bytes of the state to apply [`Recovered::decided`] to, its
    /// height, and the block it stands after with that block's view: the
    /// kept state at the checkpoint, or none before any block.
    pub(crate) const fn start(&self) -> Option<(&[u8], Height, (BlockId, View))> {
        match &self.base {
            Some((certificate, Some(state))) => Some((
                state.as_slice(),
                certificate.height(),
                (certificate.block(), certificate.view()),
            )),
            Some((_, None)) | None => None,
        }
    }

    /// The blocks the replica decided past its checkpoint, oldest first,
    /// so that a state machine can apply them again.
    #[must_use]
    pub fn decided(&self) -> Vec<&Block> {
        let after = self
            .checkpoint()
            .map_or(BlockId::GENESIS, CheckpointCertificate::block);
        let mut chain = Vec::new();
        let mut id = self.committed.0;
        while id != after {
            let Some(block) = self.blocks.get(&id) else {
                break;
            };
            chain.push(block);
            id = block.parent();
        }
        chain.reverse();
        chain
    }

    pub(crate) fn into_parts(self) -> Parts {
        let certified = self.base.map(|(certificate, _)| certificate);
        (
            self.safety,
            (self.blocks, (self.heard, self.cast)),
            self.committed,
            certified,
            self.eras,
        )
    }
}

/// The outcome of one event.
///
/// The messages it sends may include a vote or a timeout, which commit
/// the replica to never voting again in that view, so they are only to be
/// had once what the event changed is durable:
/// [`Journal::persist`](crate::Journal::persist) writes it down and hands
/// them over.
#[derive(Debug, Clone, PartialEq, Eq)]
#[must_use = "a step's messages and decisions are lost unless it is persisted"]
pub struct Step {
    records: Vec<Record>,
    effects: Effects,
}

impl Step {
    pub(crate) const fn new(records: Vec<Record>, effects: Effects) -> Self {
        Self { records, effects }
    }

    /// The safety state the event moved the replica to, if it did.
    #[must_use]
    pub fn safety(&self) -> Option<&Safety> {
        self.records.iter().find_map(|record| match record {
            Record::Safety(safety) => Some(safety),
            Record::Block(_)
            | Record::Seal(..)
            | Record::Vote(_)
            | Record::Committed(..)
            | Record::Checkpoint(_)
            | Record::Epoch(..)
            | Record::Leaf(..) => None,
        })
    }

    /// What to do, taken without writing anything down: for tests and
    /// simulations, which keep the records themselves.
    #[cfg(test)]
    pub(crate) fn persisted(self) -> Effects {
        self.effects
    }

    pub(crate) fn into_parts(self) -> (Vec<Record>, Effects) {
        (self.records, self.effects)
    }
}
