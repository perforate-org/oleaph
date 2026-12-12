//! A deterministic simulation of a shard's replicas, some of them faulty,
//! over a network that delays, reorders and drops messages until it
//! settles.
//!
//! Every run checks safety, that the honest replicas decide the same
//! blocks in the same order, and liveness, that every command submitted
//! to `f + 1` replicas is decided by every honest one once the network
//! settles. A run whose clients also submit a committee change checks
//! instead that every honest replica ends the epoch at the block that
//! holds it, and decides nothing after that block.
//!
//! `OLEAPH_SIM_SEEDS` sets how many seeds each test runs, and
//! `OLEAPH_SIM_SEED` runs one seed alone.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, BinaryHeap};
use std::net::SocketAddr;

use oleaph_consensus::{NodeId, Peer};
use oleaph_crypto::{Algorithm, SigningKey};

use super::step::Outgoing;
use crate::block::{Block, Order, Proposal};
use crate::committee::{Change, ChangeCertificate, Committee, Domain, Endorsement};
use crate::core::Recovered;
use crate::core::{Config, Core, Event};
use crate::core::{Effects, To, Wait};
use crate::message::Message;
use crate::view::{Epoch, Rank, Time, View};
use crate::vote::{Ballot, BlockId, Certificate, Justify, Mark, Stage, Vote};

/// When the network settles: no more drops, delays of a few ticks.
const SETTLED: u64 = 800;
/// The latest a run may take.
const DEADLINE: u64 = 10_000;
/// The most events a run may take. A run decides every command in some
/// 1,600; a broken replica that answers its own messages at once can
/// flood the network without the clock moving, and this ends that run.
const STEPS: usize = 100_000;
/// How long each rank waits after the one before, in ticks.
const RANK_DELAY: u64 = 10;
/// How long a view waits after its last rank before it stalls, in ticks.
const BASE_TIMEOUT: u64 = 40;
/// How long after the network settles the views have to catch up on
/// what it lost, in ticks: a stall past it is a fault.
const CATCH_UP: u64 = 400;
/// How many commands the clients submit.
const COMMANDS: u64 = 12;

/// `SplitMix64`, as `oleaph-sim` uses.
#[derive(Debug)]
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn below(&mut self, bound: u64) -> u64 {
        self.next().checked_rem(bound).unwrap_or(0)
    }

    fn chance(&mut self, per_mille: u64) -> bool {
        self.below(1000) < per_mille
    }
}

/// How a replica behaves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Behavior {
    Honest,
    /// Sends nothing at all.
    Silent,
    /// Proposes two blocks in each view it proposes in, one to each half
    /// of the others, and shares notarization and finalization for every
    /// proposal it sees.
    Equivocate,
    /// Follows the protocol, and also sends votes in others' names,
    /// proposals in the next top proposer's name and certificates of its
    /// own making.
    Forge,
    /// Follows the protocol, but never proposes: a top rank that keeps
    /// silent and lets the ranks after it propose.
    Mute,
    /// Follows the protocol, but sends each proposal it makes to half the
    /// others at once and to the other half a rank's delay later, to
    /// split their shares between its block and the next rank's.
    Late,
    /// Follows the protocol, but now and then crashes before the step in
    /// hand is durable and restarts from what it wrote down. It counts as
    /// honest: it must never share twice for a rank, finalize twice or
    /// propose twice in a view.
    Crash,
}

impl Behavior {
    const fn is_honest(self) -> bool {
        matches!(self, Self::Honest | Self::Crash)
    }
}

#[derive(Debug)]
enum Pending {
    Deliver {
        to: usize,
        from: NodeId,
        bytes: Vec<u8>,
    },
    Expire {
        node: usize,
        view: View,
        at: u64,
    },
    Submit {
        node: usize,
        command: Vec<u8>,
    },
}

