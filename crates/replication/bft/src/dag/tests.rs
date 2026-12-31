//! The scenarios of `specs/dag/dag.qnt` that the decisions rest on, with
//! four members of which one is faulty: `f = 1` and `p = 1`, so three
//! votes are a quorum and commit on the fast path.

use std::collections::{BTreeMap, BTreeSet};

use oleaph_codec::Reader;
use oleaph_consensus::{NodeId, Tolerance};

use super::{
    Base, BlockId, Cited, Claim, Dag, Decider, Decision, Depth, Header, Ledger, Proposer, Quota,
    Refusal, Rota, Round, Scores, Shelf, Slot, Subdag, Turns,
};
use crate::checkpoint::Height;
use crate::fixture::DOMAIN;
use crate::view::{Epoch, Rank, Time};

/// The blocks that carry commands, and when each was made: the others
/// carry none, and say no time.
#[derive(Default)]
pub(super) struct Loads(BTreeMap<BlockId, Time>);

impl Shelf for Loads {
    fn laden(&self, block: BlockId) -> bool {
        self.0.contains_key(&block)
    }

    fn made_at(&self, block: BlockId) -> Option<Time> {
        self.0.get(&block).copied()
    }
}

/// No block carries commands.
pub(super) const BARE: Loads = Loads(BTreeMap::new());

/// The name of the block of member `author` in `round`: its `version`th,
/// for a member that makes two.
pub(super) fn id(author: u64, round: u64, version: u8) -> BlockId {
    let mut hash = [0; 32];
    hash[0] = u8::try_from(author).unwrap();
    hash[1] = u8::try_from(round).unwrap();
    hash[2] = version;
    BlockId::new(hash)
}

/// The block `block` as another refers to it: its name says its author
/// and round.
pub(super) fn cited(block: BlockId) -> Cited {
    let [author, round, ..] = *block.as_bytes();
    Cited::new(Round::new(round.into()), NodeId::new(author.into()), block)
}

/// The first block of member `author` in `round`.
fn of(author: u64, round: u64) -> BlockId {
    id(author, round, 0)
}

fn slot(round: u64) -> Slot {
    Slot::new(Round::new(round), Rank::TOP)
}

/// One member's DAG, of four members who lead in turn, member 1 first.
struct Member {
    dag: Dag,
    rota: Rota,
    tolerance: Tolerance,
}

impl Member {
    fn new() -> Self {
        Self {
            dag: Dag::founded((1..=4).map(|member| (of(member, 0), NodeId::new(member)))),
            rota: Rota::new((1..=4).map(NodeId::new), Rank::TOP).changing(),
            tolerance: Tolerance::of(4).unwrap(),
        }
    }

    fn offer(
        &mut self,
        block: BlockId,
        refs: &[BlockId],
        claim: Option<Claim>,
    ) -> Result<(), Refusal> {
        let [author, round, ..] = *block.as_bytes();
        let header = Header::new(
            NodeId::new(author.into()),
            Round::new(round.into()),
            refs.iter().copied().map(cited),
            claim.map(|claim| (Rank::TOP, claim)),
        );
        self.dag.insert(block, header, &self.rota, self.tolerance)
    }

    /// Takes in `block`, which refers to `refs` and claims nothing.
    fn take(&mut self, block: BlockId, refs: &[BlockId]) {
        self.offer(block, refs, None).unwrap();
    }

    /// Takes in `block`, which refers to `refs` and claims `claim`.
    fn take_claiming(&mut self, block: BlockId, refs: &[BlockId], claim: Claim) {
        self.offer(block, refs, Some(claim)).unwrap();
    }

    /// The decisions of the slots of rounds 1 to `last`.
    fn decisions(&self, last: u64) -> Vec<Decision> {
        Decider::new(&self.dag, &self.rota, self.tolerance)
            .decisions(Round::new(last))
            .into_values()
            .collect()
    }

    fn decided(&self, last: u64) -> Vec<Decision> {
        Decider::new(&self.dag, &self.rota, self.tolerance)
            .decided(Round::new(last))
            .into_iter()
            .map(|(_, decision)| decision)
            .collect()
    }

    /// The block the member makes after `own`, referring to the first or
    /// to the last of the blocks an author made in one round.
    fn proposal(&self, own: BlockId, first: Version) -> Option<Header> {
        Proposer::new(&self.dag, &self.rota, self.tolerance).after(own, |ids| match first {
            Version::First => ids.first().copied(),
            Version::Last => ids.last().copied(),
        })
    }
}

/// Round 1 with member 1's blocks `leaders`, and each other member's.
fn opened(leaders: &[BlockId]) -> Member {
    let mut member = Member::new();
    for leader in leaders {
        member.take(*leader, &[of(1, 0)]);
    }
    for other in 2..=4 {
        member.take(of(other, 1), &[of(other, 0)]);
    }
    member
}

#[test]
fn three_votes_commit_on_the_fast_path() {
    let mut member = opened(&[of(1, 1)]);
    member.take(of(2, 2), &[of(2, 1), of(1, 1), of(3, 1), of(4, 1)]);
    member.take(of(3, 2), &[of(3, 1), of(1, 1)]);
    assert_eq!(member.decided(2), [], "two votes commit nothing");
    member.take(of(4, 2), &[of(4, 1), of(1, 1)]);
    assert_eq!(
        member.decided(2),
        [Decision::Commit(of(1, 1))],
        "the third vote commits"
    );
}

#[test]
fn a_silent_leaders_slot_is_skipped_on_the_claims() {
    let mut member = opened(&[]);
    member.take(of(2, 2), &[of(2, 1), of(3, 1), of(4, 1)]);
    member.take(of(3, 2), &[of(3, 1)]);
    member.take(of(4, 2), &[of(4, 1)]);
    assert_eq!(
        member.dag.shown(slot(1), &member.rota, member.tolerance),
        Some(Claim::Skip),
        "three blocks vote to skip"
    );
    assert_eq!(member.decided(2), [], "the votes to skip decide nothing");
    member.take_claiming(of(2, 3), &[of(2, 2)], Claim::Skip);
    member.take_claiming(of(3, 3), &[of(3, 2), of(2, 2), of(4, 2)], Claim::Skip);
    assert_eq!(member.decided(3), [], "two claims decide nothing");
    member.take_claiming(of(4, 3), &[of(4, 2), of(2, 2)], Claim::Skip);
    assert_eq!(
        member.decided(3),
        [Decision::Skip, Decision::Commit(of(2, 2))],
        "three claims skip"
    );
}

#[test]
fn a_block_is_checked_before_it_is_taken_in() {
    let mut member = opened(&[of(1, 1)]);
    assert_eq!(
        member.offer(of(1, 3), &[of(1, 2)], None),
        Err(Refusal::Unknown(of(1, 2))),
        "it refers to a block the member does not hold"
    );
    member.take(of(1, 2), &[of(1, 1)]);
    assert_eq!(
        member.offer(of(1, 3), &[of(1, 2)], None),
        Err(Refusal::Early { have: 1, need: 3 }),
        "the member holds one block of the round before"
    );
    member.take(of(2, 2), &[of(2, 1), of(1, 1), of(3, 1), of(4, 1)]);
    for other in 3..=4 {
        member.take(of(other, 2), &[of(other, 1), of(1, 1)]);
    }
    assert_eq!(
        member.offer(of(1, 3), &[of(1, 2)], Some(Claim::Skip)),
        Err(Refusal::Unshown(slot(1))),
        "every block votes for the block it claims skipped"
    );
    assert_eq!(
        member.offer(of(4, 3), &[of(2, 2)], None),
        Err(Refusal::Unrooted),
        "the leader's block alone, not its own"
    );
    assert_eq!(
        member.offer(of(2, 3), &[of(2, 2), of(3, 2)], None),
        Err(Refusal::Stray(of(3, 2))),
        "member 3 leads neither round"
    );
    assert_eq!(
        member.offer(of(3, 3), &[of(3, 2), of(2, 2)], None),
        Err(Refusal::Thin { have: 2, need: 3 }),
        "the leader of round 3 sweeps two blocks"
    );
    assert_eq!(
        member.offer(of(1, 3), &[of(1, 2)], Some(Claim::Commit(of(1, 1)))),
        Ok(()),
        "four blocks vote for the block it claims committed"
    );
}

