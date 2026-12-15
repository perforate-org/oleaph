//! A replica of a shard as a node runs it: the [`Core`] driven by the
//! messages and timers of its [`Host`], each step written down by its
//! [`Journal`] before it acts, and the decided blocks applied by its
//! [`Ledger`]. It is the shard's [`Replicated`] replica for the layers
//! above consensus.
//!
//! Every replica takes writes: a command goes from the replica it was
//! given to on to the proposers of its view, and returns once a block
//! that holds it is decided and applied. A committee with nothing to
//! decide proposes nothing, and stays in its view. Reads see the
//! replica's own decided state ([`Reads::Decided`]).

use oleaph_storage::Sure as _;
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::mem;
use std::ops::Bound;
use std::time::{Duration, SystemTime};

use futures_channel::oneshot;
use oleaph_consensus::{
    Duty, Error, Members, NodeId, Peer, Reads, Replicated, Result, Route, Transaction,
};
use oleaph_crypto::merkle::Digest;
use oleaph_crypto::{Principal, Signature, SigningKey, VerifyingKey};
use oleaph_shard::{Applied, Ceiling, Shard, Split};
use oleaph_storage::{Command, Draft, Finished, KeyValue, KvState, Memory, Outcome, Span, Version};
use parking_lot::Mutex;

pub(crate) use self::receipts::Receipts;
pub use self::receipts::{LIFETIME, Lookup, Receipt, WINDOW};
use crate::attest::{Attesting, StateCertificate};
use crate::chain::block::{Block, Ingress, IngressId, Nonce, Order, SignedBatch, SignedIngress};
use crate::chain::vote::{BlockId, Introductions};
use crate::checkpoint::{
    Checkpoint, CheckpointCertificate, Height, Manifest, Milestone, Own, Part, Succession, Verdict,
};
use crate::committee::{
    Change, ChangeCertificate, Committee, Division, Domain, Endorsement, Signatures, Vouchers,
};
use crate::core::Message;
use crate::core::{Act, Record, Timer, To, Wait};
use crate::core::{Annals, Core, Event, Following, Track};
use crate::core::{Forge, Forged};
use crate::rejection::Rejection;
use crate::view::Epoch;
use crate::view::{Time, View};

pub(crate) use self::catchup::Catchup;
pub use self::certified::{Certified, Claim, Keys, Outline, Proof, Summary, Unproved, Vouched};
pub use self::feeds::{Feed, Feeds, Grant};
pub use self::grounds::{Grounds, Ungrounded};
pub use self::imports::{
    Asking, ImportId, ImportStep, Joining, Landing, Opening, STAGED_BYTES, Unimported,
};
pub use self::journal::{Journal, Keeping};
pub use self::ledger::{Admit, Ledger, Parted, Settled, Writers};
pub use self::listing::{Directory, Entries, Listed, Listing, Unlisted};
pub use self::rules::{Disallowed, Rules};
use self::states::Snapshot;
pub(crate) use self::states::{Depot, start};
pub use self::terms::{Amendment, AmendmentCertificate, Granted, Peers, Setting, Terms};

mod catchup;
mod certified;
mod feeds;
mod grounds;
mod imports;
mod journal;
mod ledger;
mod listing;
mod receipts;
mod recut;
mod rules;
mod states;
mod terms;

/// How long a view runs before the replica sends again what it sent in
/// it. Each stall in a row doubles it, up to eight times as long.
const BASE_TIMEOUT: Duration = Duration::from_secs(1);

/// What a replica needs from the node it runs on.
///
/// Both calls are made while the replica handles an event, so they must
/// not block or call back into the replica: queue the message, arm the
/// timer, and return.
pub trait Host: Send + Sync {
    /// Sends `message` to `to`. Delivery may fail: the protocol asks again
    /// for what it needs.
    fn send(&self, to: NodeId, message: &Message);

    /// Calls [`Replica::expire`] with `view` once `after` has passed. A
    /// later call replaces the timer.
    fn wake(&self, view: View, after: Duration);

    /// Learns that `node`, a member of a committee the replica follows,
    /// is at `peer`, in place of wherever it was: [`Host::send`] reaches
    /// it there from now on.
    fn meet(&self, node: NodeId, peer: &Peer);

    /// The key the node signs the ingress it proposes with, as a caller
    /// that the shard's writers may name.
    fn caller(&self) -> &SigningKey;

    /// Learns of `parted`, a shard a split of this one made as a decided
    /// block took a listing, for the node to start a replica of, if it
    /// sits in its committee. Every member learns of the same at the same
    /// block; a replica that replays its journal does not tell again (see
    /// [`Ledger::replay_parting`]).
    fn part(&self, parted: &Parted);

    /// The time on the node's clock, by which the replica dates the
    /// blocks it proposes and judges the ones it votes for.
    fn now(&self) -> Time {
        Time::of(SystemTime::now())
    }

    /// Makes the LMS key `forge` asks for, away from the replica, which
    /// can take seconds, and hands it to [`Replica::forged`]. A host that
    /// never does leaves the replica to sign with its identity key alone.
    fn forge(&self, _forge: Forge) {}
}

/// Whether a replica still runs.
#[derive(Debug)]
enum Health {
    Running,
    /// It holds no state yet: a split made the shard while its node took
    /// the state of the shard it split from, past the split. It takes the
    /// state at a checkpoint the shard's committee certified before it
    /// decides or serves anything.
    Awaiting,
    /// Its journal failed to write: it might forget what it would send,
    /// so it sends nothing until it is opened again.
    Stopped,
    /// Its state differs from the one the committee certified at the
    /// same height: it is not the shard's, and serves nothing more.
    Diverged(Checkpoint),
    /// The committee of the epoch has no place for it: it decides no
    /// more.
    Retired(Epoch),
}

impl Health {
    /// Why it no longer runs, if it does not.
    fn check(&self) -> Result<()> {
        match self {
            Self::Running => Ok(()),
            Self::Awaiting => Err(Error::Failed(
                "the replica awaits the state of its shard".into(),
            )),
            Self::Stopped => Err(Error::Failed(
                "the replica stopped: its journal failed to write".into(),
            )),
            Self::Diverged(mine) => Err(Error::Failed(
                format!(
                    "the replica stopped: its state at {} is not the one the committee certified",
                    mine.height()
                )
                .into(),
            )),
            Self::Retired(epoch) => Err(Error::Failed(
                format!("the replica retired: the committee of {epoch} leaves it out").into(),
            )),
        }
    }
}

