//! The rules of one replica, one event at a time.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use oleaph_consensus::NodeId;
use oleaph_crypto::merkle::Digest;

use super::{Annals, Config, Core, DRIFT, Event, Following, Wait};
use super::{Forge, Forged, Recipe};
use crate::attest::Attestation;
use crate::block::{Block, Order, Proposal};
use crate::checkpoint::{
    Boundary, Checkpoint, CheckpointCertificate, Height, Part, Share, StateRoot, Succession,
};
use crate::committee::{ChangeCertificate, Domain};
use crate::core::{Effects, Safety, To};
use crate::core::{Record, Recovered};
use crate::fixture::{
    DOMAIN, certify_in, change_to, committee, key, ranking, succession_in, succession_to,
};
use crate::message::Message;
use crate::rejection::Rejection;
use crate::view::{Epoch, Rank, Time, View};
use crate::vote::{Backing, BlockId, Certificate, Justify, Mark, Stage, Vote};
use crate::vote::{Ballot, Introductions};

mod ranking;
mod restart;
/// The second rank.
fn second() -> Rank {
    Rank::TOP.next().unwrap()
}

/// The proposer of `rank` in `view`.
fn at(view: u64, rank: Rank) -> NodeId {
    committee().ranking(View::new(view)).at(rank).unwrap()
}

/// The top-ranked proposer of `view`.
fn top(view: u64) -> NodeId {
    at(view, Rank::TOP)
}

/// A member that is the top-ranked proposer of none of `views`.
fn follower(views: &[u64]) -> NodeId {
    (1..=4)
        .map(NodeId::new)
        .find(|node| views.iter().all(|view| top(*view) != *node))
        .unwrap()
}

fn config(node: NodeId) -> Config {
    Config::new(node, key(node.get()), committee(), DOMAIN)
}

fn core(node: NodeId) -> Core {
    Core::new(config(node))
}

/// A replica holding a command, so that it proposes when its turn comes.
fn holding(node: NodeId) -> Core {
    let mut core = core(node);
    let _held = core
        .handle(Event::Submitted(b"command".to_vec()))
        .persisted();
    core
}

fn started(node: NodeId) -> Core {
    let mut core = holding(node);
    let _start = core.handle(Event::Start).persisted();
    core
}

/// The proposal of `rank` in `view` on `justify`, holding `command`.
fn ranked(view: u64, rank: Rank, justify: Justify, command: &[u8]) -> Proposal {
    let proposer = at(view, rank);
    let block = Block::new(
        (View::new(view), rank),
        justify,
        Time::ZERO,
        vec![command.to_vec()],
    );
    Proposal::sign(&key(proposer.get()), DOMAIN, proposer, block)
}

/// The top-ranked proposal of `view` on `justify`.
fn proposal(view: u64, justify: Justify) -> Proposal {
    ranked(view, Rank::TOP, justify, b"command")
}

/// A vote of `stage` for `block` in `view`, by `node`: a notarization
/// share is its voter's fast vote.
fn vote(node: NodeId, (view, stage): (u64, Stage), block: BlockId) -> Vote {
    Vote::sign(
        &key(node.get()),
        DOMAIN,
        node,
        (View::new(view), stage, Mark::Fast),
        block,
    )
}

/// A notarization of `block`, of `rank` in `view`, by nodes 1 to 3, their
/// fast votes: enough to unlock the block, and to finalize it if of the
/// top rank.
fn notarization(view: u64, rank: Rank, block: BlockId) -> Certificate {
    let signers: BTreeSet<NodeId> = (1..=3).map(NodeId::new).collect();
    notarized_by((view, rank), block, &signers, &signers)
}

/// A notarization of `proposal`'s block, of the top rank, by its proposer
/// and two fast votes, with its proposer's seal backing it: enough to
/// unlock the block, not to finalize it.
fn slow(proposal: &Proposal) -> Certificate {
    let (block, proposer) = (proposal.block(), proposal.proposer());
    let fast: BTreeSet<NodeId> = (1..=4)
        .map(NodeId::new)
        .filter(|signer| *signer != proposer)
        .take(2)
        .collect();
    let mut signers = fast.clone();
    let _proposer = signers.insert(proposer);
    notarized_by(
        (block.view().get(), block.rank()),
        block.id(),
        &signers,
        &fast,
    )
    .backed(vec![Backing::Top(block.id(), proposal.seal().clone())])
}

/// The notarization of `block`, of `rank` in `view`, by `signers`, of
/// whom `fast` cast their fast votes.
fn notarized_by(
    (view, rank): (u64, Rank),
    block: BlockId,
    signers: &BTreeSet<NodeId>,
    fast: &BTreeSet<NodeId>,
) -> Certificate {
    let stage = Stage::Notarize(rank);
    let signatures = signers
        .iter()
        .map(|node| {
            let mark = if fast.contains(node) {
                Mark::Fast
            } else {
                Mark::Plain
            };
            let share = Vote::sign(
                &key(node.get()),
                DOMAIN,
                *node,
                (View::new(view), stage, mark),
                block,
            );
            (*node, share.ballot().clone())
        })
        .collect();
    Certificate::new((View::new(view), stage), block, signatures).marked(fast.clone())
}

/// A notarization of `block` in `view`, signed by nodes 1 to 3.
fn certify(view: u64, block: BlockId) -> Justify {
    Justify::Certified(notarization(view, Rank::TOP, block))
}

/// The votes of `stage` for `block` in `view` of two members other than
/// `node`: with its own, a quorum.
fn two_votes(node: NodeId, (view, stage): (u64, Stage), block: BlockId) -> Vec<Message> {
    voters(node)
        .into_iter()
        .map(|other| Message::Vote(vote(other, (view, stage), block)))
        .collect()
}

/// The two members but `node` the shares of [`two_votes`] come from.
fn voters(node: NodeId) -> [NodeId; 2] {
    let mut others = (1..=4).map(NodeId::new).filter(|other| *other != node);
    let first = others.next().unwrap_or(node);
    [first, others.next().unwrap_or(node)]
}

fn receive(core: &mut Core, message: Message) -> Effects {
    let from = top(1);
    core.handle(Event::Received { from, message }).persisted()
}

/// The proposal `effects` send, if any.
fn proposal_in(effects: &Effects) -> Option<Proposal> {
    effects.messages().iter().find_map(|outgoing| {
        let Message::Proposal(proposal) = outgoing.message() else {
            return None;
        };
        Some(proposal.clone())
    })
}

/// The votes `effects` send, by stage and block.
fn votes_in(effects: &Effects) -> Vec<(View, Stage, BlockId)> {
    effects
        .messages()
        .iter()
        .filter_map(|outgoing| {
            let Message::Vote(vote) = outgoing.message() else {
                return None;
            };
            assert_eq!(outgoing.to(), To::Others, "to every replica");
            Some((vote.view(), vote.stage(), vote.block()))
        })
        .collect()
}

/// The timer `effects` arm, as what it waits for.
fn waits(effects: &Effects) -> Option<(View, Wait)> {
    effects.timer().map(|timer| (timer.view(), timer.wait()))
}

/// Lets every rank's turn in `core`'s view pass, then the view stall
/// once: what it does as it stalls.
fn stall(core: &mut Core) -> Effects {
    for _ in 0..8 {
        let view = core.view();
        let effects = core.handle(Event::Expired(view)).persisted();
        if matches!(waits(&effects), Some((_, Wait::Stall(_)))) {
            return core.handle(Event::Expired(view)).persisted();
        }
    }
    panic!("never stalls");
}

