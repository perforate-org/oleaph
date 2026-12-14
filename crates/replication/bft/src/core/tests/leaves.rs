//! Members vote with LMS leaves once blocks decide their keys, and
//! learn the keys others introduce.

use std::collections::BTreeMap;

use oleaph_consensus::NodeId;

use super::{
    Forge, Forged, Lossless, Recipe, certified, certify, config, core, proposal, receive, stall,
    started,
};
use crate::chain::block::{Block, Order, Proposal};
use crate::chain::vote::{Ballot, BlockId, Justify};
use crate::checkpoint::{Checkpoint, Height, StateRoot};
use crate::core::Message;
use crate::core::{Core, Effects, Event, Record, Recovered};
use crate::fixture::{DOMAIN, key};
use crate::rejection::Rejection;
use crate::view::{Rank, View};

/// A key of height 5, which lasts 4 views, for `node`, from `nonce`.
fn forged_for(node: NodeId, forge: Forge, nonce: u8) -> Forged {
    let recipe = Recipe::new([nonce; 16], oleaph_crypto::lms::Height::H5);
    Forged::new(
        forge,
        recipe,
        recipe.make(&crate::fixture::mint(node.get())),
    )
}

/// A lossless network, and the keys the replicas asked for.
#[derive(Default)]
struct Forging {
    network: Lossless,
    asked: Vec<(NodeId, Forge)>,
}

impl Forging {
    fn take(&mut self, node: NodeId, effects: &Effects, nodes: &[NodeId]) {
        self.network.take(node, effects, nodes);
        self.asked
            .extend(effects.forges().iter().map(|forge| (node, *forge)));
    }
}

/// Runs `cores` over a lossless network for `rounds` messages, making
/// every key a replica asks for, a command from each first and whenever
/// the network runs dry.
fn run_forging(cores: &mut BTreeMap<NodeId, Core>, rounds: usize, nonce: &mut u8) -> Lossless {
    let nodes: Vec<NodeId> = cores.keys().copied().collect();
    let mut net = Forging::default();
    for (node, core) in cores.iter_mut() {
        let submitted = core
            .handle(Event::Submitted(format!("from {node}").into_bytes()))
            .persisted();
        net.take(*node, &submitted, &nodes);
        let started = core.handle(Event::Start).persisted();
        net.take(*node, &started, &nodes);
    }
    for _ in 0..rounds {
        if let Some((node, forge)) = net.asked.pop() {
            *nonce = nonce.wrapping_add(1);
            let core = cores.get_mut(&node).unwrap();
            let made = core
                .handle(Event::Forged(forged_for(node, forge, *nonce)))
                .persisted();
            net.take(node, &made, &nodes);
            continue;
        }
        let Some((from, to, message)) = net.network.queue.pop_front() else {
            for (node, core) in cores.iter_mut() {
                let command = format!("from {node} in {}", core.view()).into_bytes();
                let submitted = core.handle(Event::Submitted(command)).persisted();
                net.take(*node, &submitted, &nodes);
            }
            continue;
        };
        let received = cores
            .get_mut(&to)
            .unwrap()
            .handle(Event::Received { from, message })
            .persisted();
        assert_eq!(received.rejected(), None, "honest messages");
        net.take(to, &received, &nodes);
    }
    net.network
}

/// Whether `node` signed the certificate `block` shows with a leaf.
fn leaf_signed(block: &Block, node: NodeId) -> bool {
    match block.justify() {
        Justify::Certified(certificate) => {
            matches!(certificate.ballots().get(&node), Some(Ballot::Leaf { .. }))
        }
        Justify::Genesis => false,
    }
}

#[test]
fn members_vote_with_leaves_once_their_keys_are_decided_and_renew_them() {
    let mut cores: BTreeMap<NodeId, Core> = (1..=4)
        .map(|node| (NodeId::new(node), core(NodeId::new(node))))
        .collect();
    let mut nonce = 0;
    let network = run_forging(&mut cores, 6_000, &mut nonce);
    let decided = &network.decided[&NodeId::new(1)];
    for blocks in network.decided.values() {
        let common = blocks.len().min(decided.len());
        assert_eq!(blocks[..common], decided[..common], "the same blocks");
    }
    let introduced: Vec<(NodeId, View)> = decided
        .iter()
        .flat_map(Block::commands)
        .filter_map(|command| Order::introduction(command))
        .map(|introduction| (introduction.node(), introduction.since()))
        .collect();
    for node in (1..=4).map(NodeId::new) {
        let keys = introduced.iter().filter(|(by, _)| *by == node).count();
        assert!(
            keys >= 2,
            "{node} introduced a key and the next: {introduced:?}"
        );
        assert!(
            decided
                .iter()
                .rev()
                .take(4)
                .any(|block| leaf_signed(block, node)),
            "{node} votes with a leaf at the end"
        );
    }
    assert!(
        !leaf_signed(decided.first().unwrap(), NodeId::new(1)),
        "the first certificates are signed with identity keys"
    );
    assert!(nonce >= 8, "every replica renewed its key: {nonce}");
}

