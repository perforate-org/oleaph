//! A replica ranks a view by the turns of the chain a proposal extends.

use oleaph_consensus::NodeId;

use super::{core, notarization, ranked, receive, second, slow, top, vote};
use crate::chain::block::{Block, Proposal};
use crate::chain::vote::{BlockId, Certificate, Justify, Stage};
use crate::core::Message;
use crate::core::{Core, Event};
use crate::fixture::committee;
use crate::rejection::Rejection;
use crate::view::{Rank, View};

/// The view the replica enters, eleven: its ranking looks at views 1 and
/// 2.
const NOW: u64 = 11;

/// The proposer whose turn in view 2 the second rank took.
fn silent() -> NodeId {
    top(2)
}

/// A finalization of `block` in `view`, by the first three members.
fn finalized(view: u64, block: BlockId) -> Message {
    let signatures = (1..=3)
        .map(NodeId::new)
        .map(|signer| {
            let share = vote(signer, (view, Stage::Finalize), block);
            (signer, share.ballot().clone())
        })
        .collect();
    Message::Certificate(Certificate::new(
        (View::new(view), Stage::Finalize),
        block,
        signatures,
    ))
}

/// A replica other than the silent proposer, in view [`NOW`] once the
/// views before are notarized and none finalized, the second rank having
/// made view 2's block; it misses the proposal of view `missing`, if
/// any. It returns the replica, the notarization it entered on, and the
/// blocks of the views before by view.
fn entered(missing: Option<u64>) -> (Core, Justify, Vec<Block>) {
    let node = (1..=4)
        .map(NodeId::new)
        .find(|node| *node != silent())
        .unwrap();
    // Holding no command, it proposes none of the blocks.
    let mut replica = core(node);
    let _start = replica.handle(Event::Start).persisted();
    let mut justify = Justify::Genesis;
    let mut blocks = Vec::new();
    for view in 1..NOW {
        let rank = if view == 2 { second() } else { Rank::TOP };
        let made = ranked(view, rank, justify, b"command");
        let id = made.block().id();
        // Notarized, and not finalized fast.
        let certificate = if rank == Rank::TOP {
            slow(&made)
        } else {
            notarization(view, rank, id)
        };
        if missing != Some(view) {
            assert_eq!(
                receive(&mut replica, Message::Proposal(made.clone())).rejected(),
                None,
                "view {view}"
            );
        }
        blocks.push(made.block().clone());
        justify = Justify::Certified(certificate);
    }
    let Justify::Certified(entered) = justify.clone() else {
        panic!("a notarization");
    };
    let _entered = receive(&mut replica, Message::Certificate(entered));
    if missing.is_none() {
        assert_eq!(replica.view(), View::new(NOW), "moved on");
    }
    (replica, justify, blocks)
}

/// The proposal of `rank` in [`NOW`] by its proposer in `ranking`.
fn proposal_by(proposer: NodeId, rank: Rank, justify: Justify) -> Proposal {
    let block = Block::new(
        (View::new(NOW), rank),
        justify,
        crate::view::Time::ZERO,
        vec![b"late".to_vec()],
    );
    Proposal::sign(
        &crate::fixture::key(proposer.get()),
        crate::fixture::DOMAIN,
        proposer,
        block,
    )
}

#[test]
fn a_view_is_ranked_by_the_turns_of_its_chain_before_they_are_decided() {
    let (mut replica, justify, blocks) = entered(None);
    let ranking = replica.ranking();
    assert_eq!(ranking.of(silent()), None, "it missed its turn in view 2");
    assert_ne!(
        ranking,
        committee().ranking(View::new(NOW)),
        "not as the committee alone draws it"
    );
    // The silent proposer's rank as nothing decided would draw it is not
    // its.
    let rank = committee().ranking(View::new(NOW)).of(silent()).unwrap();
    let outdated = proposal_by(silent(), rank, justify.clone());
    assert_eq!(
        receive(&mut replica, Message::Proposal(outdated)).rejected(),
        Some(Rejection::NotLeader(silent(), View::new(NOW))),
    );
    let top = ranking.top().unwrap();
    let held = proposal_by(top, Rank::TOP, justify);
    assert_eq!(
        receive(&mut replica, Message::Proposal(held.clone())).rejected(),
        None
    );
    // Deciding the chain ranks the view alike: it keeps what it holds.
    let last = blocks.last().unwrap().id();
    let _decided = receive(&mut replica, finalized(NOW - 1, last));
    assert_eq!(replica.committed(), last, "decided");
    assert_eq!(replica.ranking(), ranking, "ranked alike");
    assert!(replica.blocks.contains_key(&held.block().id()), "kept");
}

#[test]
fn a_replica_that_lacks_a_block_of_the_chain_fetches_it_before_it_ranks() {
    let (mut replica, justify, blocks) = entered(Some(NOW - 1));
    let top = committee().ranking(View::new(NOW)).top().unwrap();
    let proposal = proposal_by(top, Rank::TOP, justify);
    let effects = receive(&mut replica, Message::Proposal(proposal));
    assert_eq!(
        effects.rejected(),
        Some(Rejection::Unranked(View::new(NOW)))
    );
    let parent = blocks.last().unwrap().clone();
    assert!(replica.wanted.contains(&parent.id()), "fetches it");
    assert!(
        replica.view() < View::new(NOW),
        "the notarization waits for it"
    );
    let _delivered = receive(&mut replica, Message::Deliver(parent));
    assert_eq!(replica.view(), View::new(NOW), "moved on once it holds it");
}
