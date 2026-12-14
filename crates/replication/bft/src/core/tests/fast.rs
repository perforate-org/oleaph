//! The fast path: a top block's proposal and the first share of each
//! replica in a view are fast votes, which unlock notarizations.

use std::collections::BTreeSet;

use oleaph_consensus::NodeId;

use super::{
    at, core, notarization, notarized_by, proposal, ranked, receive, second, top, votes_in,
};
use crate::chain::block::Order;
use crate::chain::evidence::Equivocation;
use crate::chain::vote::{Justify, Mark, Stage, Vote};
use crate::core::Event;
use crate::core::Message;
use crate::fixture::{DOMAIN, key};
use crate::view::{Rank, View};

/// A replica in view 1 that neither proposes in it nor ranks second.
fn bystander() -> NodeId {
    (1..=4)
        .map(NodeId::new)
        .find(|node| ![Rank::TOP, second()].map(|rank| at(1, rank)).contains(node))
        .unwrap()
}

#[test]
fn a_top_proposer_that_equivocates_gives_way_to_the_next_rank() {
    let mut replica = core(bystander());
    let _start = replica.handle(Event::Start).persisted();
    let _turn = replica.handle(Event::Expired(View::new(1))).persisted();
    let first = proposal(1, Justify::Genesis);
    let _first = receive(&mut replica, Message::Proposal(first));
    let later = ranked(1, second(), Justify::Genesis, b"later");
    let held = receive(&mut replica, Message::Proposal(later.clone()));
    assert!(votes_in(&held).is_empty(), "outranked: {held:?}");
    let twin = ranked(1, Rank::TOP, Justify::Genesis, b"twin");
    let freed = receive(&mut replica, Message::Proposal(twin.clone()));
    assert_eq!(
        votes_in(&freed),
        [
            (View::new(1), Stage::Notarize(Rank::TOP), twin.block().id()),
            (View::new(1), Stage::Notarize(second()), later.block().id()),
        ],
        "the twin, and the next rank's block it held back"
    );
}

#[test]
fn a_top_proposer_that_shared_for_another_block_proposes_nothing() {
    let mut replica = core(top(1));
    let _start = replica.handle(Event::Start).persisted();
    let _turn = replica.handle(Event::Expired(View::new(1))).persisted();
    let later = ranked(1, second(), Justify::Genesis, b"later");
    let shared = receive(&mut replica, Message::Proposal(later));
    assert_eq!(
        votes_in(&shared).len(),
        1,
        "its fast vote went to the next rank"
    );
    let late = replica
        .handle(Event::Submitted(b"late".to_vec()))
        .persisted();
    assert!(
        super::proposal_in(&late).is_none(),
        "a proposal would be its second fast vote: {late:?}"
    );
}

/// The members but `node`, in order.
fn others(node: NodeId) -> Vec<NodeId> {
    (1..=4)
        .map(NodeId::new)
        .filter(|other| *other != node)
        .collect()
}

#[test]
fn a_top_proposal_may_unlock_a_later_ranks_notarization() {
    let proposer = top(1);
    let [a, b, c] = others(proposer)[..] else {
        panic!("three others");
    };
    let mut replica = core(a);
    let _start = replica.handle(Event::Start).persisted();
    // `a` cast its fast vote for one top block, which its proposal backs
    // too; the notarization of the block of the second rank carries the
    // fast votes of `b` and `c`.
    let one = ranked(1, Rank::TOP, Justify::Genesis, b"one");
    let voted = receive(&mut replica, Message::Proposal(one));
    assert_eq!(votes_in(&voted).len(), 1, "its fast vote");
    let later = ranked(1, second(), Justify::Genesis, b"later");
    let _held = receive(&mut replica, Message::Proposal(later.clone()));
    let notarized = notarized_by(
        (1, second()),
        later.block().id(),
        &BTreeSet::from([a, b, c]),
        &BTreeSet::from([b, c]),
    );
    let _locked = receive(&mut replica, Message::Certificate(notarized));
    assert_eq!(
        replica.view(),
        View::new(1),
        "locked: without the top block, two fast votes"
    );
    assert_eq!(replica.locked.len(), 1, "held");
    // The top proposer equivocates: its other block's proposal is its
    // fast vote, and without either top block three remain. The share
    // `a` gives that block is no fast vote of its own.
    let two = ranked(1, Rank::TOP, Justify::Genesis, b"two");
    let _two = receive(&mut replica, Message::Proposal(two));
    assert_eq!(replica.view(), View::new(2), "unlocked");
}

#[test]
fn a_rank_that_proposed_twice_gets_no_share_once_its_turn_comes() {
    let mut replica = core(bystander());
    let _start = replica.handle(Event::Start).persisted();
    for command in [b"one", b"two"] {
        let later = ranked(1, second(), Justify::Genesis, command);
        let early = receive(&mut replica, Message::Proposal(later));
        assert!(votes_in(&early).is_empty(), "not its turn");
    }
    let turn = replica.handle(Event::Expired(View::new(1))).persisted();
    assert!(votes_in(&turn).is_empty(), "it equivocated: {turn:?}");
}