#[test]
fn a_replica_that_missed_the_introductions_fetches_them_and_follows() {
    let mut cores: BTreeMap<NodeId, Core> = (1..=4)
        .map(|node| (NodeId::new(node), core(NodeId::new(node))))
        .collect();
    let network = run_forging(&mut cores, 3_000, &mut 0);
    let decided = &network.decided[&NodeId::new(1)];
    let last = decided.last().unwrap();
    assert!(
        last.justify().view() > View::GENESIS,
        "the run decided blocks"
    );
    // A replica that took part in none of it: it ranks the view by the
    // turns of blocks it lacks, and the newest certificate holds leaves
    // of keys only those blocks introduce.
    let mut behind = started(NodeId::new(4));
    let next = proposal(last.view().get(), last.justify().clone());
    let mut answer = receive(&mut behind, Message::Proposal(next.clone()));
    assert!(
        matches!(
            answer.rejected(),
            Some(Rejection::Unranked(..) | Rejection::Unintroduced(..))
        ),
        "{:?}",
        answer.rejected()
    );
    let mut fetched = 0;
    while let Some(id) = answer.messages().iter().find_map(|out| {
        if let Message::Fetch(id) = out.message() {
            Some(*id)
        } else {
            None
        }
    }) {
        let block = decided.iter().find(|block| block.id() == id).unwrap();
        answer = receive(&mut behind, Message::Deliver(block.clone()));
        assert_eq!(answer.rejected(), None, "wanted");
        fetched += 1;
    }
    assert!(fetched > 1, "back through the chain: {fetched}");
    let again = receive(&mut behind, Message::Proposal(next));
    assert!(
        !matches!(
            again.rejected(),
            Some(Rejection::Unranked(..) | Rejection::Unintroduced(..))
        ),
        "knows the turns and keys now: {:?}",
        again.rejected()
    );
}

#[test]
fn a_fetched_block_leads_back_only_to_undecided_views() {
    let fetches = |effects: &Effects| {
        effects
            .messages()
            .iter()
            .filter(
                |out| matches!(out.message(), Message::Fetch(id) if *id == BlockId::new([7; 32])),
            )
            .count()
    };
    let mut core = started(NodeId::new(4));
    let block = Block::untimed(View::new(5), certify(4, BlockId::new([7; 32])), Vec::new());
    core.trace(block.id());
    let delivered = receive(&mut core, Message::Deliver(block));
    assert_eq!(delivered.rejected(), None, "wanted");
    assert_eq!(fetches(&delivered), 1, "its parent");
    core.wanted.clear();
    core.committed = (BlockId::new([7; 32]), View::new(4));
    let child = Block::untimed(
        View::new(5),
        certify(4, BlockId::new([7; 32])),
        vec![b"x".to_vec()],
    );
    core.trace(child.id());
    let answered = receive(&mut core, Message::Deliver(child));
    assert_eq!(fetches(&answered), 0, "decided already");
}

#[test]
fn a_restarted_replica_knows_the_keys_its_blocks_introduce() {
    let root = crate::fixture::mint(3)
        .secret(&[1; 16], oleaph_crypto::lms::Height::H5)
        .public();
    let introduction = crate::chain::vote::Introduction::sign(
        &key(3),
        DOMAIN,
        NodeId::new(3),
        View::new(4),
        root.clone(),
    );
    let block = Block::untimed(
        View::new(1),
        Justify::Genesis,
        vec![Order::Introduce(introduction).encode()],
    );
    let mut recovered = Recovered::default();
    recovered.note(Record::Block(block));
    let core = Core::recover(config(NodeId::new(2)), recovered);
    assert!(
        core.known.introduces(NodeId::new(3), View::new(4), &root),
        "heard in a block it holds"
    );
}

#[test]
fn a_replica_asks_again_for_the_keys_that_never_came() {
    let node = NodeId::new(2);
    let mut recovered = Recovered::default();
    let recipe = Recipe::new([5; 16], oleaph_crypto::lms::Height::H5);
    recovered.note(Record::Leaf(View::new(3), recipe));
    let mut core = Core::recover(config(node), recovered);
    let started = core.handle(Event::Start).persisted();
    let asked = [Forge::Again(View::new(3), recipe), Forge::Fresh];
    assert!(
        asked.iter().all(|forge| started.forges().contains(forge)),
        "{:?}",
        started.forges()
    );
    // Neither key comes, and the view stalls.
    let expired = stall(&mut core);
    assert!(
        asked.iter().all(|forge| expired.forges().contains(forge)),
        "asked again: {:?}",
        expired.forges()
    );
    let _first = core
        .handle(Event::Forged(forged_for(node, Forge::Fresh, 6)))
        .persisted();
    let newest = core.leaves.last();
    assert!(newest.is_some(), "the first new key is taken");
    let second = core.handle(Event::Forged(forged_for(node, Forge::Fresh, 7)));
    let (records, _) = second.into_parts();
    assert!(records.is_empty(), "the second is dropped: {records:?}");
    assert_eq!(core.leaves.last(), newest);
}

