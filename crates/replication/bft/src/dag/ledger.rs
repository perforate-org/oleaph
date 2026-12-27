//! The sub-DAGs a DAG's decisions commit, each a height of the ledger
//! when it carries commands.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Write};
use std::time::Duration;

use oleaph_codec::{DecodeError, Reader};
use oleaph_consensus::{NodeId, Tolerance};
use oleaph_cow::Sharing;

use super::{Dag, Decision};
use crate::checkpoint::Height;
use crate::committee::Domain;
use crate::dag::{BlockId, Cited, Round, Slot};
use crate::view::{Epoch, Rank, Time};
use crate::wire::{put_count, read_count};

/// The derivation context of whose blocks of a round come first.
const TURN_CONTEXT: &str = "oleaph 2026-12 bft dag turn";

/// The time of the height after one of time `before`, which a leader
/// block commits that refers to blocks made at `proposed`, one of each
/// author, of the round before it.
///
/// It is the time with as many of `proposed` before it as members may be
/// faulty: of a quorum's times, at least one honest member's is no later
/// and at least one's no earlier, so that faulty clocks move it neither
/// before every honest clock nor past them all. It is always after
/// `before`, by a nanosecond if the clocks say no more: whoever read the
/// ledger as it was at a time up to that of its last height has read all
/// that will ever be dated so. Fewer times than a faulty member more
/// leave it a nanosecond after `before`.
#[must_use]
pub fn stamp(before: Time, proposed: impl IntoIterator<Item = Time>, tolerance: Tolerance) -> Time {
    let mut times: Vec<Time> = proposed.into_iter().collect();
    times.sort_unstable();
    let next = before.after(Duration::from_nanos(1));
    times
        .get(tolerance.faults())
        .map_or(next, |median| next.max(*median))
}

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

impl Subdag {
    /// One that `leader` commits alone, as the ledger's height `height` if
    /// it is one.
    #[cfg(test)]
    pub(super) fn alone(leader: BlockId, height: Option<Height>) -> Self {
        let time = Time::new(1);
        Self {
            slot: Slot::new(Round::new(1), Rank::TOP),
            leader,
            blocks: vec![leader],
            votes: Vec::new(),
            entry: height.map(|height| Entry { height, time }),
        }
    }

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

    /// The same scores, as they were before `subdag` was counted.
    fn before(mut self, subdag: &Subdag) -> Self {
        for voter in subdag.votes() {
            if let Some(votes) = self.votes.get_mut(voter) {
                *votes = votes.saturating_sub(1);
            }
        }
        self.votes.retain(|_, votes| *votes > 0);
        self
    }

    /// Writes how many members have votes, then each with its votes.
    pub(in crate::dag) fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        put_count(out, self.votes.len())?;
        for (member, votes) in &self.votes {
            out.write_all(&member.get().to_le_bytes())?;
            out.write_all(&votes.to_le_bytes())?;
        }
        Ok(())
    }

    /// Reads what [`Scores::encode`] wrote: the members in order, each
    /// once and with a vote.
    pub(in crate::dag) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let mut scores = BTreeMap::new();
        for _ in 0..read_count(reader)? {
            let member = NodeId::new(reader.read()?);
            let votes: u64 = reader.read()?;
            let later = scores
                .last_key_value()
                .is_none_or(|(last, _)| *last < member);
            if !later || votes == 0 {
                return Err(DecodeError::Invalid);
            }
            let _new = scores.insert(member, votes);
        }
        Ok(Self { votes: scores })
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

/// A ledger as it was once a sub-DAG with commands was committed.
///
/// A member starts again there that holds the state of that height,
/// and the blocks a holder that committed that sub-DAG's leader block
/// keeps ([`Depth::keeps`](super::Depth::keeps)). It names the blocks
/// of those rounds committed by then: the leader blocks to come reach
/// them, and commit them no second time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Base {
    slot: Slot,
    height: Height,
    time: Time,
    done: BTreeMap<BlockId, Round>,
    led: BTreeMap<BlockId, Round>,
    scores: Scores,
    epoch: Epoch,
    /// The votes of the epoch before, by which this one picked its
    /// leaders.
    led_by: Scores,
    /// The height the epoch began at.
    began: Height,
    /// When the epoch began, as [`Ledger::since`] tells it.
    since: Time,
}

