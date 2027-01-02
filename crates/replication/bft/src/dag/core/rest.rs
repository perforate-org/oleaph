//! When a member may rest: the rule that lets an idle shard stop making
//! blocks, and leaves every member with a certificate of its last
//! ledger (`served` in `specs/dag/dag.qnt`).
//!
//! A member that stopped as soon as it had nothing to propose would
//! leave the last height without the blocks that say it was applied.
//! So it goes on until the blocks it holds carry no command that is not
//! committed, and a quorum's last blocks say they applied its ledger.
//!
//! And it does not rest behind a block it holds. A member can come to
//! rest a round after the others, who had the quorum's word before its
//! own block gave it: were it given a command then, it would wait for a
//! quorum's blocks of its round, which members at rest do not make. So
//! each makes its block of every round it holds a block of.

use std::collections::BTreeMap;
use std::time::Duration;

use oleaph_consensus::{NodeId, Tolerance};

use crate::checkpoint::Height;
use crate::dag::{Applied, BlockHeader, Payload};
use crate::dag::{BlockId, Depth, Round};
use crate::view::Time;

/// How many rounds after its last command a member makes at most before it
/// rests. Each takes a block of every member to every disk, and between members
/// near each other a hundred rounds and more pass in the time it may linger.
pub(super) const LINGERS: u64 = 8;

/// When a member last held a command that did not commit.
#[derive(Debug, Clone, Copy)]
pub(super) struct Busy {
    now: Time,
    /// The round of its last block then.
    round: Round,
}

impl Busy {
    /// At `now`, as its last block was of `round`.
    pub(super) const fn at(now: Time, round: Round) -> Self {
        Self { now, round }
    }

    /// Whether that is over for `linger`, or for [`LINGERS`] rounds, at `now`
    /// as its last block is of `round`.
    pub(super) fn over(self, linger: Duration, now: Time, round: Round) -> bool {
        let rounds = round.get().saturating_sub(self.round.get());
        rounds >= LINGERS || now >= self.now.after(linger)
    }
}

/// What a member holds that keeps it from resting, or lets it.
#[derive(Debug, Clone)]
pub(super) struct Drain {
    /// The ledger each member's last block says it applied, and the
    /// block's round: of one that made none, the ledger of no block.
    said: BTreeMap<NodeId, (Round, Applied)>,
    /// The blocks held that carry commands and are not committed, each
    /// with its round.
    loads: BTreeMap<BlockId, Round>,
    /// The last round it holds a block of.
    top: Round,
    /// How many members are a quorum.
    quorum: usize,
    /// How many members are more than may be faulty.
    enough: usize,
}

impl Drain {
    /// Nothing held yet but the first blocks of `members`, of whom as
    /// many may be faulty as `tolerance` says.
    pub(super) fn new(members: impl IntoIterator<Item = NodeId>, tolerance: Tolerance) -> Self {
        Self {
            said: members
                .into_iter()
                .map(|member| (member, (Round::FIRST, Applied::NONE)))
                .collect(),
            loads: BTreeMap::new(),
            top: Round::FIRST,
            quorum: tolerance.quorum(),
            enough: tolerance.faults().saturating_add(1),
        }
    }

    /// Notes the block `id` it took in, with the header `block`. Of two
    /// blocks an author made in a round, the one that came last counts.
    pub(super) fn note(&mut self, id: BlockId, block: &BlockHeader) {
        self.top = self.top.max(block.round());
        if block.payload() != Payload::Empty {
            let _new = self.loads.insert(id, block.round());
        }
        if let Some(last) = self.said.get_mut(&block.author())
            && block.round() >= last.0
        {
            *last = (block.round(), block.attested().latest());
        }
    }

    /// Notes that `blocks` are committed, or let go uncommitted: a
    /// block of rounds the DAG no longer keeps commits never, and keeps
    /// it from resting no more.
    pub(super) fn settled(&mut self, blocks: &[BlockId]) {
        for block in blocks {
            let _held = self.loads.remove(block);
        }
    }

    /// Notes that a leader block of round `led` is committed: the blocks
    /// under its floor, `depth` deep, commit never, and keep it from
    /// resting no more.
    pub(super) fn sunk(&mut self, depth: Depth, led: Round) {
        self.loads.retain(|_, round| depth.reaches(led, *round));
    }

    /// Whether every block held that carries commands is committed, or
    /// never will be.
    pub(super) fn unladen(&self) -> bool {
        self.loads.is_empty()
    }

    /// Whether more members than may be faulty say in their last blocks
    /// that they applied the ledger at `height`: whoever waited for it knows
    /// of it.
    pub(super) fn vouched(&self, height: Height) -> bool {
        let said = self.said.values();
        let applied = said.filter(|(_, applied)| applied.height() >= height);
        applied.count() >= self.enough
    }

    /// Whether a member that applied `ledger`, and made its last block
    /// in `round`, wants nothing more of the DAG: every command it holds
    /// is committed, a quorum's last blocks say they applied that ledger
    /// too, and it holds no block of a later round.
    pub(super) fn drained(&self, ledger: Applied, round: Round) -> bool {
        let same = self
            .said
            .values()
            .filter(|(_, applied)| ledger.eq(applied))
            .count();
        self.loads.is_empty() && same >= self.quorum && round >= self.top
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeSet, VecDeque};
    use std::time::Duration;

    use oleaph_consensus::NodeId;
    use oleaph_crypto::merkle::Digest;

    use super::{Busy, Drain, LINGERS};
    use crate::checkpoint::Height;
    use crate::dag::{
        Applied, Attested, Batch, BlockHeader, BlockId, Claims, Command, Depth, Origin, Payload,
        Round,
    };
    use crate::fixture::committee;
    use crate::view::{Epoch, Time};

