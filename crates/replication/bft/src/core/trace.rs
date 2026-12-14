//! Trace validation: replays runs of the Quint model
//! `specs/rounds/rounds.qnt` against [`Core`], to find where the model and
//! the code part.
//!
//! A trace, in the Informal Trace Format, holds every state of one run of
//! the model and, for each step, the action taken and the choices it made.
//! The replay is the network and the faulty replicas. It keeps a `Core` for
//! each correct replica and hands it the event the action stands for: a
//! command when the model proposes, which it then takes back, as the model
//! leaves to chance whether a proposer has any, and which it holds before
//! it comes, as the model rouses an idle round with an action of its own;
//! a command alone when the model rouses; a proposal; a rank's turn;
//! a notarization or finalization, signed with the members' keys by the
//! shares the model's pools hold; a restart from its journal. It answers
//! every request for a block, as the model takes every body to be at hand,
//! and makes and signs the faulty replicas' blocks. After every step it
//! checks that each replica's round, turn, the notarization it entered
//! on, the blocks of its round it holds and shared notarization for, its
//! last proposal and the blocks it decided are the model's, and that the
//! proposals and shares it sent are the ones the model added.
//!
//! The traces are `specs/rounds/traces/*.itf.json`, or those in the
//! directory `OLEAPH_BFT_TRACES` names. `specs/check.sh` makes new ones.

mod itf;

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use oleaph_consensus::NodeId;
use oleaph_itf::Trace;

use super::{Config, Core, Event};
use crate::chain::block::{Block as RealBlock, Proposal};
use crate::chain::vote::{Backing, BlockId, Certificate, Justify, Mark, Stage, Vote};
use crate::core::Message;
use crate::core::Recovered;
use crate::fixture::{DOMAIN, committee, key};
use crate::view::{Rank, Time, View};

/// A replica's name in the model: `n1` to `n4`, members 1 to 4.
type Name = String;

/// `Replica`: what a correct replica keeps.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Replica {
    round: u64,
    turn: u64,
    /// The block it entered its round on, if it knows it.
    entered: Option<u64>,
    noted: BTreeSet<u64>,
    proposed: BTreeSet<u64>,
    seen: BTreeSet<u64>,
    decided: BTreeSet<u64>,
}

/// `Block`, without what the model derives from its chain.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Block {
    round: u64,
    rank: u64,
    proposer: Name,
    parent: u64,
}

/// `Share`: a notarization or finalization share.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Share {
    signer: Name,
    block: u64,
}

/// One state of a trace, with the action that led to it and the choices
/// the action made.
#[derive(Debug, Clone)]
struct State {
    replicas: BTreeMap<Name, Replica>,
    blocks: BTreeMap<u64, Block>,
    notes: BTreeSet<Share>,
    finals: BTreeSet<Share>,
    /// The notarization shares marked fast.
    fasts: BTreeSet<Share>,
    action: String,
    picks: Picks,
}

/// The choices the action that led to a state made, of those the replay
/// reads.
#[derive(Debug, Clone, Default)]
struct Picks {
    replica: Option<Name>,
    block: Option<u64>,
}

/// A correct replica as the code runs it.
#[derive(Debug)]
struct Node {
    core: Core,
    /// What its journal holds, to restart from.
    durable: Recovered,
    /// Every block it decided, crashes or not.
    decided: BTreeSet<BlockId>,
}

/// What a replica sent in one step of the model.
#[derive(Debug, Default)]
struct Sent {
    proposals: Vec<Proposal>,
    notarized: BTreeSet<BlockId>,
    fast: BTreeSet<BlockId>,
    finalized: BTreeSet<BlockId>,
}

/// One trace being replayed.
#[derive(Debug)]
struct Replay {
    name: String,
    nodes: BTreeMap<Name, Node>,
    /// The code's signed proposal for each of the model's blocks.
    blocks: BTreeMap<u64, Proposal>,
    commands: u64,
    /// The step being replayed.
    step: usize,
}