#[derive(Debug)]
struct Inner {
    core: Core,
    journal: Journal,
    ledger: Ledger,
    /// The commands submitted here, by their bytes, with whoever waits for
    /// each to apply.
    waiting: BTreeMap<Vec<u8>, Vec<oneshot::Sender<Settled>>>,
    /// The checkpoints its state reached, for the core to share.
    /// The same checkpoint reached twice, by the interval and by the end
    /// of the epoch, is shared once.
    reached: BTreeSet<Checkpoint>,
    /// Those past the newest certified one, to judge against the
    /// certificates to come.
    own: Own,
    /// The newest checkpoint the committee certified.
    certified: Option<CheckpointCertificate>,
    /// The height and attested root of the state the core last heard of.
    stated: Option<(Height, Digest)>,
    /// The freshest certificate of the state the ledger is at.
    attested: Option<StateCertificate>,
    /// Whether the committee attests the state the last decided block
    /// made.
    attesting: Attesting,
    /// The state at it, as the replica takes it from the others when the
    /// blocks up to it are gone.
    catchup: Option<Catchup<CheckpointCertificate>>,
    /// The epoch a handoff showed it, which it starts once it holds the
    /// state of the newest checkpoint that epoch's committee certified.
    leap: Option<Succession>,
    /// Where the members of every committee it knows are: the charter's,
    /// then each epoch's, the newest last.
    peers: BTreeMap<NodeId, Peer>,
    health: Health,
}

impl Inner {
    /// Tells whoever waits for `command` how it settled. A waiter that gave
    /// up no longer listens.
    fn tell(&mut self, command: &[u8], settled: &Settled) {
        for waiter in self.waiting.remove(command).unwrap_or_default() {
            let _gone = waiter.send(settled.clone());
        }
    }

    /// Judges the replica's own checkpoint at the height of the certified
    /// one: it stops if its state differs, and forgets what came before
    /// if it agrees.
    fn judge(&mut self) {
        let Some(certified) = self.certified.clone() else {
            return;
        };
        match self.own.judge(&certified) {
            Verdict::Unknown => {}
            Verdict::Agrees => {
                let records = self.core.compact(&certified);
                self.settle(&certified, records);
            }
            Verdict::Differs(mine) => self.halt(Health::Diverged(mine)),
        }
    }

    /// Keeps `snapshot`, the state at a checkpoint the decided blocks
    /// reached, for the core to share and the committee to certify.
    fn reach(&mut self, snapshot: &Snapshot) {
        // One written behind comes first.
        self.collect(Journal::written_all);
        match self.journal.keep(snapshot) {
            Ok(checkpoint) => self.reached(checkpoint),
            Err(_) => self.halt(Health::Stopped),
        }
    }

    /// Hands `snapshot`, the state at a checkpoint the decided blocks
    /// reached, to the journal to keep, and takes the checkpoints it
    /// kept.
    fn hand(&mut self, snapshot: Snapshot) {
        match self.journal.hand(snapshot) {
            Ok(Some(checkpoint)) => self.reached(checkpoint),
            Ok(None) => {}
            Err(_) => self.halt(Health::Stopped),
        }
    }

    /// Takes the checkpoint whose state the journal wrote behind, if
    /// `written` hands one over.
    fn collect(&mut self, written: fn(&mut Journal) -> Option<io::Result<Checkpoint>>) {
        match written(&mut self.journal) {
            Some(Ok(checkpoint)) => self.reached(checkpoint),
            Some(Err(_)) => self.halt(Health::Stopped),
            None => {}
        }
    }

    /// Takes `checkpoint`, whose state is durable, for the core to share
    /// and the committee to certify.
    fn reached(&mut self, checkpoint: Checkpoint) {
        self.own.take(checkpoint);
        let _new = self.reached.insert(checkpoint);
        self.judge();
    }

    /// What became of `command`, which `settled` as the ledger saw it: a
    /// change is made only if it is the one the core decided ends the
    /// epoch.
    fn verdict(&self, command: &[u8], settled: Settled) -> Settled {
        let Settled::Change(epoch) = settled else {
            return settled;
        };
        let Ok(Order::Change(change)) = Order::decode(command) else {
            return Settled::Garbled;
        };
        self.core
            .made(&change)
            .map_or_else(Settled::Refused, |()| Settled::Change(epoch))
    }

    /// The newest certified checkpoint, if the replica's state is behind
    /// it.
    fn behind(&self) -> Option<&CheckpointCertificate> {
        self.certified
            .as_ref()
            .filter(|certified| certified.height() > self.ledger.height())
    }

    /// Starts taking the state at the newest certified checkpoint from the
    /// others, if it is behind it and not taking it already: a member told
    /// it the blocks up to it are gone.
    fn catch_up(&mut self) {
        let Some(certified) = self.behind() else {
            return;
        };
        if self
            .catchup
            .as_ref()
            .is_none_or(|catchup| catchup.height() < certified.height())
        {
            let state = Milestone::new(certified.height(), certified.root());
            self.catchup = Some(Catchup::new(certified.clone(), state));
        }
    }

    /// Asks again for what it is still taking, or stops taking it once its
    /// own blocks brought it as far.
    fn retry(&mut self) {
        if self.behind().is_none() {
            self.catchup = None;
        }
        if let Some(catchup) = self.catchup.as_mut() {
            catchup.again();
        }
    }

    /// What to ask the others for next, while it catches up.
    fn asks(&mut self) -> Vec<(NodeId, Message)> {
        if !matches!(self.health, Health::Running | Health::Awaiting) {
            return Vec::new();
        }
        let others = self.others();
        let Some(catchup) = self.catchup.as_mut() else {
            return Vec::new();
        };
        let height = catchup.height();
        let asks = catchup.asks(&others).into_iter();
        asks.map(|(member, part)| (member, Message::Want(height, part)))
            .collect()
    }

    /// Takes in `certificate`, a checkpoint its committee certified, while
    /// it awaits its state: the state to take, if newer than the one it
    /// takes already.
    fn hear(&mut self, certificate: CheckpointCertificate) {
        let vouchers = self.core.vouchers();
        let signed = certificate
            .verify(vouchers.committee(), vouchers.domain())
            .is_ok();
        if signed
            && self
                .certified
                .as_ref()
                .is_none_or(|known| certificate.supersedes(known))
        {
            self.certified = Some(certificate);
            self.catch_up();
        }
    }