#[test]
fn a_held_notarization_is_kept_for_the_view_after_its_own() {
    let proposer = top(1);
    let [a, b, c] = others(proposer)[..] else {
        panic!("three others");
    };
    let mut replica = core(a);
    let _start = replica.handle(Event::Start).persisted();
    let later = ranked(1, second(), Justify::Genesis, b"later");
    let _held = receive(&mut replica, Message::Proposal(later.clone()));
    let locked = notarized_by(
        (1, second()),
        later.block().id(),
        &BTreeSet::from([a, b, c]),
        &BTreeSet::from([a, b]),
    );
    let _locked = receive(&mut replica, Message::Certificate(locked));
    let first = proposal(1, Justify::Genesis);
    let _first = receive(&mut replica, Message::Proposal(first.clone()));
    let one = notarization(1, Rank::TOP, first.block().id());
    let _on = receive(&mut replica, Message::Certificate(one.clone()));
    assert_eq!(replica.view(), View::new(2), "on the top block");
    assert_eq!(
        replica.locked.keys().copied().collect::<Vec<_>>(),
        [(View::new(1), later.block().id())],
        "a fast vote may still unlock it"
    );
    let next = proposal(2, Justify::Certified(one));
    let _next = receive(&mut replica, Message::Proposal(next.clone()));
    let two = notarization(2, Rank::TOP, next.block().id());
    let _again = receive(&mut replica, Message::Certificate(two));
    assert_eq!(replica.view(), View::new(3), "on again");
    assert!(replica.locked.is_empty(), "let go two views on");
}

#[test]
fn a_fast_vote_alone_may_unlock_a_held_notarization() {
    let proposer = top(1);
    let [a, b, c] = others(proposer)[..] else {
        panic!("three others");
    };
    let mut replica = core(a);
    let _start = replica.handle(Event::Start).persisted();
    let later = ranked(1, second(), Justify::Genesis, b"later");
    let _held = receive(&mut replica, Message::Proposal(later.clone()));
    let locked = notarized_by(
        (1, second()),
        later.block().id(),
        &BTreeSet::from([a, b, c]),
        &BTreeSet::from([b, c]),
    );
    let _locked = receive(&mut replica, Message::Certificate(locked));
    assert_eq!(replica.view(), View::new(1), "two fast votes");
    let fast = Vote::sign(
        &key(proposer.get()),
        DOMAIN,
        proposer,
        (View::new(1), Stage::Notarize(second()), Mark::Fast),
        later.block().id(),
    );
    let _fast = receive(&mut replica, Message::Vote(fast));
    assert_eq!(replica.view(), View::new(2), "a third");
}

#[test]
fn a_replica_that_hears_a_proposer_seal_two_blocks_of_a_view_holds_the_proof() {
    let mut replica = core(bystander());
    let _start = replica.handle(Event::Start).persisted();
    let first = proposal(1, Justify::Genesis);
    let _first = receive(&mut replica, Message::Proposal(first));
    assert!(proofs(&replica).is_empty(), "one block is no proof");
    let twin = ranked(1, Rank::TOP, Justify::Genesis, b"twin");
    let _twin = receive(&mut replica, Message::Proposal(twin.clone()));
    let held = proofs(&replica);
    let [proof] = &held[..] else {
        panic!("one proof: {held:?}");
    };
    assert_eq!(
        (proof.view(), proof.proposer()),
        (View::new(1), top(1)),
        "of the top proposer in view 1"
    );
    let committee = crate::fixture::committee();
    assert_eq!(
        proof.verify(&committee, &replica.known, DOMAIN),
        Ok(()),
        "that verifies"
    );
    let _again = receive(&mut replica, Message::Proposal(twin));
    assert_eq!(proofs(&replica).len(), 1, "held once");
}

/// The proofs of equivocation `replica` holds to propose.
fn proofs(replica: &crate::core::Core) -> Vec<Equivocation> {
    replica
        .exposures
        .iter()
        .filter_map(|command| match Order::decode(command) {
            Ok(Order::Equivocate(proof)) => Some(proof),
            _ => None,
        })
        .collect()
}

#[test]
fn a_block_carries_the_proofs_held_but_they_make_no_proposal_alone() {
    let proposer = top(2);
    assert_ne!(proposer, top(1), "the tests' committee");
    let mut replica = core(proposer);
    let _start = replica.handle(Event::Start).persisted();
    let first = proposal(1, Justify::Genesis);
    let _first = receive(&mut replica, Message::Proposal(first.clone()));
    let twin = ranked(1, Rank::TOP, Justify::Genesis, b"twin");
    let _twin = receive(&mut replica, Message::Proposal(twin));
    let one = notarization(1, Rank::TOP, first.block().id());
    let entered = receive(&mut replica, Message::Certificate(one));
    assert_eq!(replica.view(), View::new(2), "on the top block");
    assert!(
        super::proposal_in(&entered).is_none(),
        "a proof alone: {entered:?}"
    );
    let submitted = replica
        .handle(Event::Submitted(b"cmd".to_vec()))
        .persisted();
    let made = super::proposal_in(&submitted).expect("a proposal");
    let held = proofs(&replica);
    let [proof] = &held[..] else {
        panic!("one proof: {held:?}");
    };
    assert_eq!(
        made.block().commands(),
        [b"cmd".to_vec(), Order::Equivocate(proof.clone()).encode()],
        "the command, then the proof"
    );
}