/// What members 3 and 4 hold in the handover's run of an equivocating
/// leader: member 1's two blocks of round 1, one vote for each of theirs,
/// member 1's vote for the second, and the rounds up to member 4's
/// anchor of round 4 and the votes that commit it.
fn split() -> Member {
    let (first, second) = (of(1, 1), id(1, 1, 1));
    let mut member = opened(&[first, second]);
    member.take(of(3, 2), &[of(3, 1), first]);
    member.take(of(4, 2), &[of(4, 1), second]);
    member.take(id(1, 2, 1), &[second]);
    member.take(of(3, 3), &[of(3, 2), id(1, 2, 1), of(4, 2), of(2, 1)]);
    member.take(of(4, 3), &[of(4, 2)]);
    member.take(of(1, 3), &[id(1, 2, 1)]);
    member.take_claiming(of(4, 4), &[of(4, 3), of(1, 3), of(3, 3)], Claim::Skip);
    member.take_claiming(of(3, 4), &[of(3, 3)], Claim::Skip);
    member.take(of(1, 4), &[of(1, 3), of(3, 3)]);
    member.take(of(3, 5), &[of(3, 4), of(4, 4)]);
    member.take(of(4, 5), &[of(4, 4)]);
    member
}

#[test]
fn an_equivocating_leaders_slot_waits_for_the_votes() {
    let first = of(1, 1);
    // Member 2 holds its own vote for the first block, member 3's and
    // member 1's: the fast path.
    let mut early = opened(&[first]);
    let vote = [of(2, 1), first, of(3, 1), of(4, 1)];
    early.take(of(2, 2), &vote);
    early.take(of(3, 2), &[of(3, 1), first]);
    early.take(of(1, 2), &[first]);
    assert_eq!(
        early.decided(2),
        [Decision::Commit(first)],
        "member 2 commits the first block"
    );

    let mut late = split();
    late.take(of(2, 2), &vote);
    late.take(of(1, 5), &[of(1, 4), of(3, 4), of(4, 4), of(2, 2)]);
    assert_eq!(
        late.decisions(5),
        [
            Decision::Undecided,
            Decision::Undecided,
            Decision::Commit(of(3, 3)),
            Decision::Commit(of(4, 4)),
            Decision::Undecided
        ],
        "the anchor of round 4 has one vote against each block but the leader's own"
    );
    assert_eq!(
        late.decided(5),
        [],
        "and leaves the slot to the next anchor"
    );

    late.take(of(3, 6), &[of(3, 5), of(1, 5)]);
    late.take(of(4, 6), &[of(4, 5), of(1, 5)]);
    late.take(of(1, 6), &[of(1, 5)]);
    assert_eq!(
        late.decided(5),
        [
            Decision::Commit(first),
            Decision::Skip,
            Decision::Commit(of(3, 3)),
            Decision::Commit(of(4, 4)),
            Decision::Commit(of(1, 5))
        ],
        "the anchor of round 5 sweeps member 2's vote, which eliminates the second block"
    );
}

#[test]
fn neither_block_of_an_equivocating_leader_is_picked() {
    // Members 3 and 4 hold what they do when member 2 committed the first
    // block: here it voted for the second, with members 1 and 4.
    let second = id(1, 1, 1);
    let mut early = opened(&[second]);
    early.take(of(2, 2), &[of(2, 1), second, of(3, 1), of(4, 1)]);
    early.take(of(4, 2), &[of(4, 1), second]);
    early.take(id(1, 2, 1), &[second]);
    assert_eq!(
        early.decided(2),
        [Decision::Commit(second)],
        "member 2 commits the second block"
    );

    let mut late = split();
    late.take(of(1, 5), &[of(1, 4), of(3, 4), of(4, 4)]);
    assert_eq!(
        late.decisions(5)[3],
        Decision::Commit(of(4, 4)),
        "the anchor is committed"
    );
    assert_eq!(
        late.decided(5),
        [],
        "and commits neither block: not the first, with fewer votes"
    );
}

/// Which of the two blocks of a leader a member took in first.
#[derive(Clone, Copy)]
enum Version {
    First,
    Last,
}

fn header(author: u64, round: u64, refs: &[BlockId], claim: Option<Claim>) -> Header {
    Header::new(
        NodeId::new(author),
        Round::new(round),
        refs.iter().copied().map(cited),
        claim.map(|claim| (Rank::TOP, claim)),
    )
}

#[test]
fn a_block_votes_for_the_leader_and_a_leaders_sweeps() {
    let mut member = opened(&[of(1, 1)]);
    assert_eq!(
        member.proposal(of(3, 1), Version::First),
        Some(header(3, 2, &[of(3, 1), of(1, 1)], None)),
        "its own block and the leader's"
    );
    assert_eq!(
        member.proposal(of(2, 1), Version::First),
        Some(header(
            2,
            2,
            &[of(2, 1), of(1, 1), of(3, 1), of(4, 1)],
            None
        )),
        "the leader of round 2 refers to every member's last block"
    );
    assert_eq!(
        member.proposal(of(1, 0), Version::First),
        Some(header(
            1,
            1,
            &[of(1, 0), of(2, 0), of(3, 0), of(4, 0)],
            None
        )),
        "the leader of round 1 refers to the blocks before it only"
    );
    assert_eq!(
        member.proposal(of(1, 2), Version::First),
        None,
        "a block it does not hold"
    );
    member.take(of(2, 2), &[of(2, 1), of(1, 1), of(3, 1), of(4, 1)]);
    member.take(of(3, 2), &[of(3, 1), of(1, 1)]);
    assert_eq!(
        member.proposal(of(3, 2), Version::First),
        None,
        "two blocks of its round are no quorum's"
    );
    member.take(of(4, 2), &[of(4, 1), of(1, 1)]);
    assert_eq!(
        member.proposal(of(3, 2), Version::First),
        Some(header(
            3,
            3,
            &[of(3, 2), of(1, 1), of(2, 2), of(4, 2)],
            Some(Claim::Commit(of(1, 1)))
        )),
        "the leader of round 3 sweeps, and claims what round 2 shows of round 1"
    );
    assert_eq!(
        member.proposal(of(4, 2), Version::First),
        Some(header(
            4,
            3,
            &[of(4, 2), of(2, 2)],
            Some(Claim::Commit(of(1, 1)))
        )),
        "another votes for the leader of round 2, and claims the same"
    );
}

#[test]
fn a_block_votes_for_the_leaders_block_its_member_took_in_first() {
    let twin = id(1, 1, 1);
    let member = opened(&[of(1, 1), twin]);
    assert_eq!(
        member.proposal(of(3, 1), Version::First),
        Some(header(3, 2, &[of(3, 1), of(1, 1)], None)),
        "the first"
    );
    assert_eq!(
        member.proposal(of(3, 1), Version::Last),
        Some(header(3, 2, &[of(3, 1), twin], None)),
        "the second"
    );
    assert_eq!(
        member.proposal(of(2, 1), Version::Last),
        Some(header(2, 2, &[of(2, 1), twin, of(3, 1), of(4, 1)], None)),
        "a leader refers to one of the two"
    );
}