fn member(name: &str) -> NodeId {
    NodeId::new(
        name.strip_prefix('n')
            .and_then(|digits| digits.parse().ok())
            .unwrap_or_else(|| panic!("not a member: {name}")),
    )
}

fn config(name: &str) -> Config {
    let node = member(name);
    Config::new(node, key(node.get()), committee(), DOMAIN)
}

fn rank(rank: u64) -> Rank {
    u8::try_from(rank)
        .ok()
        .and_then(Rank::new)
        .unwrap_or_else(|| panic!("no rank {rank}"))
}

/// Another member than `name`, for messages whose sender does not matter.
fn other(name: &str) -> NodeId {
    let me = member(name);
    (1..=4)
        .map(NodeId::new)
        .find(|node| *node != me)
        .unwrap_or(me)
}

impl Replay {
    fn new(name: String) -> Self {
        Self {
            name,
            nodes: BTreeMap::new(),
            blocks: BTreeMap::new(),
            commands: 0,
            step: 0,
        }
    }

    // --- What the model's pools hold, signed ---

    fn id(&self, block: u64) -> BlockId {
        if block == 0 {
            return BlockId::GENESIS;
        }
        self.blocks.get(&block).map_or_else(
            || panic!("{}: block {block} unknown", self.name),
            |proposal| proposal.block().id(),
        )
    }

    /// `signer`'s vote of `stage` for the model's `block`, marked `mark`.
    fn vote(&self, signer: &str, (stage, mark): (Stage, Mark), block: u64) -> Vote {
        let (view, id) = (self.blocks[&block].block().view(), self.id(block));
        let signer = member(signer);
        Vote::sign(&key(signer.get()), DOMAIN, signer, (view, stage, mark), id)
    }

    /// The certificate of `stage` for the model's `block` that `shares`,
    /// those of the model's pool, make, with the shares of `fast` marked.
    fn certificate(
        &self,
        shares: &BTreeSet<Share>,
        (stage, fast): (Stage, &BTreeSet<Share>),
        block: u64,
    ) -> Certificate {
        let (view, id) = (self.blocks[&block].block().view(), self.id(block));
        let mut marked = BTreeSet::new();
        let signatures = shares
            .iter()
            .filter(|share| share.block == block)
            .map(|share| {
                let mark = if fast.contains(share) {
                    let _new: bool = marked.insert(member(&share.signer));
                    Mark::Fast
                } else {
                    Mark::Plain
                };
                let vote = self.vote(&share.signer, (stage, mark), block);
                (vote.voter(), vote.ballot().clone())
            })
            .collect();
        Certificate::new((view, stage), id, signatures).marked(marked)
    }

    /// A notarization of the model's `block` from the pool of `state`,
    /// that does not show the block final on the fast path, as the model
    /// leaves that to `finalize`: its shares unmarked, and every fast vote
    /// of its round, and every top proposal there, as its backing.
    fn notarization(&self, state: &State, block: u64) -> Certificate {
        let notarize = Stage::Notarize(rank(state.blocks[&block].rank));
        let round = state.blocks[&block].round;
        let fast = state
            .fasts
            .iter()
            .filter(|share| state.blocks[&share.block].round == round)
            .map(|share| {
                let rank = rank(state.blocks[&share.block].rank);
                let vote = self.vote(
                    &share.signer,
                    (Stage::Notarize(rank), Mark::Fast),
                    share.block,
                );
                Backing::Vote(vote)
            });
        let tops = state
            .blocks
            .iter()
            .filter(|(id, made)| **id != 0 && made.round == round && made.rank == 0)
            .filter_map(|(id, _)| self.blocks.get(id))
            .map(|proposal| Backing::Top(proposal.block().id(), proposal.seal().clone()));
        self.certificate(&state.notes, (notarize, &BTreeSet::new()), block)
            .backed(fast.chain(tops).collect())
    }