    /// The other members of the committee that holds the state it takes:
    /// that of the epoch it leaps to, if any.
    fn others(&self) -> Vec<NodeId> {
        let node = self.core.node();
        self.committee()
            .members()
            .filter(|member| *member != node)
            .collect()
    }

    /// Takes the members of the epochs the core started, and of the one
    /// it leaps to, into `peers`, and tells `host` of those it did not
    /// know there.
    fn learn(&mut self, host: &impl Host) {
        let mut known = self.core.peers();
        known.extend(self.leap.iter().flat_map(Succession::peers));
        for (node, peer) in known {
            if self.peers.get(&node) != Some(&peer) {
                host.meet(node, &peer);
                drop(self.peers.insert(node, peer));
            }
        }
    }

    /// The committee of the epoch it leaps to, or else of its own.
    fn committee(&self) -> &Committee {
        self.leap
            .as_ref()
            .map_or_else(|| self.core.committee(), |leap| leap.change().committee())
    }

    /// Takes in the manifest of the state it catches up to, and the
    /// chunks of it that the states it kept hold already, and moves on to
    /// that state if those are all.
    fn take_manifest(&mut self, height: Height, manifest: Manifest) {
        let Some(mut catchup) = self.catchup.take() else {
            return;
        };
        if catchup.manifest(height, manifest) {
            // One it cannot read it takes from the others.
            let held: Vec<(u32, Vec<u8>)> = catchup
                .lacking()
                .into_iter()
                .filter_map(|(index, hash)| Some((index, self.journal.held(&hash).ok()??)))
                .collect();
            for (index, bytes) in held {
                let _named = catchup.chunk(height, index, bytes);
            }
        }
        self.advance(catchup);
    }

    /// Takes in a chunk of the state it catches up to, and moves on to
    /// that state once it has every chunk.
    fn take_chunk(&mut self, height: Height, index: u32, bytes: Vec<u8>) {
        let Some(mut catchup) = self.catchup.take() else {
            return;
        };
        let _named = catchup.chunk(height, index, bytes);
        self.advance(catchup);
    }

    /// Moves on to the state `catchup` took, once it has every chunk, or
    /// goes on taking it.
    fn advance(&mut self, catchup: Catchup<CheckpointCertificate>) {
        match catchup.finish() {
            Ok((certificate, encoded)) => self.install(&certificate, &encoded),
            Err(catchup) => self.catchup = Some(*catchup),
        }
    }

    /// Moves on to `encoded`, the state that `certificate` certifies,
    /// as if it had decided the blocks up to it. The commands that wait
    /// may or may not be among those blocks: their waiters learn the
    /// outcome is unknown.
    fn install(&mut self, certificate: &CheckpointCertificate, encoded: &[u8]) {
        // A state no further than its own, or one that does not decode: a
        // quorum of the committee is faulty, and the replica waits for
        // its own blocks.
        let Ok((snapshot, annals)) = self.ledger.restart(certificate, encoded) else {
            return;
        };
        // One written behind comes first.
        self.collect(Journal::written_all);
        let kept = self.journal.keep(&snapshot);
        if !kept.is_ok_and(|checkpoint| certificate.certifies(&checkpoint)) {
            self.halt(Health::Stopped);
            return;
        }
        let records = match self.leap.take() {
            Some(succession) => self.core.leap(succession, certificate, annals),
            None => self.core.rebase(certificate, annals),
        };
        // It holds its shard's state now, and decides from here on.
        if matches!(self.health, Health::Awaiting) {
            self.health = Health::Running;
        }
        self.settle(certificate, records);
        let _judged = self.own.judge(certificate);
        self.waiting.clear();
    }

    /// Writes down that the replica keeps the state `certificate`
    /// certifies, with `records`, all the core still knows, and moves on
    /// to the next epoch if the checkpoint ends this one: it retires if
    /// the next committee leaves it out.
    fn settle(&mut self, certificate: &CheckpointCertificate, compacted: Vec<Record>) {
        let (records, succeeded) = match self.core.succeed(certificate) {
            Some(records) => (records, Some(self.core.epoch())),
            None => (compacted, None),
        };
        if self.journal.compact(certificate, &records).is_err() {
            self.halt(Health::Stopped);
            return;
        }
        let node = self.core.node();
        if let Some(epoch) = succeeded
            && self.core.committee().key(node).is_none()
        {
            self.halt(Health::Retired(epoch));
        }
    }

    /// Follows `successions`, sent by a member of a later epoch with
    /// `newest`, and takes the state it must hold to move on, unless it
    /// holds it.
    fn follow(&mut self, successions: &[Succession], newest: Option<&CheckpointCertificate>) {
        match self.core.follow(successions, newest) {
            Ok(Some(Following::End(end))) => {
                self.certified = Some(end);
                // It decided up to the end itself, and only missed the
                // certificate, or it takes the state from the others.
                self.judge();
                self.catch_up();
            }
            Ok(Some(Following::Past(succession, newest))) => {
                // Left out of that epoch's committee, it has nothing to
                // take.
                if succession
                    .change()
                    .committee()
                    .key(self.core.node())
                    .is_none()
                {
                    self.halt(Health::Retired(succession.epoch()));
                    return;
                }
                self.leap = Some(*succession);
                self.certified = Some(newest);
                self.catch_up();
            }
            Ok(None) | Err(_) => {}
        }
    }

    /// Answers a replica catching up with `part` of the state kept at
    /// `height`, if it still keeps it.
    fn serve(&self, height: Height, part: Part) -> Option<Message> {
        match part {
            Part::Manifest => self
                .journal
                .manifest(height)
                .ok()
                .map(|manifest| Message::Manifest(height, manifest)),
            Part::Chunk(index) => self
                .journal
                .chunk(height, index)
                .ok()
                .flatten()
                .map(|bytes| Message::Chunk(height, index, bytes)),
        }
    }

    /// Stops the replica: whoever waits learns it stopped.
    fn halt(&mut self, health: Health) {
        self.health = health;
        self.waiting.clear();
    }

    /// The ledger, unless it awaits its shard's state: what it holds
    /// then is no state of the shard.
    fn held(&self) -> Result<&Ledger> {
        match self.health {
            Health::Awaiting => self.health.check().map(|()| &self.ledger),
            Health::Running | Health::Stopped | Health::Diverged(_) | Health::Retired(_) => {
                Ok(&self.ledger)
            }
        }
    }

    /// The shard and the version of its decided state.
    fn position(&self) -> Result<(Shard, Version)> {
        let ledger = self.held()?;
        Ok((ledger.shard().clone(), ledger.kv().version()))
    }
}