impl Base {
    /// The one at `height`, with no block committed.
    #[cfg(test)]
    pub(super) fn at(height: Height) -> Self {
        Self {
            slot: Slot::new(Round::new(1), Rank::TOP),
            height,
            time: Time::new(height.get()),
            done: BTreeMap::new(),
            led: BTreeMap::new(),
            scores: Scores::default(),
            epoch: Epoch::FIRST,
            led_by: Scores::default(),
            began: Height::ZERO,
            since: Time::ZERO,
        }
    }

    /// The slot of the leader block that committed the height: the last
    /// slot decided there.
    #[must_use]
    pub const fn slot(&self) -> Slot {
        self.slot
    }

    /// The height.
    #[must_use]
    pub const fn height(&self) -> Height {
        self.height
    }

    /// The votes the members gave in the sub-DAGs of the epoch up to
    /// the one that committed the height.
    #[must_use]
    pub const fn scores(&self) -> &Scores {
        &self.scores
    }

    /// The epoch of the committee whose ledger it is.
    #[must_use]
    pub const fn epoch(&self) -> Epoch {
        self.epoch
    }

    /// The votes the members gave in the epoch before, by which this
    /// one picked its leaders: what one that joins the committee at
    /// this base needs to lead and follow as the others do.
    #[must_use]
    pub const fn led_by(&self) -> &Scores {
        &self.led_by
    }

    /// Where `epoch`, the one after the epoch that ended at this base's
    /// height, begins: the ledger at that height and time, with no
    /// slot of the new committee's decided, none of its blocks
    /// committed, and no vote counted. Its leaders are picked by the
    /// ended epoch's votes.
    #[must_use]
    pub fn opening(&self, epoch: Epoch) -> Self {
        Self {
            slot: Slot::new(Round::FIRST, Rank::TOP),
            height: self.height,
            time: self.time,
            done: BTreeMap::new(),
            led: BTreeMap::new(),
            scores: Scores::default(),
            epoch,
            led_by: self.scores.clone(),
            began: self.height,
            since: self.time,
        }
    }

    /// Writes the base: the slot's round and rank, the height, its
    /// time, the names of the blocks committed and of the leader
    /// blocks among them, each count before its names and each name
    /// before its block's round, the members' votes, the epoch, the
    /// votes of the epoch before, and the height and the time the epoch
    /// began at.
    ///
    /// # Errors
    ///
    /// When `out` takes no more, or the base names more blocks than a
    /// count holds.
    pub fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        out.write_all(&self.slot.round().get().to_le_bytes())?;
        out.write_all(&[self.slot.rank().get()])?;
        out.write_all(&self.height.get().to_le_bytes())?;
        out.write_all(&self.time.get().to_le_bytes())?;
        for names in [&self.done, &self.led] {
            put_count(out, names.len())?;
            for (name, round) in names {
                out.write_all(name.as_bytes())?;
                out.write_all(&round.get().to_le_bytes())?;
            }
        }
        self.scores.encode(out)?;
        out.write_all(&self.epoch.get().to_le_bytes())?;
        self.led_by.encode(out)?;
        out.write_all(&self.began.get().to_le_bytes())?;
        out.write_all(&self.since.get().to_le_bytes())
    }

    /// Reads a base written by [`Base::encode`].
    ///
    /// # Errors
    ///
    /// When the bytes end early, the rank is none, or the names or the
    /// members are not in order, each once.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let round = Round::new(reader.read()?);
        let rank = Rank::new(reader.read()?).ok_or(DecodeError::Invalid)?;
        let height = Height::new(reader.read()?);
        let time = Time::new(reader.read()?);
        let done = names(reader)?;
        let led = names(reader)?;
        let scores = Scores::decode(reader)?;
        let epoch = Epoch::new(reader.read()?);
        let led_by = Scores::decode(reader)?;
        let began = Height::new(reader.read()?);
        let since = Time::new(reader.read()?);
        Ok(Self {
            slot: Slot::new(round, rank),
            height,
            time,
            done,
            led,
            scores,
            epoch,
            led_by,
            began,
            since,
        })
    }
}