#[test]
fn the_top_proposer_proposes_on_start() {
    let mut first = holding(top(1));
    let step = first.handle(Event::Start);
    let safety = step.safety().cloned().unwrap();
    assert_eq!(safety.view(), View::new(1), "in the first view");
    assert_eq!(
        safety.proposed(),
        View::new(1),
        "proposed, before it sends it"
    );
    let effects = step.persisted();
    let proposal = proposal_in(&effects).unwrap();
    assert_eq!(
        safety.noted(),
        &BTreeSet::from([(Rank::TOP, proposal.block().id())]),
        "and notarizes its own block"
    );
    assert_eq!(first.view(), View::new(1), "in the first view");
    assert_eq!(
        waits(&effects),
        Some((View::new(1), Wait::Rank)),
        "the next rank's turn"
    );
    assert_eq!(effects.messages()[0].to(), To::Others, "to everyone");
    assert_eq!(proposal.block().justify(), &Justify::Genesis, "on genesis");
    assert_eq!(proposal.block().rank(), Rank::TOP, "of the top rank");
    assert_eq!(proposal.proposer(), top(1), "signed by its proposer");
    assert!(
        proposal
            .verify(&committee(), &Introductions::default(), DOMAIN, |view| Ok(
                ranking(view)
            ))
            .is_ok(),
        "valid"
    );
    assert_eq!(
        votes_in(&effects),
        [(
            View::new(1),
            Stage::Notarize(Rank::TOP),
            proposal.block().id()
        )],
        "its share"
    );
    assert_eq!(first.node(), top(1), "node");
}

#[test]
fn others_wait_on_start() {
    let mut other = core(follower(&[1]));
    let step = other.handle(Event::Start);
    assert_eq!(
        step.safety().map(Safety::view),
        Some(View::new(1)),
        "in the first view"
    );
    let effects = step.persisted();
    assert!(effects.messages().is_empty(), "nothing to say");
    assert_eq!(waits(&effects), Some((View::new(1), Wait::Rank)), "timer");
    let _again = other.handle(Event::Start).persisted();
    assert_eq!(other.view(), View::new(1), "starts once");
}

#[test]
fn a_replica_notarizes_once_a_rank() {
    let node = follower(&[1]);
    let mut replica = core(node);
    let _start = replica.handle(Event::Start).persisted();
    let proposal = proposal(1, Justify::Genesis);
    let id = proposal.block().id();
    let step = replica.handle(Event::Received {
        from: top(1),
        message: Message::Proposal(proposal.clone()),
    });
    let safety = step.safety().cloned().unwrap();
    assert_eq!(safety.noted(), &BTreeSet::from([(Rank::TOP, id)]), "noted");
    let effects = step.persisted();
    let [outgoing] = effects.messages() else {
        panic!("one share: {effects:?}");
    };
    let Message::Vote(vote) = outgoing.message() else {
        panic!("not a vote");
    };
    assert_eq!(outgoing.to(), To::Others, "to everyone");
    assert_eq!(
        (vote.view(), vote.stage(), vote.block(), vote.voter()),
        (View::new(1), Stage::Notarize(Rank::TOP), id, node),
        "its share"
    );
    assert!(
        vote.verify(&committee(), &Introductions::default(), DOMAIN)
            .is_ok(),
        "signed"
    );
    let again = receive(&mut replica, Message::Proposal(proposal));
    assert!(again.messages().is_empty(), "no second share");
    assert_eq!(vote.mark(), Mark::Fast, "its first share is its fast vote");
    // Another block of the same rank: its proposer equivocated. Of the
    // top rank, it shares for that one too, with its identity key, and
    // not fast.
    let twin = ranked(1, Rank::TOP, Justify::Genesis, b"twin");
    let twin_id = twin.block().id();
    let twice = receive(&mut replica, Message::Proposal(twin.clone()));
    assert_eq!(twice.rejected(), None, "every block of the top rank");
    let shares: Vec<&Vote> = twice
        .messages()
        .iter()
        .filter_map(|sent| {
            if let Message::Vote(share) = sent.message() {
                Some(share)
            } else {
                None
            }
        })
        .collect();
    let [share] = shares.as_slice() else {
        panic!("one share: {shares:?}");
    };
    assert_eq!(share.block(), twin_id, "for the twin");
    assert_eq!(share.mark(), Mark::Plain, "not fast");
    assert!(
        matches!(share.ballot(), Ballot::Identity(_)),
        "no leaf of its own"
    );
    let thrice = receive(&mut replica, Message::Proposal(twin));
    assert_eq!(
        thrice.rejected(),
        Some(Rejection::Voted(View::new(1), Rank::TOP)),
        "once a block"
    );
}

#[test]
fn a_replica_notarizes_one_block_of_a_later_rank() {
    let node = follower(&[1]);
    let mut replica = started(node);
    let _turns = replica.handle(Event::Expired(View::new(1))).persisted();
    let one = ranked(1, second(), Justify::Genesis, b"one");
    let noted = receive(&mut replica, Message::Proposal(one));
    assert!(!votes_in(&noted).is_empty(), "shares for the first");
    let twin = ranked(1, second(), Justify::Genesis, b"twin");
    assert_eq!(
        receive(&mut replica, Message::Proposal(twin)).rejected(),
        Some(Rejection::Voted(View::new(1), second())),
        "once a rank after the top"
    );
}

#[test]
fn proposals_need_their_ranks_signature_and_the_view_before() {
    let mut replica = started(follower(&[1]));
    let block = Block::untimed(View::new(1), Justify::Genesis, Vec::new());
    let impostor = follower(&[1]);
    let not_ranked = Proposal::sign(&key(impostor.get()), DOMAIN, impostor, block.clone());
    let effects = receive(&mut replica, Message::Proposal(not_ranked));
    assert_eq!(
        effects.rejected(),
        Some(Rejection::NotLeader(impostor, View::new(1))),
        "not the top rank's proposer"
    );
    let forged = Proposal::sign(&key(impostor.get()), DOMAIN, top(1), block);
    let second = receive(&mut replica, Message::Proposal(forged));
    assert_eq!(
        second.rejected(),
        Some(Rejection::Forged(top(1))),
        "not its key"
    );
    let short = Justify::Certified(Certificate::new(
        (View::new(1), Stage::Notarize(Rank::TOP)),
        BlockId::new([5; 32]),
        BTreeMap::new(),
    ));
    let third = receive(&mut replica, Message::Proposal(proposal(2, short)));
    assert_eq!(
        third.rejected(),
        Some(Rejection::Short { have: 0, need: 3 }),
        "no quorum"
    );
    let gap = receive(
        &mut replica,
        Message::Proposal(proposal(3, certify(1, BlockId::new([5; 32])))),
    );
    assert_eq!(
        gap.rejected(),
        Some(Rejection::Unjustified(View::new(3))),
        "not on the view before"
    );
    let finalized = Justify::Certified(Certificate::new(
        (View::new(1), Stage::Finalize),
        BlockId::new([5; 32]),
        BTreeMap::new(),
    ));
    let wrong = receive(&mut replica, Message::Proposal(proposal(2, finalized)));
    assert_eq!(
        wrong.rejected(),
        Some(Rejection::Unjustified(View::new(1))),
        "not a notarization"
    );
    assert_eq!(replica.view(), View::new(1), "still in the first view");
}

#[test]
fn strangers_sign_nothing() {
    let mut replica = started(follower(&[1]));
    let stranger = NodeId::new(9);
    let stage = (1, Stage::Notarize(Rank::TOP));
    let share = Vote::sign(
        &key(9),
        DOMAIN,
        stranger,
        (View::new(stage.0), stage.1, Mark::Plain),
        BlockId::GENESIS,
    );
    let effects = receive(&mut replica, Message::Vote(share));
    assert_eq!(
        effects.rejected(),
        Some(Rejection::Stranger(stranger)),
        "stranger"
    );
}