/// A replica carrying out its effects on its host.
struct Acting<'replica, H> {
    host: &'replica H,
    inner: &'replica mut Inner,
    /// The other members of the committee the step was taken in, which
    /// its messages are for even once the next committee takes over.
    others: Vec<NodeId>,
}

impl<H: Host> Act for Acting<'_, H> {
    fn decide(&mut self, block: &Block, annals: &Annals) {
        let vouchers = self.inner.core.vouchers();
        self.inner.attesting = Attesting::after(self.inner.ledger.now(), block.time());
        let outcomes = self.inner.ledger.apply(block, &vouchers);
        for (command, settled) in block.commands().iter().zip(outcomes) {
            for each in settled.parted() {
                self.host.part(each);
            }
            let settled = self.inner.verdict(command, settled);
            self.inner.tell(command, &settled);
        }
        // A state that does not encode never took its keys in.
        if let Ok(Some(snapshot)) = self.inner.ledger.checkpoint(annals) {
            self.inner.hand(snapshot);
        }
    }

    fn end(&mut self, block: BlockId, annals: &Annals) {
        // The state is at the block that ends the epoch, decided first.
        if self.inner.ledger.last() != block {
            return;
        }
        let Ok(snapshot) = self.inner.ledger.snapshot(annals) else {
            return;
        };
        self.inner.reach(&snapshot);
    }

    fn certify(&mut self, certificate: &CheckpointCertificate) {
        self.inner.certified = Some(certificate.clone());
        self.inner.judge();
    }

    fn attest(&mut self, certificate: &StateCertificate) {
        self.inner.attested = Some(certificate.clone());
    }

    fn send(&mut self, to: To, message: &Message) {
        match to {
            To::One(to) => self.host.send(to, message),
            To::Others => self
                .others
                .iter()
                .for_each(|member| self.host.send(*member, message)),
        }
    }

    fn wait(&mut self, timer: Timer) {
        let after = match timer.wait() {
            Wait::Rank => self.inner.core.pace().rank(),
            Wait::Stall(attempt) => BASE_TIMEOUT.saturating_mul(1_u32 << attempt.min(3)),
        };
        self.host.wake(timer.view(), after);
    }

    fn forge(&mut self, forge: Forge) {
        self.host.forge(forge);
    }
}

/// A replica of one shard, replicated by Byzantine fault tolerant
/// consensus.
#[derive(Debug)]
pub struct Replica<H> {
    host: H,
    inner: Mutex<Inner>,
}

impl<H: Host> Replica<H> {
    /// Starts `core`, which `journal` recovered, with `ledger` holding the
    /// state its decided blocks made, on `host`. `peers` are where the
    /// charter's committee is; where later ones are, the changes that
    /// start them tell.
    pub fn start(
        core: Core,
        journal: Journal,
        ledger: Ledger,
        peers: BTreeMap<NodeId, Peer>,
        host: H,
    ) -> Self {
        let health = if ledger.awaits() {
            Health::Awaiting
        } else {
            Health::Running
        };
        let replica = Self {
            host,
            inner: Mutex::new(Inner {
                core,
                journal,
                ledger,
                waiting: BTreeMap::new(),
                reached: BTreeSet::new(),
                own: Own::default(),
                certified: None,
                stated: None,
                attested: None,
                attesting: Attesting::Now,
                catchup: None,
                leap: None,
                peers,
                health,
            }),
        };
        {
            let inner = &mut replica.inner.lock();
            if matches!(inner.health, Health::Awaiting) {
                replica.await_state(inner);
            } else {
                replica.handle(inner, Event::Start);
            }
        }
        replica
    }

    /// Asks the others for the newest checkpoint their committee
    /// certified, by the genesis block, which none of them holds, and
    /// arms a timer to ask again: a replica that awaits its state is in
    /// no view whose timer would.
    fn await_state(&self, inner: &Inner) {
        for member in inner.others() {
            self.host.send(member, &Message::Fetch(BlockId::GENESIS));
        }
        self.host.wake(View::GENESIS, BASE_TIMEOUT);
    }

    /// Takes in `message`, which the transport authenticated as `from`'s.
    pub fn receive(&self, from: NodeId, message: Message) {
        self.take_in(&mut self.inner.lock(), from, message);
    }

    /// Takes in each of `messages`, in order, under one hold of its
    /// state: what a transport gathered while the replica was busy.
    pub fn receive_all(&self, messages: impl IntoIterator<Item = (NodeId, Message)>) {
        let inner = &mut self.inner.lock();
        for (from, message) in messages {
            self.take_in(inner, from, message);
        }
    }

    /// Takes `forged`, the LMS key [`Host::forge`] made.
    pub fn forged(&self, forged: Forged) {
        let inner = &mut self.inner.lock();
        self.handle(inner, Event::Forged(forged));
    }

    /// Gives up on `view` when the replica is still in it, and asks again
    /// for the state it catches up to.
    pub fn expire(&self, view: View) {
        let inner = &mut self.inner.lock();
        if matches!(inner.health, Health::Awaiting) {
            self.await_state(inner);
        } else {
            self.handle(inner, Event::Expired(view));
        }
        inner.retry();
        self.ask(inner);
    }

    /// Takes in `message` from `from`: the parts of a checkpoint's state
    /// here, the rest in the core.
    fn take_in(&self, inner: &mut Inner, from: NodeId, message: Message) {
        match inner.health {
            Health::Running => {}
            Health::Awaiting => {
                self.await_in(inner, message);
                return;
            }
            Health::Stopped | Health::Diverged(_) | Health::Retired(_) => return,
        }
        match message {
            Message::Want(height, part) => {
                if let Some(answer) = inner.serve(height, part) {
                    self.host.send(from, &answer);
                }
            }
            Message::Manifest(height, manifest) => inner.take_manifest(height, manifest),
            Message::Chunk(height, index, bytes) => inner.take_chunk(height, index, bytes),
            // Sent for a block the member let go: what came before it is
            // to be taken as state.
            message @ Message::Certified(_) => {
                self.handle(inner, Event::Received { from, message });
                inner.catch_up();
            }
            Message::Handoff(successions, newest) => {
                inner.follow(&successions, newest.as_ref());
                // Its own, for a sender further behind.
                let handoff = Message::Handoff(successions, newest);
                self.handle(
                    inner,
                    Event::Received {
                        from,
                        message: handoff,
                    },
                );
            }
            message @ (Message::Proposal(_)
            | Message::Vote(_)
            | Message::Certificate(_)
            | Message::Fetch(_)
            | Message::Deliver(_)
            | Message::Forward(_)
            | Message::Checkpoint(_)
            | Message::Attestation(_)) => self.handle(inner, Event::Received { from, message }),
        }
        // The state it took in may have started an epoch.
        inner.learn(&self.host);
        self.ask(inner);
    }