    fn applied(height: u64) -> Applied {
        Applied::new(Height::new(height), Digest::new([7; 32]))
    }

    /// A header of `author` in `round` that says it applied `latest` and
    /// names the commands `payload`.
    fn header(author: u64, round: u64, latest: Applied, payload: Payload) -> BlockHeader {
        BlockHeader::new(
            Origin::new(
                NodeId::new(author),
                Epoch::FIRST,
                Round::new(round),
                Time::ZERO,
            ),
            &BTreeSet::new(),
            Claims::NONE,
            payload,
            Attested::new(latest, Applied::NONE),
        )
    }

    /// A round no block of the tests is after.
    const TOP: Round = Round::new(9);

    fn drain() -> Drain {
        let members = committee();
        Drain::new(members.members(), members.tolerance())
    }

    fn note(drain: &mut Drain, header: &BlockHeader) -> BlockId {
        let id = header.id();
        drain.note(id, header);
        id
    }

    /// Notes a block of `author` in `round` without commands that says
    /// it applied `latest`.
    fn bare(drain: &mut Drain, author: u64, round: u64, latest: Applied) {
        let _id = note(drain, &header(author, round, latest, Payload::Empty));
    }

    #[test]
    fn a_member_is_busy_until_its_time_or_its_rounds_are_over() {
        let linger = Duration::from_nanos(10);
        let busy = Busy::at(Time::new(5), Round::new(3));
        let over = |now, round| busy.over(linger, Time::new(now), Round::new(round));
        assert!(!over(14, 3 + LINGERS - 1), "neither");
        assert!(over(15, 3), "its time");
        assert!(over(5, 3 + LINGERS), "its rounds");
    }

    #[test]
    fn a_ledger_is_vouched_for_once_one_that_follows_the_rules_applied_it() {
        let mut drain = drain();
        assert!(!drain.vouched(Height::new(4)));
        let _first = note(&mut drain, &header(1, 2, applied(4), Payload::Empty));
        let _behind = note(&mut drain, &header(2, 2, applied(3), Payload::Empty));
        assert!(!drain.vouched(Height::new(4)), "one alone may be faulty");
        let _second = note(&mut drain, &header(3, 2, applied(5), Payload::Empty));
        assert!(drain.vouched(Height::new(4)));
        assert!(!drain.vouched(Height::new(5)));
    }

    #[test]
    fn a_quorums_last_blocks_say_which_ledger_is_drained() {
        let mut drain = drain();
        // Who made no block applied nothing.
        assert!(drain.drained(Applied::NONE, TOP));
        assert!(!drain.drained(applied(1), TOP));
        for author in 1..=2 {
            bare(&mut drain, author, 1, applied(1));
        }
        // Two of four say either: no quorum.
        assert!(!drain.drained(Applied::NONE, TOP));
        assert!(!drain.drained(applied(1), TOP));
        bare(&mut drain, 3, 1, applied(1));
        assert!(drain.drained(applied(1), TOP));
        // A block of no member counts for nothing.
        bare(&mut drain, 9, 1, applied(2));
        assert!(drain.drained(applied(1), TOP));
        // A member's later block says what it applied, whenever its
        // earlier ones come; and of two of a round, the last to come.
        bare(&mut drain, 3, 4, applied(2));
        assert!(!drain.drained(applied(1), TOP));
        bare(&mut drain, 3, 2, applied(1));
        assert!(!drain.drained(applied(1), TOP));
        bare(&mut drain, 3, 4, applied(1));
        assert!(drain.drained(applied(1), TOP));
    }

    #[test]
    fn a_member_does_not_rest_behind_a_block_it_holds() {
        let mut drain = drain();
        assert!(drain.drained(Applied::NONE, Round::FIRST));
        bare(&mut drain, 1, 2, Applied::NONE);
        bare(&mut drain, 2, 1, Applied::NONE);
        assert!(!drain.drained(Applied::NONE, Round::new(1)));
        assert!(drain.drained(Applied::NONE, Round::new(2)));
    }

    #[test]
    fn commands_that_are_not_committed_keep_a_member_from_resting() {
        let mut drain = drain();
        let command = Command::new(vec![1]).unwrap();
        let batch = Batch::fill(&mut VecDeque::from([command]));
        let laden = note(&mut drain, &header(1, 1, Applied::NONE, batch.payload()));
        let empty = note(&mut drain, &header(2, 1, Applied::NONE, Payload::Empty));
        assert!(!drain.drained(Applied::NONE, TOP));
        drain.settled(&[empty]);
        assert!(!drain.drained(Applied::NONE, TOP));
        drain.settled(&[laden, empty]);
        assert!(drain.drained(Applied::NONE, TOP));
    }

    #[test]
    fn a_block_let_go_uncommitted_keeps_a_member_from_resting_no_more() {
        let mut drain = drain();
        let command = Command::new(vec![1]).unwrap();
        let batch = Batch::fill(&mut VecDeque::from([command]));
        let late = note(&mut drain, &header(1, 1, Applied::NONE, batch.payload()));
        assert!(!drain.unladen());
        drain.settled(&[late]);
        assert!(drain.unladen());
        // Nor one that the leader blocks passed without taking it in.
        let _passed = note(&mut drain, &header(1, 2, Applied::NONE, batch.payload()));
        let _late = note(&mut drain, &header(2, 3, Applied::NONE, batch.payload()));
        drain.sunk(Depth::new(3), Round::new(4));
        assert!(!drain.unladen());
        drain.sunk(Depth::new(3), Round::new(5));
        assert!(!drain.unladen(), "one is above the floor yet");
        drain.sunk(Depth::new(3), Round::new(6));
        assert!(drain.unladen());
    }
}