#[derive(Debug)]
struct Replica {
    core: Core,
    key: SigningKey,
    behavior: Behavior,
    /// How many blocks it decided.
    decided: usize,
    /// The clients' commands among them.
    commands: BTreeSet<Vec<u8>>,
    timer: Option<(View, u64)>,
    /// What it wrote down, to restart from.
    durable: Recovered,
    /// The commands clients gave it, which they give again after a crash.
    submitted: BTreeSet<Vec<u8>>,
    /// The block of each share it cast, and the block it proposed, in
    /// each view.
    signed: BTreeMap<(View, Signed), BlockId>,
    config: (NodeId, Committee, Domain),
}

/// Whether the clients hand the shard on to a next committee.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ends {
    /// They submit commands only.
    Never,
    /// They also submit a change, at a time the seed picks.
    Midway,
}

/// What an honest replica signs at most once in a view.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Signed {
    Vote(Stage),
    /// A share marked fast: one a view.
    Fast,
    Proposal,
}

#[derive(Debug)]
struct Sim {
    rng: Rng,
    now: u64,
    seq: u64,
    queue: BinaryHeap<Reverse<(u64, u64, usize)>>,
    pending: BTreeMap<usize, Pending>,
    replicas: Vec<Replica>,
    committee: Committee,
    domain: Domain,
    /// The blocks decided so far, in order, as the first honest replica
    /// to decide each one decided it.
    log: Vec<BlockId>,
    /// Where two honest replicas decided differently.
    fork: Option<String>,
    /// The change the clients submit, if they do, as a command.
    change: Option<Vec<u8>>,
    /// Where in `log` the block that holds the change is, once one is.
    ended: Option<usize>,
}

fn id(index: usize) -> NodeId {
    NodeId::new(u64::try_from(index).unwrap().saturating_add(1))
}

fn index(node: NodeId) -> usize {
    usize::try_from(node.get().saturating_sub(1)).unwrap()
}

impl Sim {
    fn new(seed: u64, behaviors: &[Behavior], ends: Ends) -> Self {
        let keys: Vec<SigningKey> = (0..behaviors.len())
            .map(|i| {
                let mut seed_bytes = [0; 32];
                seed_bytes[0] = u8::try_from(i).unwrap();
                seed_bytes[1] = 0xbf;
                SigningKey::from_seed(Algorithm::Ed25519, seed_bytes)
            })
            .collect();
        let members = keys
            .iter()
            .enumerate()
            .map(|(i, key)| (id(i), key.verifying_key()))
            .collect();
        let committee = Committee::new(members).unwrap();
        let domain = Domain::new([7; 32]);
        let change = match ends {
            Ends::Never => None,
            Ends::Midway => Some(Order::Change(handover(&keys, &committee, domain)).encode()),
        };
        let replicas = keys
            .into_iter()
            .zip(behaviors)
            .enumerate()
            .map(|(i, (key, behavior))| Replica {
                core: Core::new(Config::new(id(i), key.clone(), committee.clone(), domain)),
                key,
                behavior: *behavior,
                decided: 0,
                commands: BTreeSet::new(),
                timer: None,
                durable: Recovered::default(),
                submitted: BTreeSet::new(),
                signed: BTreeMap::new(),
                config: (id(i), committee.clone(), domain),
            })
            .collect();
        Self {
            rng: Rng(seed),
            now: 0,
            seq: 0,
            queue: BinaryHeap::new(),
            pending: BTreeMap::new(),
            replicas,
            committee,
            domain,
            log: Vec::new(),
            fork: None,
            change,
            ended: None,
        }
    }

    fn schedule(&mut self, at: u64, pending: Pending) {
        let seq = self.seq;
        self.seq = self.seq.saturating_add(1);
        let slot = usize::try_from(seq).unwrap();
        self.queue.push(Reverse((at, seq, slot)));
        let _none = self.pending.insert(slot, pending);
    }

    fn honest(&self) -> impl Iterator<Item = &Replica> {
        self.replicas
            .iter()
            .filter(|replica| replica.behavior.is_honest())
    }

    fn send(&mut self, from: usize, to: usize, message: &Message) {
        self.send_after(from, to, message, 0);
    }