    /// Takes in `message` while the replica awaits its state: only what
    /// leads to the state at a certified checkpoint, and the rest once it
    /// holds that state and starts deciding.
    fn await_in(&self, inner: &mut Inner, message: Message) {
        match message {
            Message::Certified(certificate) => inner.hear(certificate),
            Message::Handoff(successions, newest) => inner.follow(&successions, newest.as_ref()),
            Message::Manifest(height, manifest) => inner.take_manifest(height, manifest),
            Message::Chunk(height, index, bytes) => inner.take_chunk(height, index, bytes),
            Message::Want(..)
            | Message::Proposal(_)
            | Message::Vote(_)
            | Message::Certificate(_)
            | Message::Fetch(_)
            | Message::Deliver(_)
            | Message::Forward(_)
            | Message::Checkpoint(_)
            | Message::Attestation(_) => {}
        }
        if matches!(inner.health, Health::Running) {
            self.handle(inner, Event::Start);
        }
        inner.learn(&self.host);
        self.ask(inner);
    }

    /// Sends the others what the replica asks them for while it catches
    /// up.
    fn ask(&self, inner: &mut Inner) {
        for (to, message) in inner.asks() {
            self.host.send(to, &message);
        }
    }

    /// Handles `event`, writes down what it changed, and only then acts.
    fn handle(&self, inner: &mut Inner, event: Event) {
        if inner.health.check().is_err() {
            return;
        }
        // A state written behind since is shared with the rest.
        inner.collect(Journal::written);
        inner.core.tick(self.host.now());
        let step = inner.core.handle(event);
        if let Ok(effects) = inner.journal.persist(step) {
            let others = inner.others();
            effects.carry_out(&mut Acting {
                host: &self.host,
                inner,
                others,
            });
        } else {
            inner.halt(Health::Stopped);
        }
        // The core shares the checkpoints the decided blocks reached.
        for checkpoint in mem::take(&mut inner.reached) {
            self.handle(inner, Event::Reached(checkpoint));
        }
        // And attests the state the ledger moved on to.
        let height = inner.ledger.height();
        if inner.stated.is_none_or(|(stated, _)| stated != height) {
            let stated = (height, inner.ledger.attested());
            inner.stated = Some(stated);
            inner.attested = None;
            let attesting = inner.attesting;
            self.handle(inner, Event::Stated(stated.0, stated.1, attesting));
        }
        // A new epoch starts in its first view.
        if inner.core.view() == View::GENESIS {
            self.handle(inner, Event::Start);
        }
        inner.learn(&self.host);
    }

    /// The epoch it decides in.
    #[must_use]
    pub fn epoch(&self) -> Epoch {
        self.inner.lock().core.epoch()
    }

    /// The LMS keys decided blocks introduced in the epoch it decides
    /// in, which its members sign votes and proposals with.
    #[must_use]
    pub fn introductions(&self) -> Introductions {
        self.inner.lock().core.introductions().clone()
    }

    /// The newest checkpoint the committee certified, if any.
    #[must_use]
    pub fn checkpoint(&self) -> Option<CheckpointCertificate> {
        self.inner.lock().certified.clone()
    }

    /// The freshest certificate of the state the replica is at, if more
    /// than `f` members attested it.
    #[must_use]
    pub fn attested(&self) -> Option<StateCertificate> {
        self.inner.lock().attested.clone()
    }

    /// Who vouches for the shard's state now: the committee of the epoch
    /// it decides in, and the epoch's domain.
    #[must_use]
    pub fn vouchers(&self) -> Vouchers {
        self.inner.lock().core.vouchers()
    }

    /// Each member's own last turns in the epoch it decides in, by
    /// member: how many it had and how many it missed, as the decided
    /// blocks record them.
    #[must_use]
    pub fn tracks(&self) -> BTreeMap<NodeId, Track> {
        self.inner.lock().core.tracks()
    }

    /// How each epoch after `epoch` succeeded the one before, as far as
    /// the replica knows: for a client that believes the committee of
    /// `epoch` to learn who decides now.
    #[must_use]
    pub fn successions(&self, epoch: Epoch) -> Vec<Succession> {
        self.inner.lock().core.successions(epoch)
    }

    /// A proof of `claim` and the committee's certificate of the state it
    /// shows, if more than `f` members attested the state the replica is
    /// at.
    #[must_use]
    pub fn certify(&self, claim: &Claim) -> Option<Certified> {
        self.certify_each(std::slice::from_ref(claim))?.pop()
    }

    /// Proofs of the keys in each of `spans`, all of one state the
    /// committee certified, for a shard that follows this one as its
    /// registry: if more than `f` members attested the state the replica
    /// is at, and there are at most 16 spans.
    #[must_use]
    pub fn listed(&self, spans: &[Span]) -> Option<Listed> {
        let claims: Vec<_> = spans.iter().cloned().map(Claim::Keys).collect();
        Listed::new(self.certify_each(&claims)?)
    }

    /// A proof of each of `claims`, all of the state the replica is at,
    /// with the committee's certificate of it, if more than `f` members
    /// attested it.
    fn certify_each(&self, claims: &[Claim]) -> Option<Vec<Certified>> {
        let inner = self.inner.lock();
        let certificate = inner.attested.clone()?;
        let ledger = &inner.ledger;
        // The state may have moved on since the certificate, as it does
        // when the replica takes the state from the others.
        if (certificate.height(), certificate.root()) != (ledger.height(), ledger.attested()) {
            return None;
        }
        let certified = claims
            .iter()
            .map(|claim| Certified::new(ledger.prove(claim), certificate.clone()))
            .collect();
        drop(inner);
        Some(certified)
    }

    /// The registry's version the shard would take from `listed`, as of
    /// the last block this replica decided: one later than its terms
    /// follow. A member offers only a listing that brings one.
    ///
    /// # Errors
    ///
    /// Why the ledger would not take it now.
    pub fn listing(&self, listed: &Listed) -> std::result::Result<u64, Unlisted> {
        self.inner.lock().ledger.listing(listed)
    }