#[test]
fn a_quorum_of_fast_votes_notarizes_and_finalizes_a_top_block() {
    let node = follower(&[1, 2]);
    let mut replica = started(node);
    let first = proposal(1, Justify::Genesis);
    let id = first.block().id();
    let _noted = receive(&mut replica, Message::Proposal(first));
    let notarize = (1, Stage::Notarize(Rank::TOP));
    let [one, two] = two_votes(node, notarize, id).try_into().unwrap();
    let counted = receive(&mut replica, one);
    assert_eq!(counted.rejected(), None, "a member's share");
    assert_eq!(replica.view(), View::new(1), "two of three");
    let step = replica.handle(Event::Received {
        from: top(1),
        message: two,
    });
    assert_eq!(
        step.safety().map(Safety::view),
        Some(View::new(2)),
        "the next view is durable before it finalizes"
    );
    let effects = step.persisted();
    assert_eq!(replica.view(), View::new(2), "moved on");
    assert_eq!(
        waits(&effects),
        Some((View::new(2), Wait::Rank)),
        "the next view's turns"
    );
    assert!(
        !votes_in(&effects).contains(&(View::new(1), Stage::Finalize, id)),
        "a decided view needs no finalization: {effects:?}"
    );
    let decided: Vec<BlockId> = effects.decided().iter().map(Block::id).collect();
    assert_eq!(decided, [id], "the fast path: three fast votes of four");
    assert_eq!(replica.committed(), id, "committed");
    let second = proposal(2, certify(1, id));
    let _second = receive(&mut replica, Message::Proposal(second.clone()));
    for share in two_votes(node, (1, Stage::Finalize), id) {
        let finalizing = receive(&mut replica, share);
        assert!(finalizing.decided().is_empty(), "decided already");
        assert_eq!(waits(&finalizing), None, "a decided view's shares");
    }
    // Its view stalls: it sends again its share of the view it is in,
    // and no more the finalization of the view it decided.
    let stalled = stall(&mut replica);
    let again = votes_in(&stalled);
    assert!(
        again.contains(&(
            View::new(2),
            Stage::Notarize(Rank::TOP),
            second.block().id()
        )),
        "{again:?}"
    );
    assert!(
        again.iter().all(|(view, _, _)| *view == View::new(2)),
        "{again:?}"
    );
    let late = receive(
        &mut replica,
        Message::Vote(vote(NodeId::new(1), notarize, id)),
    );
    assert_eq!(late.rejected(), None, "a late share is no fault");
    assert!(late.messages().is_empty(), "and changes nothing");
}

#[test]
fn a_notarization_alone_moves_a_replica_on() {
    let node = follower(&[1, 2]);
    let mut replica = started(node);
    let first = proposal(1, Justify::Genesis);
    let Justify::Certified(certificate) = certify(1, first.block().id()) else {
        panic!("a notarization");
    };
    let effects = receive(&mut replica, Message::Certificate(certificate.clone()));
    assert_eq!(effects.rejected(), None, "valid");
    assert_eq!(replica.view(), View::new(2), "moved on");
    assert!(
        effects
            .messages()
            .iter()
            .any(|out| out.message() == &Message::Fetch(first.block().id())),
        "asks for the block"
    );
    assert_eq!(
        votes_in(&effects),
        [(View::new(1), Stage::Finalize, first.block().id())],
        "it noted no other block of the view it leaves"
    );
    // A stalled view shows the notarization it entered on.
    let stalled = stall(&mut replica);
    assert!(
        stalled
            .messages()
            .iter()
            .any(|out| out.message() == &Message::Certificate(certificate.clone())),
        "{stalled:?}"
    );
    let unsigned = Certificate::new(
        (View::new(2), Stage::Notarize(Rank::TOP)),
        BlockId::new([5; 32]),
        BTreeMap::new(),
    );
    assert_eq!(
        receive(&mut replica, Message::Certificate(unsigned)).rejected(),
        Some(Rejection::Short { have: 0, need: 3 }),
        "a quorum signs it"
    );
}

#[test]
fn a_later_rank_waits_its_turn_and_gives_way_to_lower_ones() {
    let node = (1..=4)
        .map(NodeId::new)
        .find(|node| ![Rank::TOP, second()].map(|rank| at(1, rank)).contains(node))
        .unwrap();
    let mut replica = core(node);
    let _start = replica.handle(Event::Start).persisted();
    let later = ranked(1, second(), Justify::Genesis, b"later");
    let early = receive(&mut replica, Message::Proposal(later.clone()));
    assert_eq!(early.rejected(), None, "kept for its turn");
    assert!(votes_in(&early).is_empty(), "not yet");
    let turn = replica.handle(Event::Expired(View::new(1))).persisted();
    assert_eq!(
        votes_in(&turn),
        [(View::new(1), Stage::Notarize(second()), later.block().id())],
        "its turn came"
    );
    // The top rank's block comes late: still preferred.
    let first = proposal(1, Justify::Genesis);
    let lower = receive(&mut replica, Message::Proposal(first.clone()));
    assert_eq!(
        votes_in(&lower),
        [(View::new(1), Stage::Notarize(Rank::TOP), first.block().id())],
        "a lower rank"
    );
    // A higher rank, once its turn comes, is outranked.
    let third = second().next().unwrap();
    let _turn = replica.handle(Event::Expired(View::new(1))).persisted();
    let higher = ranked(1, third, Justify::Genesis, b"higher");
    let effects = receive(&mut replica, Message::Proposal(higher));
    assert_eq!(
        effects.rejected(),
        Some(Rejection::Outranked(View::new(1), third)),
        "outranked"
    );
    // It notarized two blocks: it finalizes neither.
    let left = {
        let mut last = Effects::default();
        for share in two_votes(node, (1, Stage::Notarize(Rank::TOP)), first.block().id()) {
            last = receive(&mut replica, share);
        }
        last
    };
    assert_eq!(replica.view(), View::new(2), "moved on");
    assert!(votes_in(&left).is_empty(), "no finalization: {left:?}");
}

#[test]
fn a_rank_that_proposed_twice_gives_way_to_the_next() {
    let node = follower(&[1]);
    let mut replica = core(node);
    let _start = replica.handle(Event::Start).persisted();
    let one = ranked(1, Rank::TOP, Justify::Genesis, b"one");
    let other = ranked(1, Rank::TOP, Justify::Genesis, b"other");
    let _noted = receive(&mut replica, Message::Proposal(one));
    let _twice = receive(&mut replica, Message::Proposal(other));
    let next = ranked(1, second(), Justify::Genesis, b"next");
    let _kept = receive(&mut replica, Message::Proposal(next.clone()));
    let turn = replica.handle(Event::Expired(View::new(1))).persisted();
    assert_eq!(
        votes_in(&turn),
        [(View::new(1), Stage::Notarize(second()), next.block().id())],
        "the top rank does not outrank it"
    );
}

#[test]
fn a_proposer_dates_its_block_by_its_clock_which_never_runs_back() {
    let mut first = holding(top(1));
    first.tick(Time::new(7));
    first.tick(Time::new(3));
    let effects = first.handle(Event::Start).persisted();
    let proposal = proposal_in(&effects).unwrap();
    assert_eq!(proposal.block().time(), Time::new(7), "the later time");
}

#[test]
fn a_replica_notarizes_no_block_dated_past_its_clock_and_drift() {
    let node = follower(&[1]);
    let now = Time::new(1_000);
    let dated = |time: Time| {
        let proposer = top(1);
        let block = Block::new(
            (View::new(1), Rank::TOP),
            Justify::Genesis,
            time,
            vec![b"command".to_vec()],
        );
        Message::Proposal(Proposal::sign(
            &key(proposer.get()),
            DOMAIN,
            proposer,
            block,
        ))
    };
    let early = now.after(DRIFT).after(std::time::Duration::from_nanos(1));
    let mut ahead = core(node);
    let _start = ahead.handle(Event::Start).persisted();
    ahead.tick(now);
    let refused = receive(&mut ahead, dated(early));
    assert_eq!(
        refused.rejected(),
        Some(Rejection::Early(early, now)),
        "too far ahead"
    );
    assert!(refused.messages().is_empty(), "no share");
    let mut replica = core(node);
    let _started = replica.handle(Event::Start).persisted();
    replica.tick(now);
    let effects = receive(&mut replica, dated(now.after(DRIFT)));
    assert_eq!(effects.rejected(), None, "just in time");
    assert_eq!(votes_in(&effects).len(), 1, "a share");
}

#[test]
fn proposals_for_other_views_get_no_share() {
    let node = follower(&[1, 2]);
    let mut replica = started(node);
    let first = proposal(1, Justify::Genesis);
    let Justify::Certified(certificate) = certify(1, BlockId::new([4; 32])) else {
        panic!("a notarization");
    };
    let _moved = receive(&mut replica, Message::Certificate(certificate));
    let effects = receive(&mut replica, Message::Proposal(first));
    assert_eq!(
        effects.rejected(),
        Some(Rejection::OtherView(View::new(1), View::new(2))),
        "behind"
    );
}