    /// Sends `message` as the network would, held back `extra` ticks
    /// first.
    fn send_after(&mut self, from: usize, to: usize, message: &Message, extra: u64) {
        let settled = self.now >= SETTLED;
        if !settled && self.rng.chance(100) {
            return;
        }
        let spread = if settled { 4 } else { 30 };
        let delay = self
            .rng
            .below(spread)
            .saturating_add(1)
            .saturating_add(extra);
        let bytes = message.encode().unwrap();
        self.schedule(
            self.now.saturating_add(delay),
            Pending::Deliver {
                to,
                from: id(from),
                bytes,
            },
        );
    }

    fn broadcast(&mut self, from: usize, message: &Message) {
        for to in 0..self.replicas.len() {
            if to != from {
                self.send(from, to, message);
            }
        }
    }

    fn apply(&mut self, node: usize, event: Event) {
        if let Event::Submitted(command) = &event {
            let _new: bool = self.replicas[node].submitted.insert(command.clone());
        }
        let step = self.replicas[node].core.handle(event);
        if self.replicas[node].behavior == Behavior::Crash
            && self.now < SETTLED
            && self.rng.chance(4)
        {
            self.restart(node);
            return;
        }
        let (records, effects) = step.into_parts();
        let durable = &mut self.replicas[node].durable;
        for record in records {
            durable.note(record);
        }
        if self.replicas[node].behavior.is_honest() {
            self.check_signed(node, &effects);
            self.record(node, &effects.decided());
            self.check_stalls(node);
        }
        let replica = &mut self.replicas[node];
        if let Some(timer) = effects.timer() {
            let length = match timer.wait() {
                Wait::Rank => RANK_DELAY,
                Wait::Stall(attempt) => BASE_TIMEOUT.saturating_mul(1 << attempt.min(3)),
            };
            let at = self.now.saturating_add(length);
            replica.timer = Some((timer.view(), at));
            self.schedule(
                at,
                Pending::Expire {
                    node,
                    view: timer.view(),
                    at,
                },
            );
        }
        match self.replicas[node].behavior {
            Behavior::Silent => {}
            Behavior::Honest | Behavior::Forge | Behavior::Crash => self.send_all(node, &effects),
            Behavior::Equivocate => self.equivocate(node, &effects),
            Behavior::Mute => self.withhold(node, &effects),
            Behavior::Late => self.stagger(node, &effects),
        }
    }

    /// Crashes `node` before the step in hand is durable, so that the
    /// step is lost, and restarts it from what it wrote down. Its clients
    /// submit again what it has not decided.
    fn restart(&mut self, node: usize) {
        let replica = &mut self.replicas[node];
        let (me, committee, domain) = replica.config.clone();
        let config = Config::new(me, replica.key.clone(), committee, domain);
        replica.core = Core::recover(config, replica.durable.clone());
        replica.timer = None;
        let again: Vec<Vec<u8>> = replica
            .submitted
            .difference(&replica.commands)
            .cloned()
            .collect();
        self.apply(node, Event::Start);
        for command in again {
            self.apply(node, Event::Submitted(command));
        }
    }