    /// The splits of the shard's span that `listed` proves its registry
    /// records, earliest first: its node replicates the shards they made,
    /// though it took the state past a split rather than make it.
    ///
    /// # Errors
    ///
    /// Why the proofs prove nothing of the registry.
    pub fn splits(&self, listed: &Listed) -> std::result::Result<Vec<Split>, Unlisted> {
        self.inner.lock().ledger.splits(listed)
    }

    /// This replica's consent to `change`, which ends the epoch it
    /// decides in: one of the endorsements a [`ChangeCertificate`] needs.
    ///
    /// # Errors
    ///
    /// As [`Core::endorse`].
    pub fn endorse(&self, change: &Change) -> Result<Endorsement, Rejection> {
        self.inner.lock().core.endorse(change)
    }

    /// Whether the blocks this replica decided in its epoch hold its own
    /// endorsement of `change`, through [`Replica::second`], as its
    /// latest.
    #[must_use]
    pub fn seconded(&self, change: &Change) -> bool {
        self.inner.lock().core.seconded(change)
    }

    /// Endorses `change` through the shard's blocks, and waits until a
    /// decided block holds the endorsement: once a quorum of the
    /// committee endorsed one change so, each member offers it, with
    /// their signatures, and the committee decides it as
    /// [`Replica::change`] does.
    ///
    /// # Errors
    ///
    /// As [`Core::endorse`], or [`Replicated::propose`].
    pub async fn second(&self, change: Change) -> Result<()> {
        let endorsed = self.endorse(&change);
        let endorsement =
            endorsed.map_err(|rejection| Error::Failed(rejection.to_string().into()))?;
        self.endorsed(Order::Endorse(change, endorsement)).await
    }

    /// Whether the blocks this replica decided in its epoch hold its own
    /// endorsement of `division`, through [`Replica::divide`], as its
    /// latest of a split.
    #[must_use]
    pub fn divides(&self, division: &Division) -> bool {
        self.inner.lock().core.divides(division)
    }

    /// The split a quorum of the committee endorsed through
    /// [`Replica::divide`], in the blocks this replica decided in its
    /// epoch, with their signatures: what the registry takes to record
    /// it.
    #[must_use]
    pub fn divided(&self) -> Option<(Division, Signatures)> {
        let inner = self.inner.lock();
        inner.core.divided(inner.ledger.shard())
    }

    /// The split of the shard to endorse, as this replica decided it, if
    /// an import's sender asked one or its state is above `ceiling`: the
    /// one the most members endorse already, if any does, so that the
    /// members' endorsements gather into one, or else at the key the
    /// sender asked, or else at the key that halves the state.
    #[must_use]
    pub fn division(&self, ceiling: Ceiling) -> Option<Division> {
        let inner = self.inner.lock();
        let at = inner
            .ledger
            .asked()
            .map(<[u8]>::to_vec)
            .or_else(|| ceiling.split_point(inner.ledger.kv()).sure())?;
        let shard = inner.ledger.shard();
        let ours = || Division::new(shard.id(), shard.epoch(), at);
        Some(inner.core.division(shard).unwrap_or_else(ours))
    }

    /// Endorses `division` through the shard's blocks, and waits until a
    /// decided block holds the endorsement: once a quorum of the
    /// committee endorsed one split so, [`Replica::divided`] has it.
    ///
    /// # Errors
    ///
    /// As [`Core::divide`], or [`Replicated::propose`].
    pub async fn divide(&self, division: Division) -> Result<()> {
        let endorsed = self.inner.lock().core.divide(&division);
        let endorsement =
            endorsed.map_err(|rejection| Error::Failed(rejection.to_string().into()))?;
        self.endorsed(Order::Divide(division, endorsement)).await
    }

    /// Submits `endorsement`, an order that endorses, and waits until a
    /// decided block holds it.
    async fn endorsed(&self, endorsement: Order) -> Result<()> {
        match self.submit(endorsement).await? {
            Settled::Endorsed | Settled::Introduced | Settled::Exposed => Ok(()),
            other @ (Settled::Applied(_)
            | Settled::Garbled
            | Settled::Exhausted
            | Settled::Change(_)
            | Settled::Refused(_)
            | Settled::Untimely
            | Settled::Repeated(_)
            | Settled::Forged(_)
            | Settled::Forbidden(_)
            | Settled::Ungrounded(_)
            | Settled::Disallowed(_)
            | Settled::Imported(_)
            | Settled::Asked(_)
            | Settled::Drafted(..)
            | Settled::Unimported(_)
            | Settled::Amended(_)
            | Settled::Listed(..)
            | Settled::Unlisted(_)
            | Settled::Batch(_)) => Err(Error::Failed(
                format!("the endorsement settled as {other:?}").into(),
            )),
        }
    }

    /// Submits `change`, which ends the epoch, and waits until a decided
    /// block holds it. The committee of the epoch it starts decides from
    /// the block after; this replica goes on in it, or retires if that
    /// committee leaves it out.
    ///
    /// # Errors
    ///
    /// When the committee cannot make the change, or decided another
    /// first, or as [`Replicated::propose`].
    pub async fn change(&self, change: ChangeCertificate) -> Result<Epoch> {
        let admitted = self.inner.lock().core.admits(&change);
        admitted.map_err(|rejection| Error::Failed(rejection.to_string().into()))?;
        match self.submit(Order::Change(change)).await? {
            Settled::Change(epoch) => Ok(epoch),
            Settled::Refused(rejection) => Err(Error::Failed(rejection.to_string().into())),
            other @ (Settled::Applied(_)
            | Settled::Garbled
            | Settled::Endorsed
            | Settled::Introduced
            | Settled::Exposed
            | Settled::Exhausted
            | Settled::Untimely
            | Settled::Repeated(_)
            | Settled::Forged(_)
            | Settled::Forbidden(_)
            | Settled::Ungrounded(_)
            | Settled::Disallowed(_)
            | Settled::Imported(_)
            | Settled::Asked(_)
            | Settled::Drafted(..)
            | Settled::Unimported(_)
            | Settled::Amended(_)
            | Settled::Listed(..)
            | Settled::Unlisted(_)
            | Settled::Batch(_)) => Err(Error::Failed(
                format!("the change settled as {other:?}").into(),
            )),
        }
    }

    /// The terms the shard decides its parts of transactions across
    /// shards on, as of the last block this replica decided.
    #[must_use]
    pub fn terms(&self) -> Terms {
        self.inner.lock().ledger.terms().clone()
    }