/// Every member's block of `round`, as its rules make it from the blocks
/// the member holds.
fn grow(member: &mut Member, round: u64) {
    grow_of(member, round, 1..=4);
}

/// The block of `round` of each of `authors`, as its rules make it from
/// the blocks the member holds.
fn grow_of(member: &mut Member, round: u64, authors: impl IntoIterator<Item = u64>) {
    for author in authors {
        let next = member
            .proposal(of(author, round.saturating_sub(1)), Version::First)
            .unwrap();
        member
            .dag
            .insert(of(author, round), next, &member.rota, member.tolerance)
            .unwrap();
    }
}

#[test]
fn an_anchor_commits_the_one_block_two_members_did_not_vote_for() {
    let mut member = opened(&[of(1, 1)]);
    member.take(of(1, 2), &[of(1, 1)]);
    member.take(of(2, 2), &[of(2, 1), of(1, 1), of(3, 1), of(4, 1)]);
    member.take(of(3, 2), &[of(3, 1)]);
    member.take(of(4, 2), &[of(4, 1)]);
    for round in 3..=5 {
        grow(&mut member, round);
    }
    assert_eq!(
        member.decisions(5)[0],
        Decision::Commit(of(1, 1)),
        "two votes against one block of the slot leave it: as many as may \
         be faulty or spared do not show that the fast path passed it by"
    );
}

#[test]
fn a_claim_of_no_slot_or_of_another_slots_block_is_refused() {
    let mut member = opened(&[of(1, 1)]);
    assert_eq!(
        member.offer(of(3, 2), &[of(3, 1), of(1, 1)], Some(Claim::Skip)),
        Err(Refusal::NoSlot(Rank::TOP)),
        "round 0 has no slot to claim anything of"
    );
    for round in 2..=3 {
        grow(&mut member, round);
    }
    let second = Rank::new(1).unwrap();
    let ranked = Header::new(
        NodeId::new(3),
        Round::new(4),
        [cited(of(3, 3))],
        [(second, Claim::Skip)],
    );
    assert_eq!(
        member
            .dag
            .insert(of(3, 4), ranked, &member.rota, member.tolerance),
        Err(Refusal::NoSlot(second)),
        "the rounds have one slot each"
    );
    assert_eq!(
        member.offer(of(3, 4), &[of(3, 3)], Some(Claim::Commit(of(1, 1)))),
        Err(Refusal::Unshown(slot(2))),
        "the block a quorum voted for is of round 1, not of round 2"
    );
    assert_eq!(
        member.offer(of(3, 4), &[of(3, 3)], Some(Claim::Commit(of(2, 2)))),
        Ok(()),
        "the block of round 2 a quorum voted for"
    );
}

fn turns() -> Turns {
    Turns::new((1..=4).map(NodeId::new), DOMAIN)
}

#[test]
fn the_members_take_turns_to_come_first() {
    let turns = turns();
    let mut first = BTreeSet::new();
    for round in 1..=40 {
        let places: Vec<usize> = (1..=4)
            .map(|member| turns.place(slot(3), Round::new(round), NodeId::new(member)))
            .collect();
        // The members keep their order, around from whoever is first.
        let lead = places.iter().position(|place| *place == 0).unwrap();
        for (seat, place) in places.iter().enumerate() {
            assert_eq!(*place, (seat + 4 - lead) % 4, "round {round}: {places:?}");
        }
        let _new = first.insert(lead);
    }
    assert_eq!(first.len(), 4, "a member never comes first: {first:?}");
    // Another slot's sub-DAG turns them otherwise in some round.
    assert!((1..=40).any(|round| {
        let round = Round::new(round);
        turns.place(slot(3), round, NodeId::new(1)) != turns.place(slot(4), round, NodeId::new(1))
    }));
    // One who is no member comes after them all.
    assert_eq!(turns.place(slot(3), Round::new(1), NodeId::new(9)), 4);
}

#[test]
fn a_committed_leader_block_commits_what_it_reaches_once_in_order() {
    let mut member = opened(&[of(1, 1)]);
    member.take(of(2, 2), &[of(2, 1), of(1, 1), of(3, 1), of(4, 1)]);
    member.take(of(3, 2), &[of(3, 1), of(1, 1)]);
    member.take(of(4, 2), &[of(4, 1), of(1, 1)]);
    member.take(of(3, 3), &[of(3, 2), of(2, 2), of(4, 2), of(1, 1)]);
    member.take(of(2, 3), &[of(2, 2)]);
    member.take(of(4, 3), &[of(4, 2), of(2, 2)]);
    let decided = Decider::new(&member.dag, &member.rota, member.tolerance).decided(Round::new(3));
    assert_eq!(decided.len(), 2);
    let turns = turns();
    let mut ledger = Ledger::new(turns.clone(), member.tolerance);
    let subdags = ledger.commit(&member.dag, &BARE, &decided);
    assert_eq!(subdags.len(), 2);
    // The first leader block reaches the first blocks alone, which are
    // no one's to commit.
    assert_eq!(subdags[0].slot(), slot(1));
    assert_eq!(subdags[0].leader(), of(1, 1));
    assert_eq!(subdags[0].blocks(), [of(1, 1)]);
    // The second commits the other blocks of round 1, whose authors
    // take turns, and then itself; not the first again.
    assert_eq!(subdags[1].leader(), of(2, 2));
    let mut early = [of(2, 1), of(3, 1), of(4, 1)];
    early.sort_by_key(|block| {
        let author = NodeId::new(block.as_bytes()[0].into());
        turns.place(slot(2), Round::new(1), author)
    });
    assert_eq!(subdags[1].blocks()[..3], early);
    assert_eq!(subdags[1].blocks()[3..], [of(2, 2)]);
    // Of its blocks, member 2's of round 2 votes for the leader block
    // committed before. The first blocks vote for none.
    assert_eq!(subdags[0].votes(), []);
    assert_eq!(subdags[1].votes(), [NodeId::new(2)]);
    assert!(ledger.holds(of(3, 1)) && ledger.holds(of(1, 1)));
    assert!(!ledger.holds(of(3, 2)) && !ledger.holds(of(1, 0)));
    // The same decisions commit nothing more, and a skipped or an open
    // slot nothing at all.
    let again = ledger.commit(&member.dag, &BARE, &decided);
    assert!(again.iter().all(|subdag| subdag.blocks().is_empty()));
    let none = [(slot(3), Decision::Skip), (slot(4), Decision::Undecided)];
    assert_eq!(
        Ledger::new(turns, member.tolerance).commit(&member.dag, &BARE, &none),
        []
    );
}