    /// Checks that honest `node` signs one share of each stage and one
    /// proposal in a view at most, across its restarts: those of others
    /// it passes on are theirs.
    fn check_signed(&mut self, node: usize, effects: &Effects) {
        let replica = &mut self.replicas[node];
        let me = replica.core.node();
        for outgoing in effects.messages() {
            let signed: Vec<(View, Signed, BlockId)> = match outgoing.message() {
                // A share for the top rank past its fast vote, signed with
                // its identity key, as those for an equivocating top
                // proposer's blocks past the first are, uses no leaf: as
                // many as it likes.
                Message::Vote(vote)
                    if vote.voter() == me
                        && vote.mark() == Mark::Plain
                        && vote.stage() == Stage::Notarize(Rank::TOP)
                        && matches!(vote.ballot(), Ballot::Identity(_)) =>
                {
                    continue;
                }
                Message::Vote(vote) if vote.voter() == me => {
                    let mut signed = vec![(vote.view(), Signed::Vote(vote.stage()), vote.block())];
                    if vote.mark() == Mark::Fast {
                        signed.push((vote.view(), Signed::Fast, vote.block()));
                    }
                    signed
                }
                Message::Proposal(proposal) if proposal.proposer() == me => vec![(
                    proposal.block().view(),
                    Signed::Proposal,
                    proposal.block().id(),
                )],
                Message::Vote(_)
                | Message::Proposal(_)
                | Message::Fetch(_)
                | Message::Deliver(_)
                | Message::Certificate(_)
                | Message::Forward(_)
                | Message::Checkpoint(_)
                | Message::Certified(_)
                | Message::Want(..)
                | Message::Manifest(..)
                | Message::Chunk(..)
                | Message::Handoff(..)
                | Message::Attestation(_) => continue,
            };
            for (view, kind, block) in signed {
                let first = *replica.signed.entry((view, kind)).or_insert(block);
                if first != block {
                    let fork = format!("{me} signed two {kind:?}s in {view}");
                    self.fork = self.fork.take().or(Some(fork));
                }
            }
        }
    }

    fn send_all(&mut self, node: usize, effects: &Effects) {
        for outgoing in effects.messages() {
            self.route(node, outgoing);
        }
    }

    fn route(&mut self, node: usize, outgoing: &Outgoing) {
        match outgoing.to() {
            To::Others => self.broadcast(node, outgoing.message()),
            To::One(to) => self.send(node, index(to), outgoing.message()),
        }
    }

    /// Checks that honest `node`, while it holds commands it has not
    /// decided, never stalls once the network settled and its views had
    /// time to catch up: a faulty proposer costs a rank's delay, not a
    /// timeout.
    fn check_stalls(&mut self, node: usize) {
        let core = &self.replicas[node].core;
        let calm = SETTLED.saturating_add(CATCH_UP);
        if self.now > calm && core.stalls > 0 && !core.pending.is_empty() {
            let stalled = format!(
                "{} stalled in {} at {} holding {} commands",
                core.node(),
                core.view(),
                self.now,
                core.pending.len()
            );
            self.fork = self.fork.take().or(Some(stalled));
        }
    }

    /// Sends what it would, but its own proposals.
    fn withhold(&mut self, node: usize, effects: &Effects) {
        for outgoing in effects.messages() {
            if !matches!(outgoing.message(), Message::Proposal(proposal) if proposal.proposer() == id(node))
            {
                self.route(node, outgoing);
            }
        }
    }

    /// Sends what it would, its own proposals to the others with odd
    /// indices a rank's delay late.
    fn stagger(&mut self, node: usize, effects: &Effects) {
        for outgoing in effects.messages() {
            if matches!(outgoing.message(), Message::Proposal(proposal) if proposal.proposer() == id(node))
            {
                self.late(node, outgoing.message());
            } else {
                self.route(node, outgoing);
            }
        }
    }

    /// Sends `message` to the others with even indices at once, and to
    /// the rest a rank's delay late.
    fn late(&mut self, node: usize, message: &Message) {
        for to in (0..self.replicas.len()).filter(|to| *to != node) {
            let extra = if to.is_multiple_of(2) { 0 } else { RANK_DELAY };
            self.send_after(node, to, message, extra);
        }
    }

    /// Sends each proposal it makes to half the others, and a second one,
    /// of other commands, to the other half.
    fn equivocate(&mut self, node: usize, effects: &Effects) {
        for outgoing in effects.messages() {
            let Message::Proposal(proposal) = outgoing.message() else {
                self.route(node, outgoing);
                continue;
            };
            let twin = self.twin(node, proposal);
            self.split(node, outgoing.message(), &twin);
        }
    }