    /// This replica's consent to `amendment`: one of the signatures an
    /// [`AmendmentCertificate`] needs. The ledger makes it only if it
    /// amends the terms of [`Replica::terms`].
    ///
    /// # Errors
    ///
    /// [`Rejection::Stranger`] when this replica is not a member of the
    /// committee of the epoch it decides in.
    pub fn consent(&self, amendment: &Amendment) -> Result<(NodeId, Signature), Rejection> {
        self.countersign(|domain| amendment.statement(domain))
    }

    /// The key of the node's caller, which [`Replica::issue`] signs with.
    #[must_use]
    pub fn caller(&self) -> VerifyingKey {
        self.host.caller().verifying_key()
    }

    /// The node's caller's signature on `message`: what the node's
    /// operator signs with, when it names this key as its own.
    #[must_use]
    pub fn sign_as_caller(&self, message: &[u8]) -> Signature {
        self.host.caller().sign(message)
    }

    /// This replica's signature on what `statement` makes of the domain
    /// of the epoch it decides in, as a member of that epoch's committee.
    ///
    /// # Errors
    ///
    /// [`Rejection::Stranger`] when this replica is not a member of the
    /// committee of the epoch it decides in.
    pub fn countersign(
        &self,
        statement: impl FnOnce(Domain) -> Vec<u8>,
    ) -> Result<(NodeId, Signature), Rejection> {
        self.inner.lock().core.countersign(statement)
    }

    /// Submits `certificate`, an amendment to the shard's terms, and waits
    /// until a decided block holds it: the serial of the terms it made.
    ///
    /// # Errors
    ///
    /// When the committee did not sign it, or it amends other terms, or
    /// as [`Replicated::propose`].
    pub async fn amend(&self, certificate: AmendmentCertificate) -> Result<u64> {
        let vouchers = self.vouchers();
        let verified = certificate.verify(&vouchers).map(|_| ());
        verified.map_err(|rejection| Error::Failed(rejection.to_string().into()))?;
        let order = certificate
            .order()
            .map_err(|error| Error::Failed(error.to_string().into()))?;
        match self.submit(order).await? {
            Settled::Amended(serial) => Ok(serial),
            Settled::Refused(rejection) => Err(Error::Failed(rejection.to_string().into())),
            other @ (Settled::Applied(_)
            | Settled::Garbled
            | Settled::Endorsed
            | Settled::Introduced
            | Settled::Exposed
            | Settled::Exhausted
            | Settled::Change(_)
            | Settled::Untimely
            | Settled::Repeated(_)
            | Settled::Forged(_)
            | Settled::Forbidden(_)
            | Settled::Ungrounded(_)
            | Settled::Disallowed(_)
            | Settled::Imported(_)
            | Settled::Asked(_)
            | Settled::Drafted(..)
            | Settled::Unimported(_)
            | Settled::Listed(..)
            | Settled::Unlisted(_)
            | Settled::Batch(_)) => Err(Error::Failed(
                format!("the amendment settled as {other:?}").into(),
            )),
        }
    }

    /// Submits `listed`, proofs of what the registry the shard's terms
    /// follow lists for it, and waits until a decided block holds it: the
    /// version of the registry the terms follow then.
    ///
    /// # Errors
    ///
    /// When the ledger does not take the proofs, or as
    /// [`Replicated::propose`].
    pub async fn list(&self, listed: &Listed) -> Result<u64> {
        let order = listed
            .order()
            .map_err(|error| Error::Failed(error.to_string().into()))?;
        match self.submit(order).await? {
            Settled::Listed(version, _) => Ok(version),
            Settled::Unlisted(unlisted) => Err(Error::Failed(unlisted.to_string().into())),
            other @ (Settled::Applied(_)
            | Settled::Garbled
            | Settled::Endorsed
            | Settled::Introduced
            | Settled::Exposed
            | Settled::Exhausted
            | Settled::Change(_)
            | Settled::Refused(_)
            | Settled::Amended(_)
            | Settled::Untimely
            | Settled::Repeated(_)
            | Settled::Forged(_)
            | Settled::Forbidden(_)
            | Settled::Ungrounded(_)
            | Settled::Disallowed(_)
            | Settled::Imported(_)
            | Settled::Asked(_)
            | Settled::Drafted(..)
            | Settled::Unimported(_)
            | Settled::Batch(_)) => Err(Error::Failed(
                format!("the proofs settled as {other:?}").into(),
            )),
        }
    }

    /// What became of the ingress `id`, which expires at `expiry`, as of
    /// the last block this replica decided.
    #[must_use]
    pub fn status(&self, id: IngressId, expiry: Time) -> Lookup {
        self.inner.lock().ledger.status(id, expiry)
    }

    /// Signs `command` as an ingress of this node's caller, offers it as
    /// [`Replica::offer`] does, and waits for what became of it.
    ///
    /// # Errors
    ///
    /// As [`Replica::offer`].
    pub async fn issue(&self, command: Vec<u8>) -> Result<Settled> {
        let expiry = self.host.now().after(LIFETIME);
        let caller = self.host.caller();
        let sender = Principal::of(&caller.verifying_key());
        let ingress = Ingress::new(expiry, Nonce::fresh(), sender, command);
        let shard = self.inner.lock().ledger.shard().clone();
        self.offer(SignedIngress::sign(caller, &shard, ingress))
            .await
    }

    /// Hands the committee `signed`, an ingress its sender signed, and
    /// waits until a decided block held it: what became of it then. A
    /// client asks the committee's other members too, so a replica that
    /// lies about it is outvoted.
    ///
    /// # Errors
    ///
    /// When the replica stopped, or took the state from the others while
    /// it waited.
    pub async fn offer(&self, signed: SignedIngress) -> Result<Settled> {
        self.submit(Order::Command(signed)).await
    }

    /// Offers `batch`, ingresses one key signed together, as
    /// [`Replica::offer`] offers one: [`Settled::Batch`] tells what became
    /// of each, unless the batch as a whole was forged or garbled.
    ///
    /// # Errors
    ///
    /// As [`Replica::offer`].
    pub async fn offer_batch(&self, batch: SignedBatch) -> Result<Settled> {
        self.submit(Order::Batch(batch)).await
    }

    /// Offers `signed`, a decision on a transaction across shards, with
    /// `grounds`, the bytes of the [`Grounds`] it needs, as
    /// [`Replica::offer`] does.
    ///
    /// # Errors
    ///
    /// As [`Replica::offer`].
    pub async fn offer_grounded(&self, signed: SignedIngress, grounds: Vec<u8>) -> Result<Settled> {
        self.submit(Order::Grounded(signed, grounds)).await
    }