#[test]
fn an_expired_timer_moves_its_view_through_the_ranks_then_stalls() {
    let node = top(1);
    let mut replica = holding(node);
    let proposed = proposal_in(&replica.handle(Event::Start).persisted());
    assert!(proposed.is_some(), "proposes");
    let other = replica.handle(Event::Expired(View::new(4)));
    assert!(other.safety().is_none(), "another view's timer");
    let other = other.persisted();
    assert!(other.messages().is_empty(), "says nothing");
    assert!(other.timer().is_none(), "arms nothing");
    let mut expire = || {
        let effects = replica.handle(Event::Expired(View::new(1))).persisted();
        let wait = waits(&effects).map(|(_, wait)| wait);
        (wait, effects)
    };
    let turns: Vec<_> = (1..4).map(|_| expire().0).collect();
    assert_eq!(
        turns,
        [Some(Wait::Rank), Some(Wait::Rank), Some(Wait::Stall(0))],
        "a turn for each of the four ranks"
    );
    let (wait, stalled) = expire();
    assert_eq!(wait, Some(Wait::Rank), "the ranks take their turns again");
    assert!(
        matches!(
            votes_in(&stalled).as_slice(),
            [(_, Stage::Notarize(Rank::TOP), _)]
        ),
        "sends its share again: {stalled:?}"
    );
    assert_eq!(
        proposal_in(&stalled),
        proposed,
        "and the proposal it notarized, its own"
    );
    let again: Vec<_> = (1..4).map(|_| expire().0).collect();
    assert_eq!(
        again,
        [Some(Wait::Rank), Some(Wait::Rank), Some(Wait::Stall(1))],
        "then waits longer"
    );
}

#[test]
fn commands_that_rouse_an_idle_view_start_its_turns_again_from_the_top() {
    // The second rank of view 1, idle: every rank's turn passed.
    let node = at(1, second());
    let mut replica = core(node);
    let _start = replica.handle(Event::Start).persisted();
    for _ in 0..3 {
        let _turn = replica.handle(Event::Expired(View::new(1))).persisted();
    }
    assert_eq!(
        replica.turn,
        Rank::new(3).unwrap(),
        "every rank's turn passed"
    );
    let roused = replica
        .handle(Event::Submitted(b"late".to_vec()))
        .persisted();
    assert_eq!(replica.turn, Rank::TOP, "the turns start again");
    assert_eq!(waits(&roused), Some((View::new(1), Wait::Rank)));
    assert_eq!(proposal_in(&roused), None, "the top proposes first");
    let turn = replica.handle(Event::Expired(View::new(1))).persisted();
    assert!(proposal_in(&turn).is_some(), "then its own turn comes");
    // Holding a block of its view, it is not idle: more commands keep the
    // turn where it is.
    let more = replica
        .handle(Event::Submitted(b"more".to_vec()))
        .persisted();
    assert_eq!(replica.turn, second(), "kept");
    assert!(more.timer().is_none(), "no timer armed anew");
}

#[test]
fn commands_rouse_no_view_that_holds_a_block() {
    let mut replica = core(at(1, second()));
    let _start = replica.handle(Event::Start).persisted();
    let _turn = replica.handle(Event::Expired(View::new(1))).persisted();
    let _top = receive(
        &mut replica,
        Message::Proposal(proposal(1, Justify::Genesis)),
    );
    let more = replica
        .handle(Event::Submitted(b"more".to_vec()))
        .persisted();
    assert_eq!(replica.turn, second(), "kept");
    assert!(more.timer().is_none(), "no timer armed anew");
}

#[test]
fn the_top_proposer_of_an_idle_view_proposes_commands_at_once() {
    let node = top(1);
    let mut replica = core(node);
    let _start = replica.handle(Event::Start).persisted();
    for _ in 0..2 {
        let _turn = replica.handle(Event::Expired(View::new(1))).persisted();
    }
    let rank = Rank::new(2).unwrap();
    assert_eq!(replica.turn, rank, "turns passed");
    let roused = replica
        .handle(Event::Submitted(b"late".to_vec()))
        .persisted();
    assert!(proposal_in(&roused).is_some(), "it proposes");
    assert_eq!(replica.turn, rank, "with the turns left where they were");
}

#[test]
fn a_stalled_view_proposes_an_empty_block_to_finalize_those_before() {
    let node = top(2);
    let mut replica = core(node);
    let _start = replica.handle(Event::Start).persisted();
    // A block of the second rank: notarized, but not finalized fast.
    let first = ranked(1, second(), Justify::Genesis, b"command");
    let _held = receive(&mut replica, Message::Proposal(first.clone()));
    // Its rank's turn comes.
    let _noted = replica.handle(Event::Expired(View::new(1))).persisted();
    let certificate = notarization(1, second(), first.block().id());
    let entered = receive(&mut replica, Message::Certificate(certificate));
    assert_eq!(replica.view(), View::new(2), "moved on");
    assert!(proposal_in(&entered).is_none(), "nothing to propose");
    let stalled = stall(&mut replica);
    let empty = proposal_in(&stalled).expect("an empty block");
    assert!(empty.block().commands().is_empty(), "empty");
    assert_eq!(
        empty.block().parent(),
        first.block().id(),
        "after the first"
    );
    assert!(
        votes_in(&stalled).contains(&(View::new(1), Stage::Finalize, first.block().id())),
        "and its finalization share again: {stalled:?}"
    );
    assert!(
        votes_in(&stalled).contains(&(View::new(1), Stage::Notarize(second()), first.block().id())),
        "and its notarization share, should no replica hold the certificate"
    );
}

#[test]
fn blocks_are_delivered_only_to_who_asked() {
    let node = follower(&[1]);
    let mut replica = started(node);
    let block = Block::untimed(View::new(1), Justify::Genesis, Vec::new());
    let effects = receive(&mut replica, Message::Deliver(block));
    assert_eq!(effects.rejected(), Some(Rejection::Unwanted), "unasked");
    let first = proposal(1, Justify::Genesis);
    let _vote = receive(&mut replica, Message::Proposal(first.clone()));
    let asked = receive(&mut replica, Message::Fetch(first.block().id()));
    assert_eq!(
        asked.messages()[0].message(),
        &Message::Deliver(first.block().clone()),
        "delivered"
    );
    assert_eq!(asked.messages()[0].to(), To::One(top(1)), "to who asked");
    let unknown = receive(&mut replica, Message::Fetch(BlockId::new([3; 32])));
    assert!(unknown.messages().is_empty(), "nothing to deliver");
}

/// The certificate that shares of `checkpoint` from nodes 1 to 3 make, as
/// a replica that counted them took it.
fn certified(checkpoint: Checkpoint) -> CheckpointCertificate {
    let mut replica = started(NodeId::new(4));
    let mut certificate = None;
    for node in 1..=3 {
        let share = Share::sign(&key(node), DOMAIN, NodeId::new(node), checkpoint);
        let effects = receive(&mut replica, Message::Checkpoint(share));
        certificate = certificate.or_else(|| effects.certified().cloned());
    }
    certificate.unwrap()
}