#[test]
fn a_sub_dag_with_commands_is_a_height_at_the_middle_time_of_its_leaders_references() {
    let mut member = opened(&[of(1, 1)]);
    member.take(of(2, 2), &[of(2, 1), of(1, 1), of(3, 1), of(4, 1)]);
    member.take(of(3, 2), &[of(3, 1), of(1, 1)]);
    member.take(of(4, 2), &[of(4, 1), of(1, 1)]);
    member.take(of(3, 3), &[of(3, 2), of(2, 2), of(4, 2), of(1, 1)]);
    member.take(of(2, 3), &[of(2, 2)]);
    member.take(of(4, 3), &[of(4, 2), of(2, 2)]);
    let decided = Decider::new(&member.dag, &member.rota, member.tolerance).decided(Round::new(3));
    let ledger = || Ledger::new(turns(), member.tolerance);
    let made = |times: &[(BlockId, u64)]| {
        Loads(
            times
                .iter()
                .map(|(block, at)| (*block, Time::new(*at)))
                .collect(),
        )
    };

    // No commands: no height, and no time.
    let mut bare = ledger();
    let none = bare.commit(&member.dag, &BARE, &decided);
    assert!(none.iter().all(|subdag| subdag.height().is_none()));
    assert!(none.iter().all(|subdag| subdag.time().is_none()));
    assert_eq!(bare.height(), Height::ZERO);

    // Commands in the second sub-DAG only: it is the first height. Of
    // the times of the blocks of round 1 its leader refers to, one
    // faulty member's may be earlier than the height's: the second.
    let round_one = [
        (of(1, 1), 40),
        (of(2, 1), 10),
        (of(3, 1), 30),
        (of(4, 1), 20),
    ];
    let mut late = ledger();
    let loads = made(&round_one[1..]);
    let subdags = late.commit(&member.dag, &loads, &decided);
    assert_eq!(subdags[0].height(), None);
    assert_eq!(subdags[1].height(), Some(Height::new(1)));
    assert_eq!(subdags[1].time(), Some(Time::new(20)), "of 10, 20 and 30");
    assert_eq!(late.height(), Height::new(1));

    // Commands in both: two heights. The first leader refers to no
    // block that says a time, and the ledger's moves on by the least
    // there is: no two heights have one time.
    let mut both = ledger();
    let twice = both.commit(&member.dag, &made(&round_one), &decided);
    assert_eq!(twice[0].height(), Some(Height::new(1)));
    assert_eq!(twice[0].time(), Some(Time::new(1)));
    assert_eq!(twice[1].height(), Some(Height::new(2)));
    assert_eq!(twice[1].time(), Some(Time::new(20)), "of 10, 20, 30 and 40");
    assert_eq!(both.height(), Height::new(2));
}

/// The leaders of the epoch after one with `scores`.
fn best(scores: &Scores, member: &Member) -> Rota {
    Rota::new([], Rank::TOP).of_the_best(
        (1..=4).map(NodeId::new),
        |node| scores.of(node),
        member.tolerance,
    )
}

/// The scores of what `member`'s DAG commits up to `last`.
fn scores(member: &Member, last: u64) -> Scores {
    let decided =
        Decider::new(&member.dag, &member.rota, member.tolerance).decided(Round::new(last));
    let mut scores = Scores::default();
    for subdag in Ledger::new(turns(), member.tolerance).commit(&member.dag, &BARE, &decided) {
        scores.count(&subdag);
    }
    scores
}

#[test]
fn a_member_scores_a_vote_for_each_committed_leader_block_of_another() {
    let mut member = Member::new();
    for round in 1..=9 {
        grow(&mut member, round);
    }
    let all = scores(&member, 9);
    // In each round the three members that did not lead the round
    // before vote for its leader block: the leader's own next block is
    // no vote. The last rounds are not all committed yet.
    let votes: Vec<u64> = (1..=4).map(|node| all.of(NodeId::new(node))).collect();
    assert_eq!(votes, [4, 4, 5, 6]);
    assert_eq!(all.of(NodeId::new(9)), 0);
    // The three with the most lead, the earlier of two with one score.
    let rota = best(&all, &member);
    assert_eq!(
        rota.members().collect::<Vec<_>>(),
        [1, 3, 4].map(NodeId::new)
    );
}

#[test]
fn a_silent_member_scores_least_and_leads_no_round_of_the_next_epoch() {
    let mut member = Member::new();
    grow(&mut member, 1);
    for round in 2..=12 {
        grow_of(&mut member, round, [1, 2, 4]);
    }
    let scores = scores(&member, 12);
    // Member 3 made a block in round 1 alone, which votes for none.
    assert_eq!(scores.of(NodeId::new(3)), 0);
    for node in [1, 2, 4] {
        assert!(scores.of(NodeId::new(node)) > 0, "member {node}");
    }
    let rota = best(&scores, &member);
    assert_eq!(
        rota.members().collect::<Vec<_>>(),
        [1, 2, 4].map(NodeId::new)
    );
}

#[test]
fn a_vote_is_for_a_committed_leader_block_of_the_round_before_and_of_another() {
    let mut member = opened(&[of(1, 1)]);
    // Member 2 leads round 2 and sweeps. Member 3 votes for member 1's
    // block, member 4 does not, and member 1's next block refers to its
    // own.
    member.take(of(2, 2), &[of(2, 1), of(1, 1), of(3, 1), of(4, 1)]);
    member.take(of(3, 2), &[of(3, 1), of(1, 1)]);
    member.take(of(4, 2), &[of(4, 1)]);
    member.take(of(1, 2), &[of(1, 1)]);
    // Member 3 leads round 3 and sweeps: its block refers to member 2's
    // leader block, and to member 1's of round 2.
    member.take(of(3, 3), &[of(3, 2), of(2, 2), of(1, 2), of(4, 2)]);
    let decided = [
        (slot(1), Decision::Commit(of(1, 1))),
        (slot(2), Decision::Commit(of(2, 2))),
        (slot(3), Decision::Commit(of(3, 3))),
    ];
    let subdags = Ledger::new(turns(), member.tolerance).commit(&member.dag, &BARE, &decided);
    assert_eq!(subdags[1].votes(), [NodeId::new(2)]);
    // Members 3 and 4 and 1 commit their blocks of round 2 here: member
    // 3's alone votes for member 1's leader block. Then member 3's of
    // round 3 votes for member 2's.
    assert_eq!(subdags[2].votes(), [NodeId::new(3), NodeId::new(3)]);
    // A leader block that is not committed takes no votes.
    let skipped = [
        (slot(1), Decision::Skip),
        (slot(2), Decision::Commit(of(2, 2))),
        (slot(3), Decision::Commit(of(3, 3))),
    ];
    let fewer = Ledger::new(turns(), member.tolerance).commit(&member.dag, &BARE, &skipped);
    assert_eq!(fewer[0].votes(), []);
    assert_eq!(fewer[1].votes(), [NodeId::new(3)]);
    // Member 2 is silent after it led. Members 4 and 1 vote for its
    // block in round 3, and member 4's sweep of round 4 refers to it
    // again, two rounds late, and to no committed block of round 3:
    // that is no vote.
    member.take(of(4, 3), &[of(4, 2), of(2, 2)]);
    member.take(of(1, 3), &[of(1, 2), of(2, 2)]);
    member.take(of(4, 4), &[of(4, 3), of(3, 3), of(1, 3), of(2, 2)]);
    let late = [
        (slot(1), Decision::Commit(of(1, 1))),
        (slot(2), Decision::Commit(of(2, 2))),
        (slot(3), Decision::Skip),
        (slot(4), Decision::Commit(of(4, 4))),
    ];
    let swept = Ledger::new(turns(), member.tolerance).commit(&member.dag, &BARE, &late);
    let mut votes = swept[2].votes().to_vec();
    votes.sort_unstable();
    assert_eq!(votes, [1, 3, 3, 4].map(NodeId::new));
}

/// A member whose DAG lets two blocks of an author's commands wait, of
/// 100 bytes in all.
fn tight() -> Member {
    let mut member = Member::new();
    member.dag = member.dag.within(Quota::new(2, 100));
    member
}