    /// Offers `signed`, a step of an import whose command is the
    /// [`ImportStep`] as it encodes, with `grounds`, the bytes of the
    /// [`Grounds`] a settle needs, as [`Replica::offer`] does.
    ///
    /// # Errors
    ///
    /// As [`Replica::offer`].
    pub async fn offer_import(&self, signed: SignedIngress, grounds: Vec<u8>) -> Result<Settled> {
        self.submit(Order::Import(signed, grounds)).await
    }

    /// Submits `order` and waits until a decided block applied it.
    async fn submit(&self, order: Order) -> Result<Settled> {
        let receiver = self.enqueue(&mut self.inner.lock(), order.encode())?;
        receiver.await.map_err(|_closed| {
            self.inner.lock().health.check().err().unwrap_or_else(|| {
                Error::Failed(
                    "the outcome is unknown: the replica took the state from the others".into(),
                )
            })
        })
    }

    /// Waits for `command` and hands it to the core.
    fn enqueue(&self, inner: &mut Inner, command: Vec<u8>) -> Result<oneshot::Receiver<Settled>> {
        inner.health.check()?;
        let (sender, receiver) = oneshot::channel();
        inner
            .waiting
            .entry(command.clone())
            .or_default()
            .push(sender);
        self.handle(inner, Event::Submitted(command));
        Ok(receiver)
    }
}

impl<H: Host> Replicated for Replica<H> {
    type Medium = Memory;
    type Txn<'replica>
        = Txn<'replica, H>
    where
        Self: 'replica;

    const READS: Reads = Reads::Decided;

    fn node(&self) -> NodeId {
        self.inner.lock().core.node()
    }

    fn shard(&self) -> Shard {
        self.inner.lock().ledger.shard().clone()
    }

    /// Here: every replica takes writes.
    fn route(&self) -> Route {
        Route::Here
    }

    /// Mine while this replica proposes first in the view it is in.
    fn duty(&self) -> Duty {
        let inner = self.inner.lock();
        if inner.core.ranking().top() == Some(inner.core.node()) {
            Duty::Mine
        } else {
            Duty::Others
        }
    }

    /// The committee's members, all of them voters, with the peers of
    /// every committee it knows: one behind may still need to reach them.
    fn members(&self) -> Members {
        let inner = self.inner.lock();
        let voters = inner.core.committee().members().collect();
        Members::new(voters, inner.peers.clone(), 0)
    }

    async fn begin(&self) -> Result<Txn<'_, H>> {
        let (shard, read_at) = self.inner.lock().position()?;
        Ok(Txn {
            replica: self,
            shard,
            draft: Draft::new(read_at),
        })
    }

    async fn read<R: Send>(&self, read: impl FnOnce(&KvState) -> R + Send) -> Result<R> {
        Ok(read(self.inner.lock().held()?.kv()))
    }

    async fn propose(&self, command: Command) -> Result<Outcome> {
        let bytes = command.encode()?.payload().to_vec();
        match self.issue(bytes).await? {
            Settled::Applied(Applied::Data(outcome))
            | Settled::Repeated(Receipt::Data(outcome)) => Ok(outcome),
            Settled::Applied(Applied::Misrouted(to))
            | Settled::Repeated(Receipt::Misrouted(to)) => Err(misrouted(to)),
            other @ (Settled::Applied(_)
            | Settled::Repeated(
                Receipt::Unapplied
                | Receipt::Forbidden
                | Receipt::Imported
                | Receipt::Drafted(_)
                | Receipt::Unimported(_),
            )
            | Settled::Garbled
            | Settled::Endorsed
            | Settled::Introduced
            | Settled::Exposed
            | Settled::Exhausted
            | Settled::Untimely
            | Settled::Change(_)
            | Settled::Refused(_)
            | Settled::Forged(_)
            | Settled::Forbidden(_)
            | Settled::Ungrounded(_)
            | Settled::Disallowed(_)
            | Settled::Imported(_)
            | Settled::Asked(_)
            | Settled::Drafted(..)
            | Settled::Unimported(_)
            | Settled::Amended(_)
            | Settled::Listed(..)
            | Settled::Unlisted(_)
            | Settled::Batch(_)) => Err(Error::Failed(
                format!("the command settled as {other:?}").into(),
            )),
        }
    }
}

/// A transaction on a [`Replica`]: it reads the replica's decided state at
/// one version and commits its writes as one command.
#[derive(Debug)]
pub struct Txn<'replica, H> {
    replica: &'replica Replica<H>,
    shard: Shard,
    draft: Draft,
}

impl<H: Host> Transaction for Txn<'_, H> {
    fn get(&mut self, key: &[u8]) -> Result<Option<Vec<u8>>> {
        if !self.shard.span().contains(key) {
            return Err(misrouted(self.shard.clone()));
        }
        let value = self
            .draft
            .get(self.replica.inner.lock().ledger.kv(), key)
            .sure();
        Ok(value.map_err(oleaph_storage::Error::from)?)
    }

    fn range(&mut self, start: Bound<&[u8]>, end: Bound<&[u8]>) -> Result<Vec<KeyValue>> {
        let (start, end) = self.shard.span().clip(start, end);
        let entries = self
            .draft
            .range(self.replica.inner.lock().ledger.kv(), start, end)
            .sure();
        Ok(entries.map_err(oleaph_storage::Error::from)?)
    }

    fn put(&mut self, key: impl Into<Vec<u8>>, value: impl Into<Vec<u8>>) {
        self.draft.put(key, value);
    }

    fn delete(&mut self, key: impl Into<Vec<u8>>) {
        self.draft.delete(key);
    }

    async fn commit(self) -> Result<Version> {
        let transaction = match self.draft.finish() {
            Finished::Writes(transaction) => transaction,
            Finished::Reads(read) => {
                let confirmed = self.replica.inner.lock().ledger.kv().confirm(&read).sure();
                return Ok(confirmed.map_err(oleaph_storage::Error::from)?);
            }
        };
        match self.replica.propose(Command::Txn(transaction)).await? {
            Outcome::Committed(version) | Outcome::Prepared(version) => Ok(version),
            Outcome::Aborted(abort) => Err(oleaph_storage::Error::from(abort).into()),
            other @ (Outcome::Ran { .. } | _) => Err(Error::Failed(
                format!("a transaction settled as {other:?}").into(),
            )),
        }
    }
}

fn misrouted(shard: Shard) -> Error {
    Error::Misrouted {
        shard: Box::new(shard),
    }
}

#[cfg(test)]
mod tests;