#[test]
fn a_restarted_replica_makes_its_keys_again_and_takes_only_those() {
    let node = NodeId::new(2);
    let mut recovered = Recovered::default();
    let recipe = Recipe::new([5; 16], oleaph_crypto::lms::Height::H5);
    recovered.note(Record::Leaf(View::new(3), recipe));
    let mut core = Core::recover(config(node), recovered);
    let started = core.handle(Event::Start).persisted();
    assert!(
        started
            .forges()
            .contains(&Forge::Again(View::new(3), recipe)),
        "{:?}",
        started.forges()
    );
    let stray = core
        .handle(Event::Forged(forged_for(
            node,
            Forge::Again(View::new(4), recipe),
            5,
        )))
        .persisted();
    assert_eq!(stray.rejected(), None, "ignored");
    assert!(core.leaves.last().is_none(), "a key it did not ask for");
    let _again = core
        .handle(Event::Forged(forged_for(
            node,
            Forge::Again(View::new(3), recipe),
            5,
        )))
        .persisted();
    assert_eq!(
        core.leaves.last(),
        Some(View::new(3)),
        "the key it asked for"
    );
    let step = core.handle(Event::Forged(forged_for(node, Forge::Fresh, 6)));
    let (records, _) = step.into_parts();
    assert!(
        records
            .iter()
            .any(|record| matches!(record, Record::Leaf(since, _) if *since > View::new(3))),
        "a new key is written down, after the old: {records:?}"
    );
    let checkpoint = Checkpoint::new(
        Height::new(5),
        BlockId::new([5; 32]),
        View::new(5),
        StateRoot::new([1; 32]),
    );
    let kept: Vec<View> = core
        .compact(&certified(checkpoint))
        .into_iter()
        .filter_map(|record| match record {
            Record::Leaf(since, _) => Some(since),
            Record::Block(_)
            | Record::Seal(..)
            | Record::Vote(_)
            | Record::Safety(_)
            | Record::Committed(..)
            | Record::Checkpoint(_)
            | Record::Epoch(_) => None,
        })
        .collect();
    assert_eq!(kept.len(), 2, "both keys outlive a compaction: {kept:?}");
    assert_eq!(kept.first(), Some(&View::new(3)), "the old first");
}

#[test]
fn a_second_share_for_the_top_rank_is_signed_with_the_identity_key() {
    let mut cores: BTreeMap<NodeId, Core> = (1..=4)
        .map(|node| (NodeId::new(node), core(NodeId::new(node))))
        .collect();
    let _network = run_forging(&mut cores, 3_000, &mut 0);
    // A replica that shared, with a leaf, for a top block of its view.
    let (node, replica, (view, id)) = cores
        .iter_mut()
        .find_map(|(node, replica)| {
            let view = replica.view;
            let id = replica
                .noted
                .iter()
                .find(|(rank, _)| *rank == Rank::TOP)
                .map(|(_, id)| *id)?;
            let leaf = replica.cast.iter().any(|vote| {
                vote.view() == view
                    && vote.block() == id
                    && matches!(vote.ballot(), Ballot::Leaf { .. })
            });
            leaf.then_some((*node, replica, (view, id)))
        })
        .expect("a replica voted with a leaf in its view");
    let block = replica.blocks[&id].clone();
    let proposer = replica.heard[&(view, id)].proposer();
    // Its proposer equivocates.
    let twin = Block::new(
        (view, Rank::TOP),
        block.justify().clone(),
        block.time(),
        vec![b"twin".to_vec()],
    );
    let twin = Proposal::sign(&key(proposer.get()), DOMAIN, proposer, twin);
    let shared = replica
        .handle(Event::Received {
            from: proposer,
            message: Message::Proposal(twin.clone()),
        })
        .persisted();
    let share = shared
        .messages()
        .iter()
        .find_map(|out| {
            let Message::Vote(vote) = out.message() else {
                return None;
            };
            (vote.block() == twin.block().id()).then(|| vote.clone())
        })
        .unwrap_or_else(|| panic!("{node} shares for the twin: {shared:?}"));
    assert!(
        matches!(share.ballot(), Ballot::Identity(_)),
        "its leaf for the rank signed the first"
    );
}