#[test]
fn a_block_let_go_is_answered_with_the_checkpoint_after_it() {
    let checkpoint = Checkpoint::new(
        Height::new(5),
        BlockId::new([5; 32]),
        View::new(5),
        StateRoot::new([1; 32]),
    );
    let certificate = certified(checkpoint);
    let asker = top(1);
    let mut replica = started(follower(&[1]));
    let before = receive(&mut replica, Message::Fetch(BlockId::new([3; 32])));
    assert!(before.messages().is_empty(), "nothing certified yet");
    let taken = receive(&mut replica, Message::Certified(certificate.clone()));
    assert_eq!(taken.certified(), Some(&certificate), "taken");
    let again = receive(&mut replica, Message::Certified(certificate.clone()));
    assert_eq!(again.certified(), None, "once");
    let kept = receive(&mut replica, Message::Fetch(BlockId::new([3; 32])));
    assert!(kept.messages().is_empty(), "the blocks before it are kept");
    let _records = replica.compact(&certificate);
    let answer = receive(&mut replica, Message::Fetch(BlockId::new([3; 32])));
    assert_eq!(
        answer.messages()[0].message(),
        &Message::Certified(certificate),
        "the checkpoint"
    );
    assert_eq!(answer.messages()[0].to(), To::One(asker), "to who asked");
    let forged = CheckpointCertificate::new(checkpoint, BTreeMap::new());
    assert!(
        receive(&mut replica, Message::Certified(forged))
            .rejected()
            .is_some(),
        "needs a quorum"
    );
    let parts = [
        Message::Want(Height::new(5), Part::Manifest),
        Message::Chunk(Height::new(5), 0, Vec::new()),
    ];
    for part in parts {
        assert_eq!(
            receive(&mut replica, part).rejected(),
            Some(Rejection::Unwanted),
            "the replica's to handle"
        );
    }
}

/// A network that delivers every message, in the order sent.
#[derive(Default)]
struct Lossless {
    queue: VecDeque<(NodeId, NodeId, Message)>,
    decided: BTreeMap<NodeId, Vec<Block>>,
}

impl Lossless {
    fn take(&mut self, from: NodeId, effects: &Effects, nodes: &[NodeId]) {
        self.decided
            .entry(from)
            .or_default()
            .extend(effects.decided().iter().cloned());
        for outgoing in effects.messages() {
            let message = outgoing.message();
            let targets: Vec<NodeId> = match outgoing.to() {
                To::Others => nodes.iter().copied().filter(|to| *to != from).collect(),
                To::One(to) => vec![to],
            };
            self.queue
                .extend(targets.into_iter().map(|to| (from, to, message.clone())));
        }
    }
}

/// Runs `cores`, each with a command of its own, for `rounds` messages.
fn run(cores: &mut BTreeMap<NodeId, Core>, rounds: usize) -> BTreeMap<NodeId, Vec<Block>> {
    let mut network = Lossless::default();
    let nodes: Vec<NodeId> = cores.keys().copied().collect();
    for (node, core) in cores.iter_mut() {
        let submitted = core
            .handle(Event::Submitted(format!("from {node}").into_bytes()))
            .persisted();
        network.take(*node, &submitted, &nodes);
        let started = core.handle(Event::Start).persisted();
        network.take(*node, &started, &nodes);
    }
    for _ in 0..rounds {
        let Some((from, to, message)) = network.queue.pop_front() else {
            break;
        };
        let received = cores
            .get_mut(&to)
            .unwrap()
            .handle(Event::Received { from, message })
            .persisted();
        assert_eq!(received.rejected(), None, "honest messages");
        network.take(to, &received, &nodes);
    }
    network.decided
}

#[test]
fn a_chain_of_views_is_decided_once_a_quorum_finalizes_its_last_block() {
    let mut cores: BTreeMap<NodeId, Core> = (1..=4)
        .map(|node| (NodeId::new(node), core(NodeId::new(node))))
        .collect();
    let decided = run(&mut cores, 400);
    let first = &decided[&NodeId::new(1)];
    assert!(!first.is_empty(), "decides");
    assert_eq!(first[0].view(), View::new(1), "the first block first");
    for blocks in decided.values() {
        assert_eq!(blocks, first, "the same blocks");
        for pair in blocks.windows(2) {
            assert_eq!(pair[1].parent(), pair[0].id(), "a chain");
            assert_eq!(
                pair[0].view().next(),
                Some(pair[1].view()),
                "of views in a row"
            );
        }
        assert!(
            blocks.iter().all(|block| !block.commands().is_empty()),
            "and no empty block"
        );
    }
    let commands: Vec<&Vec<u8>> = first.iter().flat_map(Block::commands).collect();
    for node in 1..=4 {
        let from = format!("from {}", NodeId::new(node)).into_bytes();
        assert_eq!(
            commands.iter().filter(|command| ***command == from).count(),
            1,
            "{node}'s command once"
        );
    }
    let last = first.last().unwrap();
    for core in cores.values() {
        assert_eq!(core.committed(), last.id(), "the last decided");
        assert_eq!(core.view().get(), last.view().get() + 1, "idle after it");
    }
}

#[test]
fn an_idle_proposer_proposes_nothing_and_stays_in_its_view() {
    let mut first = core(top(1));
    let effects = first.handle(Event::Start).persisted();
    assert_eq!(first.view(), View::new(1), "in the first view");
    assert!(proposal_in(&effects).is_none(), "nothing to decide");

    // A command forwarded to it is proposed at once.
    let command = b"forwarded".to_vec();
    let forwarded = receive(&mut first, Message::Forward(vec![command.clone()]));
    let proposed = proposal_in(&forwarded).unwrap();
    assert_eq!(proposed.block().commands(), [command], "proposes it");
}

/// Where `effects` forward commands, and which.
fn forwards(effects: &Effects) -> Vec<(To, Vec<Vec<u8>>)> {
    effects
        .messages()
        .iter()
        .filter_map(|outgoing| {
            let Message::Forward(commands) = outgoing.message() else {
                return None;
            };
            Some((outgoing.to(), commands.clone()))
        })
        .collect()
}

#[test]
fn a_command_goes_to_the_proposers_of_the_view() {
    let node = follower(&[1]);
    let mut replica = core(node);
    let _start = replica.handle(Event::Start).persisted();
    let command = b"submitted".to_vec();
    let effects = replica
        .handle(Event::Submitted(command.clone()))
        .persisted();
    let expected: Vec<(To, Vec<Vec<u8>>)> = committee()
        .ranking(View::new(1))
        .proposers()
        .filter(|(_, proposer)| *proposer != node)
        .map(|(_, proposer)| (To::One(proposer), vec![command.clone()]))
        .collect();
    assert_eq!(forwards(&effects), expected, "to each other proposer");

    // Forwarded commands go no further.
    let other = b"other".to_vec();
    let kept = receive(&mut replica, Message::Forward(vec![other]));
    assert!(kept.messages().is_empty(), "kept for later");
}

#[test]
fn a_proposer_that_proposed_hands_later_commands_on() {
    let node = top(1);
    let mut first = started(node);
    let late = b"late".to_vec();
    let effects = first.handle(Event::Submitted(late.clone())).persisted();
    assert!(proposal_in(&effects).is_none(), "proposes once a view");
    let forwarded = forwards(&effects);
    assert_eq!(forwarded.len(), 3, "to the other proposers: {forwarded:?}");
    for (to, commands) in forwarded {
        assert_ne!(to, To::One(node), "not itself");
        // Its own block is not notarized yet: its commands go along too.
        assert!(commands.contains(&late), "the command: {commands:?}");
    }
}

#[test]
fn more_than_f_attestations_certify_a_state_and_stalls_renew_them() {
    let root = Digest::new([6; 32]);
    let state = (Height::new(3), root);
    let mut ours = started(NodeId::new(1));
    ours.tick(Time::new(10));
    let stated = ours.handle(Event::Stated(state.0, state.1)).persisted();
    let [sent] = stated.messages() else {
        panic!("one attestation: {:?}", stated.messages());
    };
    assert_eq!(sent.to(), To::Others, "to the others");
    let Message::Attestation(own) = sent.message() else {
        panic!("an attestation: {:?}", sent.message());
    };
    assert_eq!(own.verify(&committee(), DOMAIN), Ok(()), "signed");
    assert_eq!(own.time(), Time::new(10), "by its clock");
    assert!(stated.attested().is_none(), "one alone is not enough");

    let forged = Attestation::sign(&key(3), DOMAIN, NodeId::new(2), state, Time::new(11));
    let refused = receive(&mut ours, Message::Attestation(forged));
    assert_eq!(
        refused.rejected(),
        Some(Rejection::Forged(NodeId::new(2))),
        "forged"
    );
    let other = Attestation::sign(
        &key(2),
        DOMAIN,
        NodeId::new(2),
        (state.0, Digest::new([7; 32])),
        Time::new(11),
    );
    assert!(
        receive(&mut ours, Message::Attestation(other))
            .attested()
            .is_none(),
        "another root"
    );

    let second = Attestation::sign(&key(3), DOMAIN, NodeId::new(3), state, Time::new(12));
    let attested = receive(&mut ours, Message::Attestation(second));
    let certificate = attested.attested().expect("two alike");
    assert_eq!(certificate.verify(&committee(), DOMAIN), Ok(()), "valid");
    assert_eq!(certificate.root(), root, "our root");
    assert_eq!(certificate.time(), Time::new(10), "as fresh as ours");

    // A view that stalls attests again, fresher.
    ours.tick(Time::new(50));
    let expired = stall(&mut ours);
    let renewed = expired.messages().iter().find_map(|outgoing| {
        if let Message::Attestation(attestation) = outgoing.message() {
            Some(attestation.clone())
        } else {
            None
        }
    });
    assert_eq!(
        renewed.map(|attestation| attestation.time()),
        Some(Time::new(50)),
        "renewed"
    );
    let fresher = expired.attested().expect("freshened");
    assert_eq!(fresher.time(), Time::new(12), "now as fresh as the other's");
}