/// Reads names, each before its block's round, their count first: in
/// order, each once.
fn names(reader: &mut Reader<'_>) -> Result<BTreeMap<BlockId, Round>, DecodeError> {
    let mut names = BTreeMap::new();
    for _ in 0..read_count(reader)? {
        let name = BlockId::new(reader.read()?);
        if names
            .last_key_value()
            .is_some_and(|(last, _)| *last >= name)
        {
            return Err(DecodeError::Invalid);
        }
        let _new = names.insert(name, Round::new(reader.read()?));
    }
    Ok(names)
}

/// The blocks committed so far, and the heights they make.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ledger {
    turns: Turns,
    tolerance: Tolerance,
    /// A copy shares these: [`Ledger::foresee`] goes on from one at every
    /// event.
    done: Sharing<BlockId, Round>,
    led: Sharing<BlockId, Round>,
    height: Height,
    time: Time,
    scores: Scores,
    epoch: Epoch,
    led_by: Scores,
    /// The height the epoch began at.
    began: Height,
    /// When the epoch began, as [`Ledger::since`] tells it.
    since: Time,
}

impl Ledger {
    /// A ledger with nothing committed, of a committee whose members
    /// take `turns` and of whom as many may be faulty as `tolerance`
    /// says.
    #[must_use]
    pub fn new(turns: Turns, tolerance: Tolerance) -> Self {
        Self {
            turns,
            tolerance,
            done: Sharing::default(),
            led: Sharing::default(),
            height: Height::ZERO,
            time: Time::ZERO,
            scores: Scores {
                votes: BTreeMap::new(),
            },
            epoch: Epoch::FIRST,
            led_by: Scores {
                votes: BTreeMap::new(),
            },
            began: Height::ZERO,
            since: Time::ZERO,
        }
    }

    /// The same ledger, of the committee of `epoch`, which picked its
    /// leaders by the votes `led_by` of the epoch before.
    #[must_use]
    pub fn of(mut self, epoch: Epoch, led_by: Scores) -> Self {
        self.epoch = epoch;
        self.led_by = led_by;
        self
    }

    /// The votes the members gave in the sub-DAGs committed so far in
    /// the epoch.
    #[must_use]
    pub const fn scores(&self) -> &Scores {
        &self.scores
    }

    /// Whether `block` is committed.
    #[must_use]
    pub fn holds(&self, block: BlockId) -> bool {
        self.done.get(&block).is_some()
    }

    /// Forgets that `blocks` are committed: blocks so old that no
    /// leader block to come reaches them above its floor.
    pub fn forget(&mut self, blocks: &[BlockId]) {
        for block in blocks {
            let _done = self.done.remove(block);
            let _led = self.led.remove(block);
        }
    }

    /// How many sub-DAGs with commands are committed.
    #[must_use]
    pub const fn height(&self) -> Height {
        self.height
    }

    /// The votes `member` gave in its epoch so far, by which the next one
    /// picks its leaders ([`Scores`]).
    #[must_use]
    pub fn votes(&self, member: NodeId) -> u64 {
        self.scores.of(member)
    }

    /// When its epoch began, by the time its heights tell: at the last
    /// height of the epoch before, or, for the first epoch, at the first
    /// height there is, and not before that.
    #[must_use]
    pub fn since(&self) -> Option<Time> {
        (self.height > Height::ZERO).then_some(self.since)
    }