/// Offers `block`, as its rules make it after `own`, with `bytes` of
/// commands, referring to the first or to the last of the blocks an
/// author made in one round.
fn offer_laden(
    member: &mut Member,
    block: BlockId,
    own: BlockId,
    version: Version,
    bytes: u32,
) -> Result<(), Refusal> {
    let next = member.proposal(own, version).unwrap().carrying(bytes);
    member
        .dag
        .insert(block, next, &member.rota, member.tolerance)
}

/// Offers the first block after `own`, the first of its round, with
/// `bytes` of commands.
fn laden(member: &mut Member, own: BlockId, bytes: u32) -> Result<(), Refusal> {
    let [author, before, ..] = *own.as_bytes();
    let block = of(author.into(), u64::from(before) + 1);
    offer_laden(member, block, own, Version::First, bytes)
}

/// Takes in `block`, as its rules make it after `own`, without
/// commands.
fn bare(member: &mut Member, block: BlockId, own: BlockId, version: Version) {
    let next = member.proposal(own, version).unwrap();
    member
        .dag
        .insert(block, next, &member.rota, member.tolerance)
        .unwrap();
}

#[test]
fn a_block_carries_commands_while_fewer_blocks_of_its_authors_wait_than_may() {
    let mut member = tight();
    for round in 1..=2 {
        grow_of(&mut member, round, [1, 3, 4]);
        laden(&mut member, of(2, round - 1), 1).unwrap();
    }
    // Member 2's block of round 3 claims member 1's of round 1
    // committed, which refers to none of member 2's that carry commands.
    grow_of(&mut member, 3, [1, 3, 4]);
    assert_eq!(
        laden(&mut member, of(2, 2), 1),
        Err(Refusal::Overdrawn),
        "two wait"
    );
    grow_of(&mut member, 3, [2]);
    // Its block of round 4 claims its own of round 2 committed, which
    // refers to its block of round 1.
    grow_of(&mut member, 4, [1, 3, 4]);
    laden(&mut member, of(2, 3), 1).unwrap();
    // Member 3's block of round 3 refers to its block of round 2: those
    // of rounds 4 and 5 wait.
    grow_of(&mut member, 5, [1, 3, 4]);
    laden(&mut member, of(2, 4), 1).unwrap();
    // Member 4's block of round 4 refers to its block of round 3, which
    // carries none.
    grow_of(&mut member, 6, [1, 3, 4]);
    assert_eq!(
        laden(&mut member, of(2, 5), 1),
        Err(Refusal::Overdrawn),
        "two wait again"
    );
    grow_of(&mut member, 6, [2]);
}

#[test]
fn a_block_carries_commands_while_the_bytes_that_wait_are_no_more_than_may() {
    let mut member = tight();
    let room = |of: &Member, own| of.dag.room(&of.proposal(own, Version::First).unwrap());
    assert_eq!(room(&member, of(2, 0)), 100);
    grow_of(&mut member, 1, [1, 3, 4]);
    laden(&mut member, of(2, 0), 60).unwrap();
    grow_of(&mut member, 2, [1, 3, 4]);
    assert_eq!(room(&member, of(2, 1)), 40);
    assert_eq!(
        laden(&mut member, of(2, 1), 41),
        Err(Refusal::Overdrawn),
        "101 bytes"
    );
    laden(&mut member, of(2, 1), 40).unwrap();
    grow_of(&mut member, 3, [1, 3, 4]);
    assert_eq!(room(&member, of(2, 2)), 0, "two blocks wait");
    assert_eq!(
        laden(&mut member, of(2, 2), 0),
        Err(Refusal::Overdrawn),
        "commands of no bytes are commands"
    );
    grow_of(&mut member, 3, [2]);
    grow_of(&mut member, 4, [1, 3, 4]);
    // Its block of round 1 is swept up, and one of 40 bytes waits.
    assert_eq!(room(&member, of(2, 3)), 60);
}

#[test]
fn the_blocks_an_author_made_beside_those_swept_up_wait() {
    let mut member = tight();
    // Member 4 makes two blocks of rounds 1 and 2, all with commands:
    // the leaders refer to the second ones.
    let second = |round| id(4, round, 1);
    grow_of(&mut member, 1, 1..=3);
    laden(&mut member, of(4, 0), 1).unwrap();
    offer_laden(&mut member, second(1), of(4, 0), Version::First, 1).unwrap();
    grow_of(&mut member, 2, [1, 3]);
    bare(&mut member, of(2, 2), of(2, 1), Version::Last);
    laden(&mut member, of(4, 1), 1).unwrap();
    offer_laden(&mut member, second(2), second(1), Version::First, 1).unwrap();
    grow_of(&mut member, 3, [1, 2, 4]);
    bare(&mut member, of(3, 3), of(3, 2), Version::Last);
    bare(&mut member, second(3), second(2), Version::First);
    // Its blocks of round 4 claim member 2's of round 2 committed, and
    // those of round 5 member 3's of round 3.
    grow_of(&mut member, 4, 1..=3);
    assert_eq!(
        laden(&mut member, of(4, 3), 1),
        Err(Refusal::Overdrawn),
        "after its first blocks, of which none is swept up"
    );
    offer_laden(&mut member, second(4), second(3), Version::First, 1).unwrap();
    grow_of(&mut member, 4, [4]);
    grow_of(&mut member, 5, 1..=3);
    assert_eq!(
        laden(&mut member, of(4, 4), 1),
        Err(Refusal::Overdrawn),
        "after its first blocks still"
    );
}

/// A member whose blocks have their floors three rounds under them.
fn shallow() -> Member {
    let mut member = Member::new();
    member.dag = member.dag.reaching(Depth::new(3));
    member
}

/// Rounds 1 to `last` of members 1 to 3, as their rules make them.
fn three(member: &mut Member, rounds: impl IntoIterator<Item = u64>) {
    for round in rounds {
        grow_of(member, round, 1..=3);
    }
}

#[test]
fn a_member_starts_again_abreast_of_the_others_with_no_commands() {
    let mut member = shallow();
    three(&mut member, 1..=4);
    let proposer = Proposer::new(&member.dag, &member.rota, member.tolerance);
    let first = |ids: &BTreeSet<BlockId>| ids.first().copied();
    let after = proposer.after(of(4, 0), first).unwrap();
    assert_eq!(after.round(), Round::new(1), "the round after its last");
    let abreast = proposer.abreast(of(4, 0), first).unwrap();
    assert_eq!(abreast.round(), Round::new(5), "after the last of a quorum");
    assert_eq!(abreast.cited().collect::<Vec<_>>(), [cited(of(4, 0))]);
    assert_eq!(
        proposer.abreast(of(3, 4), first),
        None,
        "none for a member that is abreast"
    );
    assert_eq!(member.dag.room(&abreast), 0, "it carries no commands");
    assert_eq!(
        member.dag.clone().insert(
            of(4, 5),
            abreast.carrying(1),
            &member.rota,
            member.tolerance
        ),
        Err(Refusal::Laden)
    );
    assert_eq!(member.offer(of(4, 5), &[of(4, 0)], None), Ok(()));
    // Its author's block under its floor must be held until a leader
    // block of a later round is committed: the slots of that round and
    // after are yet to decide, by what reaches their votes through it.
    // One above its floor must always be.
    let unknown = Err(Refusal::Unknown(of(4, 2)));
    assert_eq!(member.offer(id(4, 5, 1), &[of(4, 2)], None), unknown);
    member.dag.commit(Round::new(2));
    assert_eq!(member.offer(id(4, 5, 1), &[of(4, 2)], None), unknown);
    member.dag.commit(Round::new(3));
    assert_eq!(member.offer(id(4, 5, 1), &[of(4, 2)], None), Ok(()));
    member.dag.commit(Round::new(1));
    assert_eq!(
        member.offer(id(4, 5, 3), &[of(4, 2)], None),
        Ok(()),
        "what is committed stays so"
    );
    assert_eq!(
        member.offer(id(4, 5, 2), &[of(4, 3)], None),
        Err(Refusal::Unknown(of(4, 3)))
    );
    assert_eq!(
        member.offer(id(4, 5, 2), &[], None),
        Err(Refusal::Unrooted),
        "a block of its author it refers to, though"
    );
    // The block after it comes after its author's of the round before,
    // and carries commands again.
    three(&mut member, 5..=5);
    let next = proposer_of(&member, of(4, 5));
    assert_eq!(next.round(), Round::new(6));
    assert!(member.dag.room(&next) > 0);
}