#[test]
fn a_quorum_of_shares_certifies_a_checkpoint() {
    let checkpoint = Checkpoint::new(
        Height::new(1000),
        BlockId::new([5; 32]),
        View::new(900),
        StateRoot::new([6; 32]),
    );
    let mut ours = core(NodeId::new(1));
    let reached = ours.handle(Event::Reached(checkpoint)).persisted();
    let [sent] = reached.messages() else {
        panic!("one share: {:?}", reached.messages());
    };
    assert_eq!(sent.to(), To::Others, "to the others");
    let Message::Checkpoint(share) = sent.message() else {
        panic!("a share: {:?}", sent.message());
    };
    assert_eq!(share.verify(&committee(), DOMAIN), Ok(()), "signed");
    assert!(reached.certified().is_none(), "one of three");

    // A share signed with another's key counts for nothing.
    let forged = Share::sign(&key(3), DOMAIN, NodeId::new(2), checkpoint);
    let refused = receive(&mut ours, Message::Checkpoint(forged));
    assert_eq!(
        refused.rejected(),
        Some(Rejection::Forged(NodeId::new(2))),
        "forged"
    );

    let second = Share::sign(&key(2), DOMAIN, NodeId::new(2), checkpoint);
    assert!(
        receive(&mut ours, Message::Checkpoint(second))
            .certified()
            .is_none(),
        "two"
    );
    let third = Share::sign(&key(3), DOMAIN, NodeId::new(3), checkpoint);
    let certified = receive(&mut ours, Message::Checkpoint(third));
    let certificate = certified.certified().unwrap();
    assert_eq!(certificate.checkpoint(), &checkpoint, "certified");
    assert_eq!(
        certificate.verify(&committee(), DOMAIN),
        Ok(()),
        "by a quorum"
    );
}

/// Four replicas, each with a command of its own, that run until the
/// committee decided the change node 2 submitted, which ends the epoch.
/// Node 1 submitted a change for an epoch that does not follow. Returns the
/// replicas, the blocks node 1 decided and the change.
fn end_epoch() -> (BTreeMap<NodeId, Core>, Vec<Block>, ChangeCertificate) {
    let ends = change_to(1, &[1, 2, 3]);
    let (cores, decided) = run_with(|node, _| match node.get() {
        // For an epoch that does not follow: it changes nothing.
        1 => Order::Change(change_to(2, &[1, 2, 3])).encode(),
        2 => Order::Change(ends.clone()).encode(),
        _ => format!("from {node}").into_bytes(),
    });
    (cores, decided, ends)
}

/// The replicas of the tests' committee, each of which `command` gave a
/// command to submit, once they ran until each decided alike, and the
/// blocks they decided.
fn run_with(command: impl Fn(NodeId, &Core) -> Vec<u8>) -> (BTreeMap<NodeId, Core>, Vec<Block>) {
    let nodes: Vec<NodeId> = (1..=4).map(NodeId::new).collect();
    let mut cores: BTreeMap<NodeId, Core> = nodes.iter().map(|node| (*node, core(*node))).collect();
    let mut network = Lossless::default();
    for (node, core) in &mut cores {
        let command = command(*node, core);
        let submitted = core.handle(Event::Submitted(command)).persisted();
        network.take(*node, &submitted, &nodes);
        let started = core.handle(Event::Start).persisted();
        network.take(*node, &started, &nodes);
    }
    // The timeouts of those that decided the change show the others the
    // certificate that decides it.
    for _ in 0..20 {
        // Bounded: replicas that never stop proposing fail the test, not
        // hang it.
        for _ in 0..10_000 {
            let Some((from, to, message)) = network.queue.pop_front() else {
                break;
            };
            let core = cores.get_mut(&to).unwrap();
            let received = core.handle(Event::Received { from, message }).persisted();
            network.take(to, &received, &nodes);
        }
        for (node, core) in &mut cores {
            let expired = core.handle(Event::Expired(core.view())).persisted();
            network.take(*node, &expired, &nodes);
        }
    }
    let decided = network.decided.remove(&NodeId::new(1)).unwrap();
    for (node, blocks) in &network.decided {
        assert_eq!(blocks, &decided, "{node}: the same blocks");
    }
    (cores, decided)
}

#[test]
fn a_quorum_that_endorses_through_the_blocks_ends_the_epoch() {
    let ends = change_to(1, &[1, 2, 3]);
    let other = change_to(1, &[1, 2, 4]);
    let (cores, decided) = run_with(|node, core| {
        // Node 4 endorses another change, which no quorum endorses.
        let change = if node.get() == 4 { &other } else { &ends }.change();
        Order::Endorse(change.clone(), core.endorse(change).unwrap()).encode()
    });
    for (node, core) in &cores {
        assert_eq!(
            core.ending(),
            Some(&ends),
            "{node}: the change a quorum endorsed"
        );
    }
    let last = decided.last().unwrap();
    assert!(
        last.commands().contains(&Order::Change(ends).encode()),
        "the last block holds the change, with the quorum's signatures"
    );
}

#[test]
fn members_endorse_only_the_change_that_ends_their_epoch() {
    let change = change_to(1, &[1, 2, 3]).change().clone();
    let endorsements: Vec<_> = (1..=3)
        .map(|node| core(NodeId::new(node)).endorse(&change).unwrap())
        .collect();
    assert_eq!(
        endorsements
            .iter()
            .map(|e| e.signer().get())
            .collect::<Vec<_>>(),
        [1, 2, 3],
        "each its own"
    );
    let certificate = ChangeCertificate::new(change.clone(), endorsements);
    assert_eq!(
        certificate,
        change_to(1, &[1, 2, 3]),
        "as the fixture signs"
    );
    assert_eq!(
        core(NodeId::new(4)).admits(&certificate),
        Ok(()),
        "admitted"
    );

    let later = change_to(2, &[1, 2, 3]).change().clone();
    assert_eq!(
        core(NodeId::new(1)).endorse(&later),
        Err(Rejection::OtherEpoch(Epoch::new(2), Epoch::FIRST)),
        "a later epoch"
    );
    let stranger = NodeId::new(9);
    let outside = Core::new(Config::new(stranger, key(9), committee(), DOMAIN));
    assert_eq!(
        outside.endorse(&change),
        Err(Rejection::Stranger(stranger)),
        "not a member"
    );
    let (cores, _, ends) = end_epoch();
    for core in cores.values() {
        assert_eq!(
            core.endorse(ends.change()),
            Err(Rejection::Ended(Epoch::FIRST)),
            "decided already"
        );
    }
}