    /// The ledger as it was once `at` was committed, a sub-DAG with
    /// commands, where `later` are those committed since: of the blocks
    /// committed by then, those of the rounds a holder of `dag` that
    /// committed the leader block of `at` keeps, whether `dag` holds
    /// them or not.
    #[must_use]
    pub fn base<'a>(
        &self,
        dag: &Dag,
        at: &Subdag,
        later: impl IntoIterator<Item = &'a Subdag>,
    ) -> Option<Base> {
        let entry = at.entry?;
        let mut scores = self.scores.clone();
        let mut since = BTreeSet::new();
        for subdag in later {
            since.extend(subdag.blocks.iter().copied());
            scores = scores.before(subdag);
        }
        let round = at.slot.round();
        let kept =
            |(id, of): &(BlockId, &Round)| !since.contains(id) && dag.depth().keeps(round, **of);
        let names = |all: &Sharing<BlockId, Round>| {
            all.iter().filter(kept).map(|(id, of)| (id, *of)).collect()
        };
        Some(Base {
            slot: at.slot,
            height: entry.height,
            time: entry.time,
            done: names(&self.done),
            led: names(&self.led),
            scores,
            epoch: self.epoch,
            led_by: self.led_by.clone(),
            began: self.began,
            since: self.since,
        })
    }

    /// The same ledger, of a committee and with nothing committed, as
    /// it was at `base`.
    #[must_use]
    pub fn resumed(mut self, base: &Base) -> Self {
        let names =
            |all: &BTreeMap<BlockId, Round>| all.iter().map(|(id, of)| (*id, *of)).collect();
        self.done = names(&base.done);
        self.led = names(&base.led);
        self.height = base.height;
        self.time = base.time;
        self.scores.clone_from(&base.scores);
        self.began = base.began;
        self.since = base.since;
        self
    }

    /// Whether the committee of an epoch after the first has made no
    /// height yet. The first sub-DAG it commits is one, with commands
    /// or without: the state the epoch before ended at is named by the
    /// ledger of the height after, and a node that joins the committee
    /// takes that state, which it could not while the shard is given
    /// no command.
    #[must_use]
    pub fn opens(&self) -> bool {
        self.epoch != Epoch::FIRST && self.height == self.began
    }

    /// Commits what `decided` commits next, the decisions of the slots
    /// after those given before, in order: a sub-DAG for each committed
    /// leader block, of the blocks of `dag` it reaches above its floor
    /// that are not committed, the first blocks of round 0 apart. One with commands,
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

    /// The sub-DAGs it would commit next, if `leaders`, the leader blocks of
    /// the slots after those given before, all commit: as [`Ledger::commit`]
    /// does, but it commits none.
    #[must_use]
    pub fn foresee(
        &self,
        dag: &Dag,
        held: &impl Shelf,
        leaders: impl IntoIterator<Item = (Slot, BlockId)>,
    ) -> Vec<Subdag> {
        let mut ahead = self.clone();
        let leaders = leaders.into_iter();
        leaders
            .map(|(slot, leader)| ahead.subdag(dag, held, slot, leader))
            .collect()
    }

    fn subdag(&mut self, dag: &Dag, held: &impl Shelf, slot: Slot, leader: BlockId) -> Subdag {
        // Those under the leader block's floor are in no sub-DAG, and a
        // block one took went with all it reaches above a floor no
        // higher than this one: the walk passes neither.
        let floor = dag.depth();
        let open = |cited: Cited| {
            floor.reaches(slot.round(), cited.round()) && self.done.get(&cited.id()).is_none()
        };
        let reached = dag
            .cite(leader)
            .filter(|cited| open(*cited))
            .map_or_else(BTreeSet::new, |_| dag.history(leader, open));
        let mut fresh: Vec<(Round, usize, BlockId)> = reached
            .into_iter()
            .filter_map(|id| {
                let header = dag.get(id)?;
                let round = header.round();
                (round != Round::FIRST)
                    .then(|| (round, self.turns.place(slot, round, header.author()), id))
            })
            .collect();
        fresh.sort_unstable();
        self.done
            .extend(fresh.iter().map(|(round, _, id)| (*id, *round)));
        let blocks: Vec<BlockId> = fresh.into_iter().map(|(.., id)| id).collect();
        let votes = blocks
            .iter()
            .filter_map(|block| self.voter(dag, *block))
            .collect();
        let _fresh = self.led.insert(&leader, slot.round());
        let entry = (self.opens() || blocks.iter().any(|block| held.laden(*block)))
            .then(|| self.enter(dag, held, leader))
            .flatten();
        let subdag = Subdag {
            slot,
            leader,
            blocks,
            votes,
            entry,
        };
        self.scores.count(&subdag);
        subdag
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
            .filter(|led| self.led.get(led).is_some())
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
        if self.height == Height::ZERO {
            self.since = self.time;
        }
        self.height = self.height.next()?;
        Some(Entry {
            height: self.height,
            time: self.time,
        })
    }
}