    /// The proof that the model's `block` is final: a finalization if its
    /// pool holds one, or else the notarization its fast votes make.
    fn finality(&self, state: &State, block: u64) -> Certificate {
        let finalize = self.certificate(&state.finals, (Stage::Finalize, &BTreeSet::new()), block);
        if finalize.ballots().len() >= committee().quorum() {
            return finalize;
        }
        let notarize = Stage::Notarize(rank(state.blocks[&block].rank));
        self.certificate(&state.notes, (notarize, &state.fasts), block)
    }

    // --- Driving the code ---

    /// A command no replica was given before.
    fn command(&mut self) -> Vec<u8> {
        self.commands = self.commands.saturating_add(1);
        format!("command {}", self.commands).into_bytes()
    }

    fn node(&mut self, name: &str) -> &mut Node {
        self.nodes
            .get_mut(name)
            .unwrap_or_else(|| panic!("{name} is not correct"))
    }

    /// Hands `event` to `name`, and every block it asks for after it, as
    /// the model takes every body to be at hand.
    fn run(&mut self, name: &str, event: Event, sent: &mut Sent) {
        let mut events = vec![event];
        while let Some(next) = events.pop() {
            let node = self.node(name);
            let (records, effects) = node.core.handle(next).into_parts();
            for record in records {
                node.durable.note(record);
            }
            node.decided
                .extend(effects.decided().iter().map(RealBlock::id));
            let answers: Vec<Event> = effects
                .messages()
                .iter()
                .filter_map(|outgoing| self.route(name, outgoing.message(), sent))
                .collect();
            events.extend(answers);
        }
    }

    /// Notes what `name` sent, and answers a request for a block.
    fn route(&self, name: &str, message: &Message, sent: &mut Sent) -> Option<Event> {
        match message {
            Message::Proposal(proposal) => sent.proposals.push(proposal.clone()),
            Message::Vote(vote) => {
                let shares = match vote.stage() {
                    Stage::Notarize(_) => &mut sent.notarized,
                    Stage::Finalize => &mut sent.finalized,
                };
                let _new: bool = shares.insert(vote.block());
                if vote.mark() == Mark::Fast {
                    let _first: bool = sent.fast.insert(vote.block());
                }
            }
            Message::Fetch(id) => {
                let block = self
                    .blocks
                    .values()
                    .map(Proposal::block)
                    .find(|block| block.id() == *id)?;
                return Some(Event::Received {
                    from: other(name),
                    message: Message::Deliver(block.clone()),
                });
            }
            Message::Deliver(_)
            | Message::Certificate(_)
            | Message::Forward(_)
            | Message::Checkpoint(_)
            | Message::Certified(_)
            | Message::Want(..)
            | Message::Manifest(..)
            | Message::Chunk(..)
            | Message::Handoff(..)
            | Message::Attestation(_) => {}
        }
        None
    }

    fn deliver(&mut self, name: &str, from: NodeId, message: Message, sent: &mut Sent) {
        self.run(name, Event::Received { from, message }, sent);
    }

    /// Starts `name` from `durable`.
    fn start(&mut self, name: &str, durable: Recovered, sent: &mut Sent) {
        let core = Core::recover(config(name), durable.clone());
        let decided = self
            .nodes
            .remove(name)
            .map(|node| node.decided)
            .unwrap_or_default();
        drop(self.nodes.insert(
            name.to_owned(),
            Node {
                core,
                durable,
                decided,
            },
        ));
        self.run(name, Event::Start, sent);
    }

    /// Takes the step that led from `before` to `after`: what a correct
    /// replica sent in it, by name. The faulty replicas' blocks and shares
    /// wait in the model's pools.
    fn step(&mut self, before: &State, after: &State) -> BTreeMap<Name, Sent> {
        let mut sent = BTreeMap::new();
        match after.action.as_str() {
            "propose" | "receive" | "wait" | "rouse" | "advance" | "finalize" | "crash" => {
                let name = after.replica();
                let mut out = Sent::default();
                self.correct(before, after, &name, &mut out);
                drop(sent.insert(name, out));
            }
            "faultyPropose" | "faultyNotarize" | "faultyFinalize" | "faultyFast" => {}
            other => panic!("{}: unknown action {other}", self.name),
        }
        sent
    }