#[test]
fn a_member_that_passed_over_the_round_votes_for_no_block_of_the_slot() {
    // Member 1 makes two blocks of round 1. Member 3 votes for the
    // first and member 4 for the second; member 2 makes no block of
    // round 2, and starts again in round 3.
    let (first, second) = (of(1, 1), id(1, 1, 1));
    let mut member = opened(&[first, second]);
    member.take(of(3, 2), &[of(3, 1), first]);
    member.take(of(4, 2), &[of(4, 1), second]);
    member.take(of(1, 2), &[first]);
    member.take(of(2, 3), &[of(2, 1)]);
    member.take(of(3, 3), &[of(3, 2), of(1, 2), of(4, 2)]);
    member.take(of(4, 3), &[of(4, 2)]);
    member.take(of(1, 3), &[of(1, 2)]);
    let swept = [of(4, 3), of(1, 3), of(2, 3), of(3, 3)];
    member.take_claiming(of(4, 4), &swept, Claim::Skip);
    member.take_claiming(of(3, 4), &[of(3, 3)], Claim::Skip);
    member.take_claiming(of(2, 4), &[of(2, 3)], Claim::Skip);
    member.take(of(1, 4), &[of(1, 3), of(3, 3)]);
    member.take(of(2, 5), &[of(2, 4), of(4, 4)]);
    member.take(of(3, 5), &[of(3, 4), of(4, 4)]);
    member.take(of(4, 5), &[of(4, 4)]);
    assert_eq!(
        member.decided(5),
        [
            Decision::Skip,
            Decision::Skip,
            Decision::Commit(of(3, 3)),
            Decision::Commit(of(4, 4)),
        ],
        "member 2's block of round 3 comes after its own of round 1: it \
         made none of round 2, which is a member more that votes for \
         neither block, and the anchor of round 4 skips the slot"
    );
}

#[test]
fn a_block_with_commands_under_the_floor_waits_no_more() {
    // Member 2's blocks of rounds 1 and 2 carry commands, and no leader
    // block sweeps them up before its block of round 3.
    let two = |depth: u64| {
        let mut member = tight();
        member.dag = member.dag.reaching(Depth::new(depth));
        for round in 1..=2 {
            grow_of(&mut member, round, [1, 3, 4]);
            laden(&mut member, of(2, round - 1), 1).unwrap();
        }
        grow_of(&mut member, 3, [1, 3, 4]);
        member
    };
    let mut deep = two(3);
    let overdrawn = Err(Refusal::Overdrawn);
    assert_eq!(laden(&mut deep, of(2, 2), 1), overdrawn, "two wait");
    assert_eq!(
        laden(&mut two(2), of(2, 2), 1),
        Ok(()),
        "the one of round 1 is under the floor of the block of round 3"
    );
    // A member that has committed a leader block of round 7 keeps no
    // blocks of round 1, two floors under it: it counts none there.
    deep.dag.commit(Round::new(6));
    assert_eq!(laden(&mut deep, of(2, 2), 1), overdrawn, "it keeps round 1");
    deep.dag.commit(Round::new(7));
    assert_eq!(laden(&mut deep, of(2, 2), 1), Ok(()));
}

#[test]
fn a_member_keeps_no_blocks_two_floors_under_what_it_committed() {
    let mut member = shallow();
    member.dag.commit(Round::new(8));
    assert!(!member.dag.keeps(Round::new(2)) && member.dag.keeps(Round::new(3)));
    let gone = Err(Refusal::Gone);
    assert_eq!(member.offer(of(4, 2), &[of(4, 1)], None), gone);
    // Of the rounds it keeps no blocks of it asks nothing: not the
    // block's own before it, nor a quorum's of the round before.
    for author in [1, 2, 4] {
        member.take(of(author, 3), &[of(author, 2)]);
    }
    assert_eq!(
        member.offer(of(1, 4), &[of(1, 3)], None),
        Ok(()),
        "a quorum's blocks of round 3"
    );
    let mut early = shallow();
    early.dag.commit(Round::new(8));
    early.take(of(1, 3), &[of(1, 2)]);
    assert_eq!(
        early.offer(of(1, 4), &[of(1, 3)], None),
        Err(Refusal::Early { have: 1, need: 3 }),
        "of a round it keeps, it does ask"
    );
    // Nor what would show a claim of a slot there, which is long
    // decided: of a slot of a round it keeps, it does.
    let unshown = Some(Claim::Commit(of(2, 2)));
    assert_eq!(member.offer(of(2, 4), &[of(2, 3)], unshown), Ok(()));
    member.take(of(4, 4), &[of(4, 3), of(1, 3), of(2, 3)]);
    assert_eq!(
        member.offer(
            of(2, 5),
            &[of(2, 4), of(4, 4)],
            Some(Claim::Commit(of(3, 3)))
        ),
        Err(Refusal::Unshown(slot(3)))
    );
    // One round later it lets round 3 go too.
    member.dag.commit(Round::new(9));
    assert_eq!(member.offer(of(3, 3), &[of(3, 2)], None), gone);
}

#[test]
fn a_dag_lets_go_of_the_rounds_its_holder_keeps_none_of_but_its_own_last() {
    let mut member = shallow();
    three(&mut member, 1..=4);
    member.take(of(4, 1), &[of(4, 0)]);
    let none = member.dag.forget(Round::new(5), of(4, 1));
    assert_eq!(none, [], "it keeps every round");
    // Past a leader block of round 8 a member keeps the rounds from 3
    // on.
    let mut gone = member.dag.forget(Round::new(8), of(4, 1));
    gone.sort_unstable();
    let mut old: Vec<BlockId> = (1..=4).map(|author| of(author, 0)).collect();
    old.extend((1..=2).flat_map(|round| (1..=3).map(move |author| of(author, round))));
    old.sort_unstable();
    assert_eq!(gone, old);
    assert!(old.iter().all(|id| member.dag.get(*id).is_none()));
    assert!(member.dag.get(of(1, 3)).is_some());
    // Member 4's last stays, and its next comes after it.
    assert!(member.dag.get(of(4, 1)).is_some());
    let proposer = Proposer::new(&member.dag, &member.rota, member.tolerance);
    let next = proposer
        .abreast(of(4, 1), |ids| ids.first().copied())
        .unwrap();
    assert_eq!(next.cited().collect::<Vec<_>>(), [cited(of(4, 1))]);
    assert_eq!(member.dag.forget(Round::new(8), of(4, 1)), [], "once");
}