#[test]
fn a_change_the_committee_admits_ends_the_epoch_at_its_block() {
    let (mut cores, first, ends) = end_epoch();
    let last = first.last().unwrap();
    assert!(
        last.commands()
            .contains(&Order::Change(ends.clone()).encode()),
        "the last decided block holds the change"
    );
    for (node, core) in &mut cores {
        assert_eq!(core.ending(), Some(&ends), "{node}: ended");
        let late = core.handle(Event::Submitted(b"late".to_vec())).persisted();
        assert!(late.messages().is_empty(), "{node}: proposes no more");
    }

    // The committee certifies the checkpoint at that block, and the next
    // epoch starts afresh.
    let at = |block| {
        let checkpoint =
            Checkpoint::new(Height::new(7), block, last.view(), StateRoot::new([6; 32]))
                .ending(DOMAIN.next(&ends));
        certified(checkpoint)
    };

    let core = cores.get_mut(&NodeId::new(3)).unwrap();
    // Its share of the state at the end says where the epoch ends, and
    // the domain of the next.
    let shared = |sharer: &mut Core, block| {
        let checkpoint =
            Checkpoint::new(Height::new(7), block, last.view(), StateRoot::new([6; 32]));
        let reached = sharer.handle(Event::Reached(checkpoint)).persisted();
        reached.messages().iter().find_map(|outgoing| {
            if let Message::Checkpoint(share) = outgoing.message() {
                Some(share.checkpoint().boundary())
            } else {
                None
            }
        })
    };
    assert_eq!(
        shared(core, last.id()),
        Some(Boundary::Ends(DOMAIN.next(&ends))),
        "the end"
    );
    assert_eq!(
        shared(core, BlockId::new([9; 32])),
        Some(Boundary::Within),
        "not at the end"
    );
    assert_eq!(
        core.succeed(&at(BlockId::new([9; 32]))),
        None,
        "another block"
    );
    let records = core.succeed(&at(last.id())).unwrap();
    assert!(
        matches!(records.as_slice(), [Record::Checkpoint(_), Record::Epoch(succession), ..] if *succession.change() == ends),
        "the state first, then the epoch: {records:?}"
    );
    assert_eq!(core.epoch(), Epoch::new(1), "the next epoch");
    assert_eq!(core.ending(), None, "under way");
    assert_eq!(core.committed(), BlockId::GENESIS, "from genesis");
    assert!(core.committee().key(NodeId::new(4)).is_none(), "without 4");
    let started = core.handle(Event::Start).persisted();
    assert_eq!(core.view(), View::new(1), "in the first view");
    let late = b"late".to_vec();
    let handed_on = started
        .messages()
        .iter()
        .any(|outgoing| match outgoing.message() {
            Message::Proposal(proposal) => proposal.block().commands().contains(&late),
            Message::Forward(commands) => commands.contains(&late),
            Message::Vote(_)
            | Message::Fetch(_)
            | Message::Deliver(_)
            | Message::Certificate(_)
            | Message::Checkpoint(_)
            | Message::Certified(_)
            | Message::Want(..)
            | Message::Manifest(..)
            | Message::Chunk(..)
            | Message::Handoff(..)
            | Message::Attestation(_) => false,
        });
    assert!(handed_on, "the command it held goes on: {started:?}");
    let Some(Record::Epoch(succession)) = records.get(1) else {
        panic!("{records:?}");
    };
    assert_eq!(
        succession.domain(),
        DOMAIN.next(&ends),
        "a domain of its own"
    );
}

#[test]
fn a_replica_restarted_at_the_end_of_its_epoch_takes_the_state_there_again() {
    let (_cores, first, ends) = end_epoch();
    let last = first.last().unwrap();
    // Restarted, a replica knows the epoch ended.
    let mut recovered = Recovered::default();
    for block in &first {
        recovered.note(Record::Block(block.clone()));
    }
    recovered.note(Record::Committed(last.id(), last.view()));
    let restarted = Core::recover(config(NodeId::new(4)), recovered.clone());
    assert_eq!(restarted.ending(), Some(&ends), "ended after a restart");

    // Restarted, it takes the state at the end again, and moves on if the
    // journal holds that checkpoint certified already.
    // An older checkpoint, of a block before the change.
    let older = (BlockId::new([9; 32]), View::GENESIS);
    for ((block, view), moves_on) in [((last.id(), last.view()), true), (older, false)] {
        let checkpoint = Checkpoint::new(Height::new(1), block, view, StateRoot::new([6; 32]));
        let mut kept = recovered.clone();
        kept.note(Record::Checkpoint(certified(checkpoint)));
        let mut again = Core::recover(config(NodeId::new(4)), kept);
        let started = again.handle(Event::Start).persisted();
        assert_eq!(started.ended(), Some(last.id()), "the state at the end");
        assert_eq!(
            started.certified().is_some(),
            moves_on,
            "certified at {block}"
        );
    }
}

#[test]
fn a_restarted_replica_draws_the_proposers_it_drew() {
    // Decided: view 1, then view 2 of the second rank, whose top missed
    // its turn.
    let first = Block::untimed(View::new(1), Justify::Genesis, vec![b"a".to_vec()]);
    let second = Block::new(
        (View::new(2), second()),
        certify(1, first.id()),
        Time::ZERO,
        vec![b"b".to_vec()],
    );
    let mut recovered = Recovered::default();
    for block in [&first, &second] {
        recovered.note(Record::Block(block.clone()));
    }
    recovered.note(Record::Committed(second.id(), second.view()));
    let mut expected = Annals::default();
    expected.record(&committee(), DOMAIN, Epoch::FIRST, &first);
    expected.record(&committee(), DOMAIN, Epoch::FIRST, &second);
    assert_ne!(expected, Annals::default(), "turns on record");
    let restarted = Core::recover(config(NodeId::new(1)), recovered);
    assert_eq!(restarted.annals, expected, "the turns it decided");
    let silent = top(2);
    assert!(
        (11..=2 + crate::LAG + crate::SPAN).all(|view| restarted
            .annals
            .ranking(&committee(), View::new(view))
            .of(silent)
            .is_none()),
        "the proposer that missed is drawn no more"
    );

    // Restarted at the end of its epoch, it draws afresh.
    let (_cores, chain, _ends) = end_epoch();
    let last = chain.last().unwrap();
    let mut ended = Recovered::default();
    for block in &chain {
        ended.note(Record::Block(block.clone()));
    }
    ended.note(Record::Committed(last.id(), last.view()));
    let at_the_end = Core::recover(config(NodeId::new(4)), ended);
    assert_eq!(at_the_end.annals, Annals::default(), "afresh");
}

#[test]
fn a_replica_follows_only_successions_its_committees_made() {
    let mut behind = core(NodeId::new(4));
    let first = succession_to(1, &[1, 2, 3], BlockId::new([1; 32]));
    let second = succession_in(first.domain(), 2, &[1, 2, 3], BlockId::new([2; 32]));
    assert_eq!(behind.follow(&[], None), Ok(None), "nothing to follow");
    assert_eq!(
        behind.follow(std::slice::from_ref(&second), None),
        Err(Rejection::OtherEpoch(Epoch::new(2), Epoch::FIRST)),
        "an epoch after the next"
    );
    let unsigned = succession_in(Domain::new([4; 32]), 1, &[1, 2, 3], BlockId::new([1; 32]));
    assert_eq!(
        behind.follow(&[unsigned, second.clone()], None),
        Err(Rejection::Forged(NodeId::new(1))),
        "a change its committee did not make"
    );
    assert_eq!(behind.epoch(), Epoch::FIRST, "nothing taken on");

    // Two epochs on: it starts the first, and ends that one at the
    // second's change, to take the state the second starts from.
    let end = behind.follow(&[first.clone(), second.clone()], None);
    assert_eq!(
        end,
        Ok(Some(Following::End(second.end().clone()))),
        "the state to take"
    );
    assert_eq!(behind.epoch(), Epoch::new(1), "the epoch between");
    assert_eq!(behind.ending(), Some(second.change()), "ended");
    assert_eq!(behind.follow(&[first], None), Ok(None), "none newer");
}