#[cfg(test)]
mod tests {
    use oleaph_consensus::Tolerance;
    use proptest::prelude::*;

    use oleaph_codec::Reader;

    use super::{Base, stamp};
    use crate::view::Time;

    fn times(nanos: &[u64]) -> Vec<Time> {
        nanos.iter().copied().map(Time::new).collect()
    }

    #[test]
    fn a_faulty_clock_moves_the_time_past_no_honest_one() {
        let four = Tolerance::of(4).unwrap();
        assert_eq!(
            stamp(Time::ZERO, times(&[30, 10, 20]), four),
            Time::new(20),
            "the second of three, in order"
        );
        assert_eq!(
            stamp(Time::ZERO, times(&[u64::MAX, 10, 20]), four),
            Time::new(20),
            "one far ahead"
        );
        assert_eq!(
            stamp(Time::ZERO, times(&[0, 10, 20]), four),
            Time::new(10),
            "one far behind"
        );
        assert_eq!(
            stamp(Time::new(15), times(&[0, 10, 20]), four),
            Time::new(16),
            "after the height before"
        );
        assert_eq!(
            stamp(Time::new(5), times(&[9]), four),
            Time::new(6),
            "one time alone may be a faulty member's"
        );
        let seven = Tolerance::of(7).unwrap();
        assert_eq!(
            stamp(Time::ZERO, times(&[50, 40, 30, 20, 10]), seven),
            Time::new(30),
            "the third of five, with two faults"
        );
    }

    proptest! {
        /// Bytes read as a base are the base's encoding, whatever the
        /// bytes: no two byte strings are one base.
        #[test]
        fn a_base_has_one_encoding(
            (round, rank, height, time) in (any::<u64>(), 0_u8..8, any::<u64>(), any::<u64>()),
            counts in proptest::array::uniform2(0_u8..3),
            names in proptest::collection::vec(any::<[u8; 32]>(), 0..5),
            short in 0_usize..3,
        ) {
            let mut bytes = round.to_le_bytes().to_vec();
            bytes.push(rank);
            bytes.extend(height.to_le_bytes());
            bytes.extend(time.to_le_bytes());
            let mut names = names.into_iter();
            for count in counts {
                bytes.extend(u32::from(count).to_le_bytes());
                bytes.extend(names.by_ref().take(count.into()).flatten());
            }
            bytes.truncate(bytes.len().saturating_sub(short));
            let mut reader = Reader::new(&bytes);
            if let Ok(base) = Base::decode(&mut reader) {
                let read = bytes.len().saturating_sub(reader.remaining());
                let mut written = Vec::new();
                base.encode(&mut written).unwrap();
                prop_assert_eq!(&written, &bytes[..read]);
            }
        }

        /// With a quorum's times of which at most `f` are the faulty
        /// members', the time is within the honest members' clocks, or
        /// the time of the height before if that is later.
        #[test]
        fn the_time_is_within_the_honest_clocks(
            honest in proptest::collection::vec(any::<u64>(), 3..=5),
            faulty in proptest::collection::vec(any::<u64>(), 0..=2),
            before in any::<u64>(),
        ) {
            let seven = Tolerance::of(7).unwrap();
            let all = honest.iter().chain(&faulty).copied().map(Time::new);
            let time = stamp(Time::new(before), all, seven);
            let earliest = honest.iter().copied().min().unwrap_or_default();
            let latest = honest.iter().copied().max().unwrap_or_default();
            let next = before.saturating_add(1);
            prop_assert!(time >= Time::new(next));
            prop_assert!(time >= Time::new(earliest));
            prop_assert!(time <= Time::new(latest.max(next)));
        }
    }
}