    /// A proposal of the same rank in the same view, on the same
    /// notarization, of other commands.
    fn twin(&self, node: usize, proposal: &Proposal) -> Message {
        let block = proposal.block();
        let evil = Block::new(
            (block.view(), block.rank()),
            block.justify().clone(),
            block.time(),
            vec![format!("evil {}", block.view()).into_bytes()],
        );
        Message::Proposal(Proposal::sign(
            &self.replicas[node].key,
            self.domain,
            id(node),
            evil,
        ))
    }

    /// Sends `even` to the others with even indices and `odd` to the rest.
    fn split(&mut self, node: usize, even: &Message, odd: &Message) {
        for to in (0..self.replicas.len()).filter(|to| *to != node) {
            let half = if to.is_multiple_of(2) { even } else { odd };
            self.send(node, to, half);
        }
    }

    /// What a faulty replica sends on top of the protocol when `message`
    /// reaches it.
    fn mischief(&mut self, node: usize, message: &Message) {
        let Message::Proposal(proposal) = message else {
            return;
        };
        let (view, rank) = (proposal.block().view(), proposal.block().rank());
        let block = proposal.block().id();
        let key = self.replicas[node].key.clone();
        match self.replicas[node].behavior {
            Behavior::Equivocate => {
                // Shares for every proposal, whatever it shared before.
                for stage in [Stage::Notarize(rank), Stage::Finalize] {
                    let vote = Vote::sign(
                        &key,
                        self.domain,
                        id(node),
                        (view, stage, Mark::Plain),
                        block,
                    );
                    self.broadcast(node, &Message::Vote(vote));
                }
            }
            Behavior::Forge => self.forge(node, &key, proposal),
            Behavior::Honest
            | Behavior::Silent
            | Behavior::Mute
            | Behavior::Late
            | Behavior::Crash => {}
        }
    }

    fn forge(&mut self, node: usize, key: &SigningKey, proposal: &Proposal) {
        let view = proposal.block().view();
        let n = self.replicas.len();
        let victim = id(node.saturating_add(1).checked_rem(n).unwrap_or(0));
        let Some(next) = view.next() else { return };
        let Some(next_top) = self.committee.ranking(next).top() else {
            return;
        };
        // Shares in someone else's name.
        let notarize = Stage::Notarize(proposal.block().rank());
        for stage in [notarize, Stage::Finalize] {
            let forged = Vote::sign(
                key,
                self.domain,
                victim,
                (view, stage, Mark::Plain),
                BlockId::new([9; 32]),
            );
            self.broadcast(node, &Message::Vote(forged));
        }
        // A notarization of its own making: its signature under every
        // member's name, alone and in a proposal in the next top
        // proposer's name.
        let signatures = (0..n)
            .map(|i| {
                let vote = Vote::sign(
                    key,
                    self.domain,
                    id(i),
                    (view, notarize, Mark::Plain),
                    proposal.block().id(),
                );
                (id(i), vote.ballot().clone())
            })
            .collect();
        let certificate = Certificate::new((view, notarize), proposal.block().id(), signatures);
        self.broadcast(node, &Message::Certificate(certificate.clone()));
        let block = Block::new(
            (next, Rank::TOP),
            Justify::Certified(certificate),
            Time::ZERO,
            vec![b"forged".to_vec()],
        );
        let fake = Proposal::sign(key, self.domain, next_top, block);
        self.broadcast(node, &Message::Proposal(fake));
    }

    /// Starts every replica, and has the clients submit each command to
    /// `f + 1` replicas in a row, so at least one honest replica holds it.
    fn start(&mut self) {
        for node in 0..self.replicas.len() {
            self.apply(node, Event::Start);
        }
        let commands: Vec<Vec<u8>> = (0..COMMANDS)
            .map(|c| format!("command {c}").into_bytes())
            .chain(self.change.clone())
            .collect();
        for command in commands {
            self.submit(&command);
        }
    }