#[test]
fn a_dag_lets_go_of_many_rounds_a_few_at_a_time() {
    let mut member = shallow();
    three(&mut member, 1..=70);
    let far = Round::new(90);
    let own = of(3, 1);
    // Rounds 0 to 31, but its own last, and then that of its own again.
    let counts = [4 + 3 * 31 - 1, 3 * 31, 3 * 8, 0];
    for count in counts {
        let gone = member.dag.forget(far, own);
        assert_eq!(gone.len(), count);
        assert!(gone.iter().all(|id| member.dag.get(*id).is_none()));
        assert!(member.dag.get(own).is_some(), "it stays");
    }
}

#[test]
fn a_ledger_forgets_that_a_block_is_committed() {
    let mut member = opened(&[of(1, 1)]);
    member.take(of(2, 2), &[of(2, 1), of(1, 1), of(3, 1), of(4, 1)]);
    member.take(of(3, 2), &[of(3, 1), of(1, 1)]);
    member.take(of(4, 2), &[of(4, 1), of(1, 1)]);
    let decided = Decider::new(&member.dag, &member.rota, member.tolerance).decided(Round::new(2));
    let mut ledger = Ledger::new(turns(), member.tolerance);
    let _subdags = ledger.commit(&member.dag, &BARE, &decided);
    assert!(ledger.holds(of(1, 1)));
    let before = ledger.clone();
    ledger.forget(&[of(2, 1)]);
    assert_eq!(ledger, before, "one that is not");
    ledger.forget(&[of(1, 1)]);
    assert!(!ledger.holds(of(1, 1)));
    // Neither that it led: only the blocks it commits were.
    let mut bare = Ledger::new(turns(), member.tolerance);
    assert_eq!(ledger, bare.clone());
    bare.forget(&[]);
    assert_eq!(ledger, bare);
}

/// The block member's rules make after `own`.
fn proposer_of(member: &Member, own: BlockId) -> Header {
    member.proposal(own, Version::First).unwrap()
}

#[test]
fn a_block_refers_to_no_other_members_under_its_floor_and_to_each_as_it_is() {
    let mut member = shallow();
    three(&mut member, 1..=4);
    // Member 1 leads round 5, and sweeps up the last block of each
    // member above its floor: none of member 4, whose last is the first.
    let leads = proposer_of(&member, of(1, 4));
    let swept: Vec<Cited> = leads.cited().collect();
    assert_eq!(swept, [of(1, 4), of(2, 4), of(3, 4)].map(cited));
    let deep = [of(1, 4), of(2, 4), of(3, 4), of(4, 0)];
    assert_eq!(
        member.offer(of(1, 5), &deep, None),
        Err(Refusal::Deep(of(4, 0)))
    );
    let elsewhere = Cited::new(Round::new(3), NodeId::new(2), of(2, 4));
    let misplaced = Header::new(
        NodeId::new(1),
        Round::new(5),
        [cited(of(1, 4)), cited(of(3, 4)), elsewhere],
        [],
    );
    assert_eq!(
        member
            .dag
            .insert(of(1, 5), misplaced, &member.rota, member.tolerance),
        Err(Refusal::Misplaced(of(2, 4)))
    );
}

#[test]
fn a_block_under_its_leaders_floor_is_in_no_sub_dag() {
    let mut member = shallow();
    grow(&mut member, 1);
    three(&mut member, 2..=4);
    // Member 4's blocks of rounds 2 and 3 come after round 4. Member 1's
    // block of round 5 sweeps up the one of round 3, above its floor,
    // which comes after the one of round 2, under it.
    grow_of(&mut member, 2, [4]);
    grow_of(&mut member, 3, [4]);
    three(&mut member, 5..=7);
    assert!(member.dag.get(of(1, 5)).unwrap().refers_to(of(4, 3)));
    let decided = Decider::new(&member.dag, &member.rota, member.tolerance).decided(Round::new(7));
    let mut ledger = Ledger::new(turns(), member.tolerance);
    let subdags = ledger.commit(&member.dag, &BARE, &decided);
    let fifth = subdags
        .iter()
        .find(|subdag| subdag.leader() == of(1, 5))
        .unwrap();
    assert!(fifth.blocks().contains(&of(4, 3)));
    assert!(ledger.holds(of(4, 3)) && !ledger.holds(of(4, 2)));
    assert!(
        subdags
            .iter()
            .all(|subdag| !subdag.blocks().contains(&of(4, 2)))
    );
}

#[test]
fn a_base_holds_the_votes_counted_up_to_its_height() {
    let mut member = shallow();
    for round in 1..=12 {
        grow(&mut member, round);
    }
    let decided = Decider::new(&member.dag, &member.rota, member.tolerance).decided(Round::new(12));
    let laden = Loads([(of(1, 2), Time::ZERO), (of(4, 9), Time::ZERO)].into());
    let mut ledger = Ledger::new(turns(), member.tolerance);
    let committed = ledger.commit(&member.dag, &laden, &decided);
    let counted = |subdags: &[Subdag]| {
        let mut scores = Scores::default();
        for subdag in subdags {
            scores.count(subdag);
        }
        scores
    };
    assert_eq!(ledger.scores(), &counted(&committed));
    let at = committed
        .iter()
        .position(|subdag| subdag.height() == Some(Height::new(1)))
        .unwrap();
    let (till, later) = committed.split_at(at + 1);
    assert!(later.iter().any(|subdag| !subdag.votes().is_empty()));
    let base = ledger.base(&member.dag, &committed[at], later).unwrap();
    assert_eq!(base.scores(), &counted(till));
    assert_ne!(base.scores(), ledger.scores());
    let voted = (1..=4).filter(|node| base.scores().of(NodeId::new(*node)) > 0);
    assert!(voted.count() > 1, "more than one member voted");
    // A member whose first vote came later has none there.
    let since = |node: &u64| {
        let node = NodeId::new(*node);
        base.scores().of(node) == 0 && ledger.scores().of(node) > 0
    };
    assert!((1..=4).any(|node| since(&node)));
    // One that goes on from the base counts on from its votes.
    let again = Ledger::new(turns(), member.tolerance).resumed(&base);
    assert_eq!(again.scores(), base.scores());
    // Votes read back in the members' order, each with one at least.
    let mut bytes = Vec::new();
    base.encode(&mut bytes).unwrap();
    // The last member's votes, before the epoch, the votes of the
    // epoch before, of which there are none, and the height and the time
    // the epoch began at.
    let tail = bytes.len() - 44;
    let mut none = bytes.clone();
    none[tail + 8..tail + 16].fill(0);
    assert!(Base::decode(&mut Reader::new(&none)).is_err(), "no vote");
    let mut twice = bytes.clone();
    let first = bytes[tail - 16..tail - 8].to_vec();
    twice[tail..tail + 8].copy_from_slice(&first);
    assert!(Base::decode(&mut Reader::new(&twice)).is_err(), "twice");
}