#[test]
fn a_replica_takes_the_newest_state_of_the_epoch_it_follows_to() {
    let first = succession_to(1, &[1, 2, 3], BlockId::new([1; 32]));
    let at = |height: u64| {
        Checkpoint::new(
            Height::new(height),
            BlockId::new([5; 32]),
            View::new(4),
            StateRoot::new([7; 32]),
        )
    };
    let newest = certify_in(first.domain(), at(2));
    // Signed in the epoch before, or no newer than the end: the end it is.
    for (stale, why) in [
        (certified(at(2)), "another epoch's"),
        (certify_in(first.domain(), at(1)), "no newer than the end"),
    ] {
        let mut behind = core(NodeId::new(4));
        assert_eq!(
            behind.follow(std::slice::from_ref(&first), Some(&stale)),
            Ok(Some(Following::End(first.end().clone()))),
            "{why}"
        );
    }
    let mut behind = core(NodeId::new(4));
    assert_eq!(
        behind.follow(std::slice::from_ref(&first), Some(&newest)),
        Ok(Some(Following::Past(
            Box::new(first.clone()),
            newest.clone()
        ))),
        "the newer state"
    );
    assert_eq!(behind.epoch(), Epoch::FIRST, "not yet in the next epoch");

    // Once it holds that state, it starts the epoch there.
    let records = behind.leap(first.clone(), &newest, Annals::default());
    assert_eq!(behind.epoch(), Epoch::new(1), "in the next epoch");
    assert_eq!(behind.ending(), None, "deciding again");
    assert_eq!(behind.committee(), first.change().committee());
    assert_eq!(
        records.first(),
        Some(&Record::Epoch(first)),
        "the epoch on record"
    );
    assert_eq!(
        records.last(),
        Some(&Record::Checkpoint(newest.clone())),
        "and the state it starts from"
    );
    let mut recovered = Recovered::default();
    for record in records {
        recovered.note(record);
    }
    assert_eq!(recovered.checkpoint(), Some(&newest), "after a restart");
}

#[test]
fn a_replica_answers_a_handoff_from_one_further_behind() {
    let first = succession_to(1, &[1, 2, 3], BlockId::new([1; 32]));
    let mut recovered = Recovered::default();
    recovered.note(Record::Epoch(first.clone()));
    let mut ahead = Core::recover(config(NodeId::new(1)), recovered);
    let _started = ahead.handle(Event::Start).persisted();
    let handoff = |eras: Vec<Succession>| Event::Received {
        from: NodeId::new(4),
        message: Message::Handoff(eras, None),
    };
    let answers = |core: &mut Core, event| {
        core.handle(event)
            .persisted()
            .messages()
            .iter()
            .filter(|outgoing| {
                matches!(outgoing.message(), Message::Handoff(eras, _) if eras.len() == 1)
            })
            .count()
    };
    assert_eq!(answers(&mut ahead, handoff(vec![first])), 0, "level");
    assert_eq!(answers(&mut ahead, handoff(Vec::new())), 1, "behind");
    assert_eq!(answers(&mut ahead, handoff(Vec::new())), 0, "once a stall");
}

#[test]
fn a_replica_shows_one_that_missed_an_epoch_how_it_ended_once_a_stall() {
    let first = succession_to(1, &[1, 2, 3], BlockId::new([1; 32]));
    let mut recovered = Recovered::default();
    recovered.note(Record::Epoch(first));
    let mut ahead = Core::recover(config(NodeId::new(1)), recovered);
    let _started = ahead.handle(Event::Start).persisted();
    // A share signed in the epoch before, by a member and by one the
    // next committee left out.
    let share = |node: u64| {
        Message::Vote(vote(
            NodeId::new(node),
            (3, Stage::Notarize(Rank::TOP)),
            BlockId::GENESIS,
        ))
    };
    let stale = |node: u64| Event::Received {
        from: NodeId::new(node),
        message: share(node),
    };
    let handed = |core: &mut Core, event| {
        let step = core.handle(event).persisted();
        step.messages()
            .iter()
            .filter(|outgoing| matches!(outgoing.message(), Message::Handoff(chain, _) if chain.len() == 1))
            .count()
    };
    assert_eq!(handed(&mut ahead, stale(2)), 1, "a member");
    assert_eq!(handed(&mut ahead, stale(2)), 0, "once a stall");
    assert_eq!(handed(&mut ahead, stale(4)), 1, "one left out");
    let _stalled = stall(&mut ahead);
    assert_eq!(
        handed(&mut ahead, stale(2)),
        1,
        "again once its view stalls"
    );
    let forwarded = Event::Received {
        from: NodeId::new(3),
        message: share(2),
    };
    assert_eq!(handed(&mut ahead, forwarded), 0, "not its sender's");

    let mut charter = started(NodeId::new(1));
    assert_eq!(
        handed(&mut charter, stale(2)),
        0,
        "no epoch ended, nothing to show"
    );
}

#[test]
fn a_restarted_replica_offers_the_change_its_blocks_endorse() {
    let ends = change_to(1, &[1, 2, 3]);
    let endorse = |node: u64| {
        let endorsement = core(NodeId::new(node)).endorse(ends.change()).unwrap();
        Order::Endorse(ends.change().clone(), endorsement).encode()
    };
    let first = Block::untimed(View::new(1), Justify::Genesis, vec![endorse(1), endorse(2)]);
    let second = Block::untimed(View::new(2), certify(1, first.id()), vec![endorse(3)]);
    let offered = Order::Change(ends).encode();
    let mut recovered = Recovered::default();
    for block in [&first, &second] {
        recovered.note(Record::Block(block.clone()));
    }
    recovered.note(Record::Committed(first.id(), first.view()));
    let short = Core::recover(config(NodeId::new(4)), recovered.clone());
    assert!(!short.pending.contains(&offered), "two endorse it");
    recovered.note(Record::Committed(second.id(), second.view()));
    let restarted = Core::recover(config(NodeId::new(4)), recovered);
    assert_eq!(restarted.pending, vec![offered], "three do");
}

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
    let introduction = crate::vote::Introduction::sign(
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
fn a_later_rank_proposes_on_its_turn_unless_a_lower_one_did() {
    let node = at(1, second());
    let mut replica = holding(node);
    let start = replica.handle(Event::Start).persisted();
    assert!(proposal_in(&start).is_none(), "not its turn yet");
    let turn = replica.handle(Event::Expired(View::new(1))).persisted();
    let proposed = proposal_in(&turn).expect("its turn");
    assert_eq!(proposed.block().rank(), second(), "of its rank");

    let mut outranked = holding(node);
    let _start = outranked.handle(Event::Start).persisted();
    let _held = receive(
        &mut outranked,
        Message::Proposal(proposal(1, Justify::Genesis)),
    );
    let late = outranked.handle(Event::Expired(View::new(1))).persisted();
    assert!(proposal_in(&late).is_none(), "a lower rank proposed");
}

#[test]
fn a_restarted_replica_learns_again_what_it_entered_its_view_on() {
    let node = top(2);
    let first = proposal(1, Justify::Genesis);
    let mut recovered = Recovered::default();
    recovered.note(Record::Safety(Safety::new(
        View::new(2),
        BTreeSet::new(),
        View::GENESIS,
    )));
    let mut replica = Core::recover(config(node), recovered);
    let _held = replica.handle(Event::Submitted(b"command".to_vec()));
    let start = replica.handle(Event::Start).persisted();
    assert_eq!(replica.view(), View::new(2), "back in its view");
    assert!(proposal_in(&start).is_none(), "nothing to propose on");
    let Justify::Certified(certificate) = certify(1, first.block().id()) else {
        panic!("a notarization");
    };
    let learned = receive(&mut replica, Message::Certificate(certificate));
    let proposed = proposal_in(&learned).expect("proposes on it");
    assert_eq!(
        proposed.block().parent(),
        first.block().id(),
        "{proposed:?}"
    );
    assert!(
        votes_in(&learned)
            .iter()
            .all(|(_, stage, _)| *stage != Stage::Finalize),
        "left no view"
    );
}

#[test]
fn a_replica_whose_epoch_ended_finalizes_nothing() {
    let node = follower(&[1]);
    let mut replica = started(node);
    let first = proposal(1, Justify::Genesis);
    let _noted = receive(&mut replica, Message::Proposal(first.clone()));
    replica.ending = Some(change_to(1, &[1, 2, 3]));
    let Justify::Certified(certificate) = certify(1, first.block().id()) else {
        panic!("a notarization");
    };
    let left = receive(&mut replica, Message::Certificate(certificate));
    assert!(votes_in(&left).is_empty(), "{left:?}");
}