    /// Has the clients submit `command` to `f + 1` replicas in a row, at
    /// a time the seed picks before the network settles.
    fn submit(&mut self, command: &[u8]) {
        let n = self.replicas.len();
        let spread = self.committee.tolerance().one_honest();
        let at = self.rng.below(SETTLED);
        let first = usize::try_from(self.rng.below(u64::try_from(n).unwrap())).unwrap();
        for node in (first..first.saturating_add(spread)).map(|k| k.checked_rem(n).unwrap()) {
            let command = command.to_vec();
            self.schedule(at, Pending::Submit { node, command });
        }
    }

    fn run(&mut self) -> Result<(), String> {
        self.start();
        for _ in 0..STEPS {
            let Some(Reverse((at, _, slot))) = self.queue.pop() else {
                break;
            };
            self.now = at;
            if self.now > DEADLINE {
                break;
            }
            if let Some(pending) = self.pending.remove(&slot) {
                self.step(pending);
            }
            if let Some(fork) = &self.fork {
                return Err(fork.clone());
            }
            if self.all_decided() {
                return Ok(());
            }
        }
        let states: Vec<String> = self
            .replicas
            .iter()
            .map(|replica| {
                format!(
                    "{} in {}, decided {} blocks to {}, {} commands, {}",
                    replica.core.node(),
                    replica.core.view(),
                    replica.decided,
                    replica.core.committed.1,
                    replica.commands.len(),
                    if replica.core.ending().is_some() {
                        "ended"
                    } else {
                        "under way"
                    }
                )
            })
            .collect();
        let goal = if self.change.is_some() {
            "not every replica ended the epoch"
        } else {
            "not every command decided"
        };
        Err(format!(
            "{goal} by {}, in {STEPS} events at most: {states:?}",
            self.now
        ))
    }

    fn step(&mut self, pending: Pending) {
        match pending {
            Pending::Deliver { to, from, bytes } => {
                let message = Message::decode(&bytes).unwrap();
                self.mischief(to, &message);
                self.apply(to, Event::Received { from, message });
            }
            Pending::Expire { node, view, at } => {
                if self.replicas[node].timer == Some((view, at)) {
                    self.apply(node, Event::Expired(view));
                }
            }
            Pending::Submit { node, command } => self.apply(node, Event::Submitted(command)),
        }
    }

    /// Checks that honest `node` decides `blocks` where every other
    /// honest replica decided the same ones.
    fn record(&mut self, node: usize, blocks: &[Block]) {
        let replica = &mut self.replicas[node];
        for block in blocks {
            if self.ended.is_some_and(|ended| replica.decided > ended) {
                let past = format!(
                    "{} decided {} past the block that ends the epoch",
                    replica.core.node(),
                    block.id()
                );
                self.fork = self.fork.take().or(Some(past));
            }
            if self
                .change
                .as_ref()
                .is_some_and(|change| block.commands().contains(change))
            {
                self.ended = self.ended.or(Some(replica.decided));
            }
            match self.log.get(replica.decided) {
                None => self.log.push(block.id()),
                Some(expected) if *expected == block.id() => {}
                Some(expected) => {
                    let fork = format!(
                        "{} decided {} where another decided {expected}",
                        replica.core.node(),
                        block.id()
                    );
                    self.fork = self.fork.take().or(Some(fork));
                }
            }
            replica.decided = replica.decided.saturating_add(1);
            let ours = block
                .commands()
                .iter()
                .filter(|command| command.starts_with(b"command "));
            replica.commands.extend(ours.cloned());
        }
    }

    /// Whether every honest replica decided every command, or, if the
    /// clients submitted a change, ended the epoch at the block that
    /// holds it.
    fn all_decided(&self) -> bool {
        match (&self.change, self.ended) {
            (None, _) => {
                let count = usize::try_from(COMMANDS).unwrap();
                self.honest().all(|replica| replica.commands.len() == count)
            }
            (Some(_), None) => false,
            (Some(change), Some(ended)) => self.honest().all(|replica| {
                replica.decided == ended.saturating_add(1)
                    && replica
                        .core
                        .ending()
                        .is_some_and(|ending| Order::Change(ending.clone()).encode() == *change)
            }),
        }
    }
}

