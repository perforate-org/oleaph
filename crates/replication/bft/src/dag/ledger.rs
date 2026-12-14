//! The sub-DAGs a DAG's decisions commit, each a height of the ledger
//! when it carries commands.

use std::collections::{BTreeMap, BTreeSet};

use oleaph_consensus::{NodeId, Tolerance};

use super::block::Block;
use super::clock::stamp;
use super::header::{BlockId, Round, Slot};
use super::payload::Payload;
use super::{Dag, Decision};
use crate::checkpoint::Height;
use crate::committee::Domain;
use crate::view::Time;

/// The derivation context of whose blocks of a round come first.
const TURN_CONTEXT: &str = "oleaph 2026-12 bft dag turn";

/// What one committed leader block commits: itself and the blocks it
/// reaches that no leader block before it committed, in the order their
/// commands run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Subdag {
    slot: Slot,
    leader: BlockId,
    blocks: Vec<BlockId>,
    votes: Vec<NodeId>,
    entry: Option<Entry>,
}

/// The height a sub-DAG with commands is, and the ledger's time there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Entry {
    height: Height,
    time: Time,
}

/// What a ledger reads of the blocks beyond the rules of the DAG: of the
/// blocks as they came.
pub trait Shelf {
    /// Whether `block` carries commands.
    fn laden(&self, block: BlockId) -> bool;

    /// When its author says it made `block`, if the block is here.
    fn made_at(&self, block: BlockId) -> Option<Time>;
}

impl Shelf for BTreeMap<BlockId, Block> {
    fn laden(&self, block: BlockId) -> bool {
        self.get(&block)
            .is_some_and(|block| block.header().payload() != Payload::Empty)
    }

    fn made_at(&self, block: BlockId) -> Option<Time> {
        self.get(&block).map(|block| block.header().proposed_at())
    }
}

impl Subdag {
    /// The leader slot whose block commits it.
    #[must_use]
    pub const fn slot(&self) -> Slot {
        self.slot
    }

    /// The leader block that commits it.
    #[must_use]
    pub const fn leader(&self) -> BlockId {
        self.leader
    }

    /// Its blocks, in the order their commands run: by round, and in a
    /// round by author, from an author that the slot and the round pick.
    #[must_use]
    pub fn blocks(&self) -> &[BlockId] {
        &self.blocks
    }

    /// The authors of its blocks that vote for a leader block committed
    /// before it, another member's of the round before: once for each
    /// such block, in the order of the blocks. What every member counts
    /// the same, to tell who helped the ledger on.
    #[must_use]
    pub fn votes(&self) -> &[NodeId] {
        &self.votes
    }

    /// Which height of the ledger it is: none when none of its blocks
    /// carries commands, for it changes no state then.
    #[must_use]
    pub fn height(&self) -> Option<Height> {
        self.entry.map(|entry| entry.height)
    }

    /// The time of the ledger at its height: the time its commands run
    /// at, the same for every member.
    #[must_use]
    pub fn time(&self) -> Option<Time> {
        self.entry.map(|entry| entry.time)
    }
}

/// The votes each member gave committed leader blocks, in the sub-DAGs
/// counted ([`Subdag::votes`]), by which an epoch picks its leaders.
///
/// A member that is down, slow or cut off gives few, and one that leads
/// then stalls the others for its round.
///
/// It counts what is committed only, sub-DAG by sub-DAG, so that the
/// members that count up to the same sub-DAG, an epoch's last, hold the
/// same scores.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Scores {
    votes: BTreeMap<NodeId, u64>,
}

impl Scores {
    /// Counts the votes of `subdag`.
    pub fn count(&mut self, subdag: &Subdag) {
        for voter in subdag.votes() {
            let votes = self.votes.entry(*voter).or_default();
            *votes = votes.saturating_add(1);
        }
    }

    /// The votes counted of `member`.
    #[must_use]
    pub fn of(&self, member: NodeId) -> u64 {
        self.votes.get(&member).copied().unwrap_or(0)
    }
}

/// The order of a committee's members in each round of each sub-DAG:
/// theirs in the committee, turned so that another member comes first
/// each time, and no member's commands always run before the others'.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Turns {
    members: Vec<NodeId>,
    domain: Domain,
}

impl Turns {
    /// The turns of `members`, in their order, of the committee that
    /// signs in `domain`.
    #[must_use]
    pub fn new(members: impl IntoIterator<Item = NodeId>, domain: Domain) -> Self {
        Self {
            members: members.into_iter().collect(),
            domain,
        }
    }

