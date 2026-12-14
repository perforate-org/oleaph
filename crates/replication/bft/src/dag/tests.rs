//! The scenarios of `specs/dag/dag.qnt` that the decisions rest on, with
//! four members of which one is faulty: `f = 1` and `p = 1`, so three
//! votes are a quorum and commit on the fast path.

use oleaph_consensus::{NodeId, Tolerance};

use super::{BlockId, Claim, Dag, Decider, Decision, Header, Proposer, Refusal, Rota, Round, Slot};
use crate::view::Rank;

/// The name of the block of member `author` in `round`: its `version`th,
/// for a member that makes two.
pub(super) fn id(author: u64, round: u64, version: u8) -> BlockId {
    let mut hash = [0; 32];
    hash[0] = u8::try_from(author).unwrap();
    hash[1] = u8::try_from(round).unwrap();
    hash[2] = version;
    BlockId::new(hash)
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
            rota: Rota::new((1..=4).map(NodeId::new), Rank::TOP),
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
            refs.iter().copied(),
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
        refs.iter().copied(),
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
    for author in 1..=4 {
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
        [of(3, 3)],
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