/// The change to a committee of the same members in the next epoch, which
/// all of them endorse in `domain`.
fn handover(keys: &[SigningKey], committee: &Committee, domain: Domain) -> ChangeCertificate {
    let peers = keys
        .iter()
        .enumerate()
        .map(|(i, key)| {
            let port = u16::try_from(i).unwrap().saturating_add(7000);
            let addr = SocketAddr::from(([127, 0, 0, 1], port));
            (id(i), Peer::new(addr, key.verifying_key()))
        })
        .collect();
    let change = Change::new(Epoch::new(1), committee.clone(), peers).unwrap();
    let endorsements: Vec<Endorsement> = keys
        .iter()
        .enumerate()
        .map(|(i, key)| Endorsement::sign(key, domain, id(i), &change))
        .collect();
    ChangeCertificate::new(change, endorsements)
}

fn seeds() -> Vec<u64> {
    if let Ok(seed) = std::env::var("OLEAPH_SIM_SEED") {
        return vec![seed.parse().unwrap()];
    }
    let count = std::env::var("OLEAPH_SIM_SEEDS")
        .ok()
        .and_then(|seeds| seeds.parse().ok())
        .unwrap_or(12);
    (0..count).collect()
}

fn check(behaviors: &[Behavior]) {
    check_ending(behaviors, Ends::Never);
}

fn check_ending(behaviors: &[Behavior], ends: Ends) {
    for seed in seeds() {
        let mut sim = Sim::new(seed, behaviors, ends);
        if let Err(failure) = sim.run() {
            panic!("seed {seed}, {behaviors:?}: {failure}");
        }
    }
}

mod tests {
    use super::Behavior::{Crash, Equivocate, Forge, Honest, Late, Mute, Silent};
    use super::Ends::Midway;
    use super::{check, check_ending};

    #[test]
    fn honest_replicas_decide_every_command() {
        check(&[Honest, Honest, Honest, Honest]);
    }

    #[test]
    fn a_silent_replica_holds_up_its_views_only() {
        check(&[Honest, Silent, Honest, Honest]);
    }

    #[test]
    fn an_equivocating_replica_splits_no_one() {
        check(&[Honest, Honest, Equivocate, Honest]);
    }

    #[test]
    fn a_mute_top_rank_costs_a_rank_s_delay() {
        check(&[Honest, Mute, Honest, Honest]);
        check(&[Honest, Mute, Honest, Mute, Honest, Honest, Honest]);
    }

    #[test]
    fn a_late_top_rank_splits_shares_but_stalls_no_view() {
        check(&[Late, Honest, Honest, Honest]);
        check(&[Late, Honest, Late, Honest, Honest, Honest, Honest]);
    }

    #[test]
    fn forgeries_count_for_nothing() {
        check(&[Forge, Honest, Honest, Honest]);
    }

    #[test]
    fn crashed_replicas_never_sign_twice_in_a_view() {
        check(&[Crash, Crash, Crash, Crash]);
        check(&[Crash, Honest, Equivocate, Crash]);
    }

    #[test]
    fn every_honest_replica_ends_the_epoch_at_the_change() {
        check_ending(&[Honest, Honest, Honest, Honest], Midway);
        check_ending(&[Honest, Silent, Honest, Honest], Midway);
        check_ending(&[Honest, Honest, Equivocate, Honest], Midway);
        check_ending(&[Forge, Honest, Honest, Honest], Midway);
        check_ending(&[Honest, Mute, Honest, Honest], Midway);
        check_ending(&[Crash, Honest, Equivocate, Crash], Midway);
    }

    #[test]
    fn seven_replicas_survive_two_faulty() {
        check(&[Honest, Equivocate, Honest, Honest, Silent, Honest, Honest]);
        check(&[Forge, Honest, Honest, Honest, Silent, Honest, Honest]);
        check(&[
            Equivocate, Honest, Honest, Equivocate, Honest, Honest, Honest,
        ]);
    }
}