#[test]
fn a_base_is_the_ledger_as_of_a_height_without_what_came_later_or_is_kept_no_more() {
    let mut member = shallow();
    for round in 1..=12 {
        grow(&mut member, round);
    }
    let decided = Decider::new(&member.dag, &member.rota, member.tolerance).decided(Round::new(12));
    let laden = [of(1, 2), of(2, 5), of(3, 8), of(4, 9)];
    let laden = Loads(laden.into_iter().map(|block| (block, Time::ZERO)).collect());
    let mut ledger = Ledger::new(turns(), member.tolerance);
    let committed = ledger.commit(&member.dag, &laden, &decided);
    let heights: Vec<Option<u64>> = committed
        .iter()
        .map(|subdag| subdag.height().map(Height::get))
        .collect();
    assert_eq!(heights[0], None, "{heights:?}");
    assert_eq!(ledger.height(), Height::new(4), "{heights:?}");
    // No base of a sub-DAG that is no height.
    assert_eq!(
        ledger.base(&member.dag, &committed[0], &committed[1..]),
        None
    );
    let at = committed
        .iter()
        .position(|subdag| subdag.height() == Some(Height::new(3)))
        .unwrap();
    let base = ledger
        .base(&member.dag, &committed[at], &committed[at + 1..])
        .unwrap();
    assert_eq!(base.slot(), committed[at].slot());
    assert_eq!(base.height(), Height::new(3));
    // A ledger that goes on from it commits what the first did after.
    let mut again = Ledger::new(turns(), member.tolerance).resumed(&base);
    assert_eq!(again.height(), Height::new(3));
    let round = base.slot().round().get();
    for id in committed[..=at].iter().flat_map(Subdag::blocks) {
        let kept = member.dag.get(*id).unwrap().round().get() + 6 > round;
        assert_eq!(again.holds(*id), kept, "of the rounds kept alone");
    }
    let later = &committed[at + 1..];
    assert!(!later.is_empty());
    assert!(
        later
            .iter()
            .flat_map(Subdag::blocks)
            .all(|id| !again.holds(*id))
    );
    let after: Vec<(Slot, Decision)> = decided
        .iter()
        .filter(|(slot, _)| *slot > base.slot())
        .copied()
        .collect();
    assert_eq!(again.commit(&member.dag, &laden, &after), later);
    // The ledger as of a later height is the same from it, though
    // whoever goes on holds none of the blocks committed before: it
    // knows their rounds.
    let next = committed
        .iter()
        .position(|subdag| subdag.height() == Some(Height::new(4)))
        .unwrap();
    let whole = ledger.base(&member.dag, &committed[next], &committed[next + 1..]);
    assert!(whole.is_some());
    let empty = shallow().dag;
    assert_eq!(
        again.base(&empty, &committed[next], &committed[next + 1..]),
        whole
    );
    // It reads back as it was written.
    let mut bytes = Vec::new();
    base.encode(&mut bytes).unwrap();
    let mut reader = Reader::new(&bytes);
    assert_eq!(Base::decode(&mut reader), Ok(base));
    assert_eq!(reader.remaining(), 0);
    // A rank that is none, or bytes that end early, are no base.
    let mut ranked = bytes.clone();
    ranked[8] = u8::MAX;
    assert!(Base::decode(&mut Reader::new(&ranked)).is_err());
    for cut in 0..bytes.len() {
        assert!(
            Base::decode(&mut Reader::new(&bytes[..cut])).is_err(),
            "{cut}"
        );
    }
}

#[test]
fn a_base_says_its_epoch_and_the_votes_that_epochs_leaders_are_picked_by() {
    let mut member = shallow();
    for round in 1..=12 {
        grow(&mut member, round);
    }
    let decided = Decider::new(&member.dag, &member.rota, member.tolerance).decided(Round::new(12));
    let laden = Loads([(of(1, 2), Time::ZERO)].into());
    let mut votes = Scores::default();
    let first = Ledger::new(turns(), member.tolerance).commit(&member.dag, &laden, &decided);
    votes.count(&first[0]);
    let third = Epoch::new(3);
    let mut ledger = Ledger::new(turns(), member.tolerance).of(third, votes.clone());
    let committed = ledger.commit(&member.dag, &laden, &decided);
    // The first the committee of a later epoch commits is a height,
    // whether it holds commands or not, and no other without them is.
    assert_eq!(committed[0].height(), Some(Height::new(1)));
    let heights = committed.iter().filter_map(Subdag::height);
    assert_eq!(heights.collect::<Vec<_>>(), [1, 2].map(Height::new));
    assert_eq!(first.iter().filter_map(Subdag::height).count(), 1);
    assert!(
        first[0].height().is_none(),
        "the first epoch waits for commands"
    );
    let at = committed
        .iter()
        .rposition(|subdag| subdag.height().is_some());
    let (last, later) = committed[at.unwrap()..].split_first().unwrap();
    let base = ledger.base(&member.dag, last, later).unwrap();
    assert_eq!((base.epoch(), base.led_by()), (third, &votes));
    assert_ne!(base.scores(), &votes);
    let mut bytes = Vec::new();
    base.encode(&mut bytes).unwrap();
    assert_eq!(Base::decode(&mut Reader::new(&bytes)).unwrap(), base);
    // The first epoch's leaders no votes pick.
    let plain = Ledger::new(turns(), member.tolerance).resumed(&base);
    let plain = plain
        .base(&member.dag, last, &[])
        .unwrap_or_else(|| base.opening(Epoch::FIRST));
    assert_eq!(
        (plain.epoch(), plain.led_by()),
        (Epoch::FIRST, &Scores::default())
    );
    // The next epoch begins at the height with no vote counted, and
    // its leaders are picked by the votes of this one.
    let fourth = Epoch::new(4);
    let opening = base.opening(fourth);
    assert_eq!((opening.epoch(), opening.led_by()), (fourth, base.scores()));
    assert_eq!(opening.scores(), &Scores::default());
    assert_eq!(opening.height(), base.height());
    // A ledger that goes on from there has its epoch's first height to
    // make, and one that goes on from a later base has not.
    let of = |epoch| Ledger::new(turns(), member.tolerance).of(epoch, Scores::default());
    assert!(of(fourth).resumed(&opening).opens());
    // Each base of the epoch says where it began.
    let mut next = of(fourth).resumed(&opening);
    let made = next.commit(&member.dag, &laden, &decided);
    let top = made.iter().rposition(|subdag| subdag.height().is_some());
    let (newest, since) = made[top.unwrap()..].split_first().unwrap();
    let within = next.base(&member.dag, newest, since).unwrap();
    assert!(within.height() > opening.height());
    let mut written = Vec::new();
    within.encode(&mut written).unwrap();
    let began = opening.height().get().to_le_bytes();
    assert_eq!(written[written.len() - 16..written.len() - 8], began);
    // It began when the epoch before ended, whatever it went on to since.
    let mut before = Vec::new();
    base.encode(&mut before).unwrap();
    let ended = Time::new(u64::from_le_bytes(before[17..25].try_into().unwrap()));
    assert_eq!(next.since(), Some(ended));
    assert_eq!(of(fourth).resumed(&within).since(), Some(ended));
    // The first begins with the first height.
    let mut newborn = of(Epoch::FIRST);
    assert_eq!(newborn.since(), None, "nothing made");
    let firsts = newborn.commit(&member.dag, &laden, &decided);
    let earliest = firsts.iter().find_map(Subdag::time);
    assert!(earliest.is_some());
    assert_eq!(newborn.since(), earliest);
    assert!(!of(third).resumed(&base).opens());
    assert!(!of(Epoch::FIRST).opens());
}

#[test]
fn the_first_round_kept_is_the_first_that_is_kept() {
    for depth in [1, 3, 64] {
        let depth = Depth::new(depth);
        for committed in 0..200 {
            let committed = Round::new(committed);
            let first = depth.first_kept(committed);
            assert!(depth.keeps(committed, first), "{depth:?} {committed:?}");
            let before = first.before();
            assert!(
                before.is_none_or(|before| !depth.keeps(committed, before)),
                "{depth:?} {committed:?}"
            );
        }
    }
}

#[test]
fn what_a_member_offers_takes_a_quarter_of_the_room_and_of_the_way_to_a_floor() {
    assert_eq!(Quota::new(16, 9).sparing(), Quota::new(12, 7));
    let every = [16, 19, 7, 3, 1].map(|depth| Depth::new(depth).between_offers());
    assert_eq!(every, [4, 4, 1, 1, 1]);
}