    /// The place of `author`'s blocks of `round` in the sub-DAG of
    /// `slot`: 0 comes first. One who is no member comes last.
    #[must_use]
    pub fn place(&self, slot: Slot, round: Round, author: NodeId) -> usize {
        let count = self.members.len();
        let Some(seat) = self.members.iter().position(|member| *member == author) else {
            return count;
        };
        let mut hasher = blake3::Hasher::new_derive_key(TURN_CONTEXT);
        let _domain = hasher.update(self.domain.as_bytes());
        let _slot = hasher.update(&slot.round().get().to_le_bytes());
        let _rank = hasher.update(&[slot.rank().get()]);
        let _round = hasher.update(&round.get().to_le_bytes());
        let drawn = hasher
            .finalize()
            .as_bytes()
            .first_chunk::<8>()
            .map_or(0, |bytes| u64::from_le_bytes(*bytes));
        let first = u64::try_from(count)
            .ok()
            .and_then(|count| drawn.checked_rem(count))
            .and_then(|first| usize::try_from(first).ok())
            .unwrap_or(0);
        // The member in seat `first` has place 0, the next 1, and so on
        // around.
        seat.checked_add(count)
            .and_then(|turned| turned.checked_sub(first))
            .and_then(|turned| turned.checked_rem(count))
            .unwrap_or(count)
    }
}

/// The blocks committed so far, and the heights they make.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ledger {
    turns: Turns,
    tolerance: Tolerance,
    done: BTreeSet<BlockId>,
    led: BTreeSet<BlockId>,
    height: Height,
    time: Time,
}

impl Ledger {
    /// A ledger with nothing committed, of a committee whose members
    /// take `turns` and of whom as many may be faulty as `tolerance`
    /// says.
    #[must_use]
    pub const fn new(turns: Turns, tolerance: Tolerance) -> Self {
        Self {
            turns,
            tolerance,
            done: BTreeSet::new(),
            led: BTreeSet::new(),
            height: Height::ZERO,
            time: Time::ZERO,
        }
    }

    /// Whether `block` is committed.
    #[must_use]
    pub fn holds(&self, block: BlockId) -> bool {
        self.done.contains(&block)
    }

    /// How many sub-DAGs with commands are committed.
    #[must_use]
    pub const fn height(&self) -> Height {
        self.height
    }

    /// Commits what `decided` commits next, the decisions of the slots
    /// after those given before, in order: a sub-DAG for each committed
    /// leader block, of the blocks of `dag` it reaches that are not
    /// committed, the first blocks of round 0 apart. One with commands,
    /// as `held` has them, is the next height.
    pub fn commit(
        &mut self,
        dag: &Dag,
        held: &impl Shelf,
        decided: &[(Slot, Decision)],
    ) -> Vec<Subdag> {
        decided
            .iter()
            .filter_map(|(slot, decision)| match decision {
                Decision::Commit(leader) => Some(self.subdag(dag, held, *slot, *leader)),
                Decision::Skip | Decision::Undecided => None,
            })
            .collect()
    }

    fn subdag(&mut self, dag: &Dag, held: &impl Shelf, slot: Slot, leader: BlockId) -> Subdag {
        let mut fresh: Vec<(Round, usize, BlockId)> = dag
            .history(leader)
            .into_iter()
            .filter(|id| !self.done.contains(id))
            .filter_map(|id| {
                let header = dag.get(id)?;
                let round = header.round();
                (round != Round::FIRST)
                    .then(|| (round, self.turns.place(slot, round, header.author()), id))
            })
            .collect();
        fresh.sort_unstable();
        let blocks: Vec<BlockId> = fresh.into_iter().map(|(.., id)| id).collect();
        self.done.extend(blocks.iter().copied());
        let votes = blocks
            .iter()
            .filter_map(|block| self.voter(dag, *block))
            .collect();
        let _fresh = self.led.insert(leader);
        let entry = blocks
            .iter()
            .any(|block| held.laden(*block))
            .then(|| self.enter(dag, held, leader))
            .flatten();
        Subdag {
            slot,
            leader,
            blocks,
            votes,
            entry,
        }
    }

    /// The author of `block`, if it votes for a leader block committed
    /// before: refers to one of the round before its own that another
    /// member made.
    fn voter(&self, dag: &Dag, block: BlockId) -> Option<NodeId> {
        let header = dag.get(block)?;
        let author = header.author();
        let before = header.round().before()?;
        header
            .refs()
            .filter(|led| self.led.contains(led))
            .filter_map(|led| dag.get(led))
            .any(|led| led.round().eq(&before) && led.author().ne(&author))
            .then_some(author)
    }

    /// The next height, which `leader` commits: its time is the middle
    /// one of the blocks of the round before that `leader` refers to
    /// ([`stamp`]), and after the height's before.
    fn enter(&mut self, dag: &Dag, held: &impl Shelf, leader: BlockId) -> Option<Entry> {
        let header = dag.get(leader)?;
        let before = header.round().before();
        let proposed = header
            .refs()
            .filter(|block| before == dag.get(*block).map(super::Header::round))
            .filter_map(|block| held.made_at(block));
        self.time = stamp(self.time, proposed, self.tolerance);
        // A ledger with as many heights as a `u64` counts takes no more.
        self.height = self.height.next()?;
        Some(Entry {
            height: self.height,
            time: self.time,
        })
    }
}