    fn correct(&mut self, before: &State, after: &State, name: &str, sent: &mut Sent) {
        match after.action.as_str() {
            "propose" => {
                let command = self.command();
                // Held before it comes, so that it rouses no idle round:
                // the model rouses with an action of its own.
                self.node(name).core.hold(vec![command.clone()]);
                self.run(name, Event::Submitted(command), sent);
                // The proposer has no more commands, as the model has it.
                self.node(name).core.pending.clear();
            }
            "rouse" => {
                let command = self.command();
                self.run(name, Event::Submitted(command), sent);
                self.node(name).core.pending.clear();
            }
            "receive" => {
                let block = after.block();
                let proposal = self.blocks[&block].clone();
                let from = proposal.proposer();
                self.deliver(name, from, Message::Proposal(proposal), sent);
            }
            "wait" => {
                let view = self.node(name).core.view();
                self.run(name, Event::Expired(view), sent);
            }
            "advance" => {
                let certificate = self.notarization(before, after.block());
                self.deliver(name, other(name), Message::Certificate(certificate), sent);
            }
            "finalize" => {
                let certificate = self.finality(before, after.block());
                self.deliver(name, other(name), Message::Certificate(certificate), sent);
            }
            _crash => {
                let durable = self.node(name).durable.clone();
                self.start(name, durable, sent);
            }
        }
    }

    // --- Comparing ---

    /// Where the replay is, for a failure to name.
    fn at(&self, action: &str) -> String {
        format!("{} step {} ({action})", self.name, self.step)
    }

    /// Takes in the blocks the step added: the code's own for a correct
    /// proposer, which must have sent it, or one made here for a faulty
    /// one.
    fn learn_blocks(&mut self, before: &State, after: &State, sent: &BTreeMap<Name, Sent>) {
        for (id, block) in &after.blocks {
            if *id == 0 || self.blocks.contains_key(id) {
                continue;
            }
            let proposal = if after.replicas.contains_key(&block.proposer) {
                self.proposed(after, *id, block, sent)
            } else {
                self.forged(before, *id, block)
            };
            drop(self.blocks.insert(*id, proposal));
        }
    }

    /// A faulty proposer's block: commands that set it apart from any
    /// other, on the notarization of its parent the pool held as it made
    /// it, a quorum's or not.
    fn forged(&self, state: &State, id: u64, block: &Block) -> Proposal {
        let justify = if block.parent == 0 {
            Justify::Genesis
        } else {
            Justify::Certified(self.notarization(state, block.parent))
        };
        let made = RealBlock::new(
            (View::new(block.round), rank(block.rank)),
            justify,
            Time::ZERO,
            vec![format!("faulty {id}").into_bytes()],
        );
        let proposer = member(&block.proposer);
        Proposal::sign(&key(proposer.get()), DOMAIN, proposer, made)
    }

    /// The proposal the correct proposer of the model's block `id` sent.
    fn proposed(
        &self,
        after: &State,
        id: u64,
        block: &Block,
        sent: &BTreeMap<Name, Sent>,
    ) -> Proposal {
        let at = self.at(&after.action);
        let Some(proposal) = sent
            .get(&block.proposer)
            .and_then(|out| out.proposals.first())
        else {
            panic!(
                "{at}: {} proposed block {id} in the model only",
                block.proposer
            );
        };
        let made = proposal.block();
        assert_eq!(made.view().get(), block.round, "{at}: round of block {id}");
        assert_eq!(made.rank(), rank(block.rank), "{at}: rank of block {id}");
        assert_eq!(
            made.parent(),
            self.id(block.parent),
            "{at}: parent of block {id}"
        );
        proposal.clone()
    }

    fn ids(&self, blocks: &BTreeSet<u64>) -> BTreeSet<BlockId> {
        blocks.iter().map(|block| self.id(*block)).collect()
    }

    fn compare(&self, before: &State, after: &State, sent: &BTreeMap<Name, Sent>) {
        for (name, model) in &after.replicas {
            let at = format!("{}, {name}", self.at(&after.action));
            let node = &self.nodes[name];
            let core = &node.core;
            assert_eq!(core.view.get(), model.round, "{at}: round");
            assert_eq!(u64::from(core.turn.get()), model.turn, "{at}: turn");
            let entered =
                (core.entered.view().next() == Some(core.view)).then(|| core.entered.block());
            assert_eq!(
                entered,
                model.entered.map(|block| self.id(block)),
                "{at}: the notarization it entered on"
            );
            let held: BTreeSet<BlockId> = core
                .blocks
                .values()
                .filter(|block| block.view() == core.view)
                .map(RealBlock::id)
                .collect();
            assert_eq!(held, self.ids(&model.seen), "{at}: blocks of its round");
            let noted: BTreeSet<BlockId> = core.noted.iter().map(|(_, id)| *id).collect();
            let noted_here: BTreeSet<u64> = model
                .noted
                .iter()
                .copied()
                .filter(|block| after.blocks[block].round == model.round)
                .collect();
            assert_eq!(noted, self.ids(&noted_here), "{at}: shares of its round");
            assert_eq!(
                core.proposed.get(),
                model.proposed.last().copied().unwrap_or(0),
                "{at}: last proposal"
            );
            assert_eq!(
                node.decided,
                self.ids(&after.decided(&model.decided)),
                "{at}: decided"
            );
            let out = sent.get(name);
            let added = |old: &BTreeSet<Share>, new: &BTreeSet<Share>| -> BTreeSet<BlockId> {
                new.difference(old)
                    .filter(|share| share.signer == *name)
                    .map(|share| self.id(share.block))
                    .collect()
            };
            let nothing = BTreeSet::new();
            assert_eq!(
                out.map_or(&nothing, |out| &out.notarized),
                &added(&before.notes, &after.notes),
                "{at}: notarization shares"
            );
            assert_eq!(
                out.map_or(&nothing, |out| &out.fast),
                &added(&before.fasts, &after.fasts),
                "{at}: fast votes"
            );
            assert_eq!(
                out.map_or(&nothing, |out| &out.finalized),
                &added(&before.finals, &after.finals),
                "{at}: finalization shares"
            );
            let proposed = after
                .blocks
                .iter()
                .filter(|(id, block)| !before.blocks.contains_key(id) && block.proposer == *name)
                .count();
            assert_eq!(
                out.map_or(0, |out| out.proposals.len()),
                proposed,
                "{at}: proposals"
            );
        }
    }

    fn replay(mut self, states: &[State]) {
        let Some(first) = states.first() else {
            return;
        };
        let mut started = BTreeMap::new();
        for name in first.replicas.keys() {
            let mut out = Sent::default();
            self.start(name, Recovered::default(), &mut out);
            drop(started.insert(name.clone(), out));
        }
        self.compare(first, first, &started);
        for pair in states.windows(2) {
            let (before, after) = (&pair[0], &pair[1]);
            self.step = self.step.saturating_add(1);
            let sent = self.step(before, after);
            self.learn_blocks(before, after, &sent);
            self.compare(before, after, &sent);
        }
    }
}

#[test]
fn the_code_follows_the_model() {
    let fixed = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../specs/rounds/traces");
    let paths = oleaph_itf::traces("OLEAPH_BFT_TRACES", &fixed).unwrap();
    assert!(!paths.is_empty(), "no traces to replay");
    for path in paths {
        let trace = Trace::read(&path).unwrap();
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        Replay::new(name).replay(&State::all(&trace).unwrap());
    }
}
