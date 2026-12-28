//! The order in which the commands a member was given go with its blocks.
//!
//! On a shard that many spaces share, one that sends more than the
//! shard takes would have the others wait behind all it sent, were the
//! commands to go in the order they came. So those of each wait in a
//! [`Lane`] of their own, and the lane whose commands took the fewest
//! bytes of the blocks so far goes next (start-time fair queueing: Goyal,
//! Vin and Cheng, 1996). While only one is busy, it has the blocks to
//! itself. One that was idle starts level with those that are busy: it
//! saves up no claim to later blocks, and is not made to wait for what the
//! others took before.
//!
//! As soon as those that wait fill a section of a batch, they are sealed in
//! one, by the same turns: it goes to the others at once, and its commands
//! with the next block that carries any ([`Lanes::seal`]).
//!
//! Which lane a command waits in decides only when a member's block
//! carries it, never what it does, so members need not agree on it.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use super::batch::{Batch, Command, Section, fitting};
use super::parcel::{Given, Parcel};

/// Whose commands wait together: those of one lane go in the order they
/// came, but for a [`Parcel`], which later commands may pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[non_exhaustive]
pub enum Lane {
    /// Those the member's own node asks for, and all that clients send on a
    /// shard that no spaces share.
    Node,
    /// Those by which the committee changes itself or its shard.
    Committee,
    /// Those that a writer of the space of this number signed.
    Tenant(u64),
    /// Those of anyone else, whatever they claim: together, so that neither
    /// more keys nor another's name gets anyone a larger share.
    Strangers,
}

/// A command as a member is given it, with the lane it waits in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Laned {
    lane: Lane,
    given: Given,
}

impl Laned {
    /// The command, if it is one by which the committee changes itself or
    /// its shard.
    pub(crate) fn of_committee(&self) -> Option<&Given> {
        (self.lane == Lane::Committee).then_some(&self.given)
    }

    /// `given`, to wait in `lane`.
    pub fn new(lane: Lane, given: impl Into<Given>) -> Self {
        Self {
            lane,
            given: given.into(),
        }
    }
}

/// What a block takes of the commands that wait.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Load {
    /// These, which travel with it: none, if it is to carry none.
    Along(Batch),
    /// This parcel, which it names.
    Apart(Parcel),
}

/// The commands a member was given that none of its blocks carries yet.
#[derive(Debug, Default)]
pub(crate) struct Lanes {
    /// What blocks that never commit carried: it goes before all else.
    returned: Queue,
    /// Every lane in which something waits, and those that took more than
    /// one that starts now is taken to have.
    queues: BTreeMap<Lane, Backlog>,
    /// The lanes in which something waits, by what each took.
    turns: BTreeSet<(u64, Lane)>,
    /// What the lane that went last had taken before: what one that starts
    /// now is taken to have.
    level: u64,
    /// How many bytes those that travel with a block, and are in no section
    /// yet, take.
    loose: usize,
    /// The sections that go with the next block that carries commands.
    sealed: Batch,
    /// Of those and of the last block's, the ones sealed since the others
    /// were last sent any.
    fresh: Vec<Section>,
}

/// Sections sealed for blocks, each kind in order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Sealed {
    laden: Vec<Section>,
    next: Vec<Section>,
}

impl Sealed {
    /// Those of a block that is laden: to send to the others before it.
    pub(crate) fn laden(&self) -> &[Section] {
        &self.laden
    }

    /// Those of the next block that carries commands: to send to the others
    /// before that, but after the one laden.
    pub(crate) fn next(&self) -> &[Section] {
        &self.next
    }
}

impl Lanes {
    /// Takes `laned`, which goes after all given before in its lane.
    pub(crate) fn give(&mut self, laned: Laned) {
        let Laned { lane, given } = laned;
        if let Given::Short(command) = &given {
            self.loose = self.loose.saturating_add(command.framed());
        }
        let backlog = self.queues.entry(lane).or_default();
        if backlog.queue.is_empty() {
            backlog.taken = backlog.taken.max(self.level);
            let _new = self.turns.insert((backlog.taken, lane));
        }
        backlog.queue.push(given);
    }

    /// Takes back what one of the member's blocks carried, which never
    /// commits: `commands`, or `parcel`. It goes before all else, whatever
    /// was taken back before included.
    ///
    /// What is sealed goes back too, to go after it.
    pub(crate) fn restore<'c>(
        &mut self,
        commands: impl IntoIterator<Item = &'c Command, IntoIter: DoubleEndedIterator>,
        parcel: Option<Parcel>,
    ) {
        let sealed = std::mem::take(&mut self.sealed);
        let sealed = self.returned.restore(sealed.commands(), None);
        let restored = self.returned.restore(commands, parcel);
        self.loose = self.loose.saturating_add(sealed).saturating_add(restored);
    }

    /// Whether nothing waits.
    pub(crate) fn is_empty(&self) -> bool {
        self.returned.is_empty() && self.turns.is_empty() && self.sealed == Batch::EMPTY
    }

    /// Whether a command that travels with a block waits in `lane`, or
    /// waits to go with a second, or any in a section.
    pub(crate) fn holds(&self, lane: Lane) -> bool {
        self.returned.has_short() || self.waits(lane) || self.sealed != Batch::EMPTY
    }

    /// Seals the commands that go next, as many sections as they fill, if
    /// the next block that carries commands has room for them. None are
    /// sealed while a parcel is to go first.
    ///
    /// Gives the sections sealed since the last such call, those of the block
    /// laden in between included.
    pub(crate) fn seal(&mut self) -> Sealed {
        let laden = std::mem::take(&mut self.fresh);
        for _ in 0..Batch::SECTIONS {
            let ready = self.loose >= Section::FULL
                && self.sealed.room() >= Section::LIMIT
                && self.turn(u64::MAX) == Turn::Commands;
            if !ready || !self.pack() {
                break;
            }
        }
        let next = std::mem::take(&mut self.fresh);
        Sealed { laden, next }
    }

    /// Has the sections of `batch`, which a block carries and no lane held,
    /// go to the others with those sealed since the last [`Lanes::seal`].
    pub(crate) fn send(&mut self, batch: &Batch) {
        self.fresh.extend_from_slice(batch.sections());
    }

    /// What goes with a block with room for `room` bytes: a parcel, when it
    /// is the turn of one no longer than that, and else as many commands as
    /// a block carries, if there is room for a whole batch, whatever they
    /// come to.
    ///
    /// While others' commands go, there may never be room for a long
    /// parcel. So once they took as many bytes as it is long since its
    /// turn came, nothing goes until there is.
    pub(crate) fn lade(&mut self, room: u64) -> Load {
        let turn = self.turn(room);
        let load = if self.sealed == Batch::EMPTY {
            match turn {
                Turn::Returned => self.returned.parcel(),
                Turn::Parcel(lane) => self.parcel(lane),
                Turn::Commands | Turn::Hold => None,
            }
        } else {
            None
        };
        if let Some(parcel) = load {
            self.level_out();
            return Load::Apart(parcel);
        }
        if room < batch_limit() {
            return Load::Along(Batch::EMPTY);
        }
        if turn == Turn::Commands {
            let _sealed = (0..Batch::SECTIONS).take_while(|_| self.pack()).count();
        }
        Load::Along(std::mem::take(&mut self.sealed))
    }

    /// Whose turn it is with a block with room for `room` bytes.
    fn turn(&self, room: u64) -> Turn {
        if self.returned.due().is_some_and(|size| size <= room) {
            return Turn::Returned;
        }
        if self.returned.has_short() {
            return Turn::Commands;
        }
        for (taken, lane) in &self.turns {
            let queue = self.queues.get(lane).map(|backlog| &backlog.queue);
            match queue.and_then(Queue::due) {
                Some(size) if size <= room => return Turn::Parcel(*lane),
                Some(size) if taken.saturating_add(size) <= self.level => return Turn::Hold,
                Some(_) | None => {}
            }
            if queue.is_some_and(Queue::has_short) {
                return Turn::Commands;
            }
        }
        Turn::Commands
    }

    /// Seals a section of the first commands, by whose turn it is, that fit
    /// with those sealed: whether there were any.
    fn pack(&mut self) -> bool {
        let section = Section::gather(self.sealed.room(), |room| {
            let command = self.next(room)?;
            self.loose = self.loose.saturating_sub(command.framed());
            Some(command)
        });
        self.level_out();
        let Some(section) = section else {
            return false;
        };
        self.fresh.push(section.clone());
        self.sealed.push(section);
        true
    }

    /// The next command that travels with a block, by whose turn it is, if
    /// it takes no more than `room` bytes.
    fn next(&mut self, room: usize) -> Option<Command> {
        if self.returned.has_short() {
            return self.returned.command(room);
        }
        let (_, lane) = *self.turns.iter().find(|(_, lane)| self.waits(*lane))?;
        self.take(lane, |queue| {
            let command = queue.command(room)?;
            let len = u64::try_from(command.framed()).unwrap_or(u64::MAX);
            Some((command, len))
        })
    }

    /// Whether a command that travels with a block waits in `lane`.
    fn waits(&self, lane: Lane) -> bool {
        let backlog = self.queues.get(&lane);
        backlog.is_some_and(|backlog| backlog.queue.has_short())
    }

    /// The parcel of `lane` whose turn it is.
    fn parcel(&mut self, lane: Lane) -> Option<Parcel> {
        self.take(lane, |queue| {
            let parcel = queue.parcel()?;
            let size = u64::from(parcel.named().size());
            Some((parcel, size))
        })
    }

    /// What `next` takes off `lane`, whose turn it is, with how many bytes
    /// it is, which count as taken by the lane.
    fn take<T>(
        &mut self,
        lane: Lane,
        next: impl FnOnce(&mut Queue) -> Option<(T, u64)>,
    ) -> Option<T> {
        let backlog = self.queues.get_mut(&lane)?;
        let (load, bytes) = next(&mut backlog.queue)?;
        let _turn = self.turns.remove(&(backlog.taken, lane));
        self.level = self.level.max(backlog.taken);
        backlog.taken = backlog.taken.saturating_add(bytes);
        if !backlog.queue.is_empty() {
            let _next = self.turns.insert((backlog.taken, lane));
        }
        Some(load)
    }

    /// Lets go of the lanes in which nothing waits that would start level
    /// with the others: of all of them, once nothing waits in any.
    fn level_out(&mut self) {
        if self.turns.is_empty() {
            self.queues.clear();
            self.level = 0;
        }
        let level = self.level;
        self.queues
            .retain(|_, backlog| !backlog.queue.is_empty() || backlog.taken > level);
    }
}

/// How many bytes a batch is at most.
fn batch_limit() -> u64 {
    u64::try_from(Batch::LIMIT).unwrap_or(u64::MAX)
}

/// What goes with the next block.
#[derive(Debug, PartialEq, Eq)]
enum Turn {
    /// The first parcel taken back.
    Returned,
    /// The first parcel of this lane.
    Parcel(Lane),
    /// Commands, if any wait.
    Commands,
    /// Nothing: a parcel waits for room.
    Hold,
}

/// A lane's commands, and how many bytes of the blocks it took.
#[derive(Debug, Default)]
struct Backlog {
    queue: Queue,
    taken: u64,
}

/// Commands that wait, in order.
#[derive(Debug, Default)]
struct Queue {
    /// Those that travel with a block.
    short: VecDeque<Command>,
    /// Those that travel apart, each with how many of the others go
    /// before it.
    long: VecDeque<(usize, Parcel)>,
}

impl Queue {
    fn push(&mut self, given: Given) {
        match given {
            Given::Short(command) => self.short.push_back(command),
            Given::Long(parcel) => self.long.push_back((self.short.len(), parcel)),
        }
    }

    /// Puts `commands`, and `parcel` after them, before all others: how many
    /// bytes the commands take.
    fn restore<'c>(
        &mut self,
        commands: impl IntoIterator<Item = &'c Command, IntoIter: DoubleEndedIterator>,
        parcel: Option<Parcel>,
    ) -> usize {
        if let Some(parcel) = parcel {
            self.long.push_front((0, parcel));
        }
        let before = self.short.len();
        let mut bytes = 0_usize;
        for command in commands.into_iter().rev() {
            bytes = bytes.saturating_add(command.framed());
            self.short.push_front(command.clone());
        }
        let restored = self.short.len().saturating_sub(before);
        for (ahead, _) in &mut self.long {
            *ahead = ahead.saturating_add(restored);
        }
        bytes
    }

    fn is_empty(&self) -> bool {
        self.short.is_empty() && self.long.is_empty()
    }

    fn has_short(&self) -> bool {
        !self.short.is_empty()
    }

    /// How long the first parcel is, if no command goes before it.
    fn due(&self) -> Option<u64> {
        let (ahead, parcel) = self.long.front()?;
        ahead.eq(&0).then(|| u64::from(parcel.named().size()))
    }

    /// Takes the first parcel.
    fn parcel(&mut self) -> Option<Parcel> {
        self.long.pop_front().map(|(_, parcel)| parcel)
    }

    /// Takes the first command that travels with a block, if it fits in a
    /// batch with `room` bytes left.
    fn command(&mut self, room: usize) -> Option<Command> {
        let command = fitting(&mut self.short, room)?;
        for (ahead, _) in &mut self.long {
            *ahead = ahead.saturating_sub(1);
        }
        Some(command)
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::{Lane, Laned, Lanes, Load, Sealed};
    use crate::vertex::{Batch, Command, Given, Parcel, Section};

    const SHOP: Lane = Lane::Tenant(7);
    const GAME: Lane = Lane::Tenant(8);
    /// So much that 256 of them fill a batch.
    const PART: usize = 4 * 1024;
    /// A batch, in bytes.
    const BATCH: u64 = 1024 * 1024;

    /// A command of `len` bytes of a batch, each `tag`.
    fn command(tag: u8, len: usize) -> Command {
        Command::new(vec![tag; len.saturating_sub(4)]).unwrap()
    }

    /// A parcel `over` bytes longer than a batch.
    fn parcel(tag: u8, over: usize) -> Parcel {
        Parcel::new(&vec![tag; Batch::LIMIT.saturating_add(over)]).unwrap()
    }

    fn size(parcel: &Parcel) -> u64 {
        u64::from(parcel.named().size())
    }

    fn give(lanes: &mut Lanes, lane: Lane, given: impl Into<Given>) {
        lanes.give(Laned::new(lane, given));
    }

    /// The tags of the commands that go with the next block, in order.
    fn along(lanes: &mut Lanes, room: u64) -> Vec<u8> {
        match lanes.lade(room) {
            Load::Along(batch) => batch
                .commands()
                .map(|command| command.as_bytes()[0])
                .collect(),
            Load::Apart(parcel) => panic!("a parcel goes: {:?}", parcel.named()),
        }
    }

    /// Gives `lane` as many commands, each `tag`, as fill a batch.
    fn give_batch(lanes: &mut Lanes, lane: Lane, tag: u8) {
        for _ in 0..4 {
            give(lanes, lane, command(tag, Section::LIMIT));
        }
    }

    fn count(tags: &[u8], tag: u8) -> usize {
        tags.split(|each| *each == tag).count().saturating_sub(1)
    }

    #[test]
    fn the_commands_of_one_lane_go_in_the_order_they_came() {
        let mut lanes = Lanes::default();
        assert!(lanes.is_empty() && !lanes.holds(Lane::Node));
        for tag in 0..5 {
            give(&mut lanes, Lane::Node, command(tag, Section::LIMIT));
        }
        assert!(lanes.holds(Lane::Node) && !lanes.holds(SHOP));
        assert_eq!(along(&mut lanes, BATCH), [0, 1, 2, 3]);
        assert!(!lanes.is_empty());
        assert_eq!(along(&mut lanes, BATCH - 1), [0; 0], "no room");
        assert_eq!(along(&mut lanes, BATCH), [4]);
        assert!(lanes.is_empty() && !lanes.holds(Lane::Node));
        assert_eq!(along(&mut lanes, BATCH), [0; 0]);
    }

    #[test]
    fn a_busy_lane_leaves_the_others_their_shares() {
        let mut lanes = Lanes::default();
        for _ in 0..1000 {
            give(&mut lanes, SHOP, command(1, PART));
        }
        // One block goes before the others come.
        assert_eq!(count(&along(&mut lanes, u64::MAX), 1), 256);
        give(&mut lanes, GAME, command(2, PART));
        for _ in 0..100 {
            give(&mut lanes, Lane::Strangers, command(3, 2 * PART));
        }
        let next = along(&mut lanes, u64::MAX);
        assert_eq!(count(&next, 2), 1, "it waits for none of the others");
        // The rest is halved by bytes, not by commands.
        assert!(count(&next, 1).abs_diff(128) <= 2, "{next:?}");
        assert!(count(&next, 3).abs_diff(64) <= 1, "{next:?}");
    }

    #[test]
    fn an_idle_lane_saves_up_no_claim_to_later_blocks() {
        let mut lanes = Lanes::default();
        for _ in 0..2000 {
            give(&mut lanes, SHOP, command(1, PART));
        }
        for _ in 0..4 {
            assert_eq!(count(&along(&mut lanes, u64::MAX), 1), 256);
        }
        for _ in 0..512 {
            give(&mut lanes, GAME, command(2, PART));
        }
        let next = along(&mut lanes, u64::MAX);
        assert!(count(&next, 2).abs_diff(128) <= 1, "{next:?}");
    }

    #[test]
    fn a_lane_that_ran_empty_is_still_charged_for_what_it_took() {
        let mut lanes = Lanes::default();
        let long = parcel(1, 1);
        for _ in 0..1000 {
            give(&mut lanes, GAME, command(2, PART));
        }
        give(&mut lanes, SHOP, long.clone());
        assert_eq!(lanes.lade(u64::MAX), Load::Apart(long.clone()));
        // It gives its next only now: the other goes first, for as many
        // bytes.
        give(&mut lanes, SHOP, long.clone());
        assert_eq!(count(&along(&mut lanes, u64::MAX), 2), 256);
        assert_eq!(count(&along(&mut lanes, u64::MAX), 2), 256);
        assert_eq!(lanes.lade(u64::MAX), Load::Apart(long));
    }

    #[test]
    fn once_nothing_waits_all_start_level_again() {
        let mut lanes = Lanes::default();
        let long = parcel(1, 1);
        give(&mut lanes, SHOP, long.clone());
        assert_eq!(lanes.lade(u64::MAX), Load::Apart(long));
        assert!(lanes.queues.is_empty(), "none is kept");
        for _ in 0..256 {
            give(&mut lanes, SHOP, command(1, PART));
            give(&mut lanes, GAME, command(2, PART));
        }
        assert_eq!(count(&along(&mut lanes, u64::MAX), 1), 128);
    }

    #[test]
    fn a_lane_is_let_go_once_the_others_caught_up() {
        let mut lanes = Lanes::default();
        give(&mut lanes, SHOP, command(1, Section::LIMIT));
        give_batch(&mut lanes, GAME, 2);
        assert_eq!(along(&mut lanes, u64::MAX), [1, 2, 2, 2]);
        assert_eq!(lanes.queues.len(), 1);
        give(&mut lanes, SHOP, command(1, Section::LIMIT));
        give_batch(&mut lanes, GAME, 2);
        assert_eq!(along(&mut lanes, u64::MAX), [1, 2, 2, 2]);
        assert_eq!(lanes.queues.len(), 1);
    }

    #[test]
    fn a_parcel_goes_once_the_commands_before_it_have_and_a_block_has_room() {
        let mut lanes = Lanes::default();
        let (first, second) = (parcel(8, 1), parcel(9, 2));
        give(&mut lanes, Lane::Node, command(1, 9));
        give(&mut lanes, Lane::Node, first.clone());
        give(&mut lanes, Lane::Node, second.clone());
        give_batch(&mut lanes, Lane::Node, 2);
        assert_eq!(
            along(&mut lanes, u64::MAX),
            [1, 2, 2, 2],
            "it was given before"
        );
        // A command given after a parcel goes before it when there is room
        // for that alone.
        assert_eq!(along(&mut lanes, size(&first).saturating_sub(1)), [2]);
        give(&mut lanes, Lane::Node, command(3, 9));
        assert_eq!(lanes.lade(size(&first)), Load::Apart(first.clone()));
        assert!(lanes.holds(Lane::Node), "the last command");
        assert_eq!(along(&mut lanes, size(&first)), [3], "a byte longer");
        assert!(!lanes.is_empty() && !lanes.holds(Lane::Node));
        assert_eq!(lanes.lade(size(&second)), Load::Apart(second));
        assert!(lanes.is_empty());
    }

    #[test]
    fn a_parcel_passes_those_that_wait_for_more_room() {
        let mut lanes = Lanes::default();
        let (long, less) = (parcel(8, 9), parcel(9, 1));
        give(&mut lanes, SHOP, long);
        give(&mut lanes, GAME, less.clone());
        assert_eq!(lanes.lade(size(&less)), Load::Apart(less));
    }

    #[test]
    fn a_parcel_others_leave_no_room_for_gets_it_in_the_end() {
        let mut lanes = Lanes::default();
        let long = parcel(9, Batch::LIMIT);
        give(&mut lanes, SHOP, long.clone());
        for _ in 0..4096 {
            give(&mut lanes, GAME, command(2, PART));
        }
        // Twice a batch, and what the last command counts for.
        let went: Vec<usize> = (0..5)
            .map(|_| count(&along(&mut lanes, size(&long).saturating_sub(1)), 2))
            .collect();
        assert_eq!(went, [256, 256, 256, 0, 0]);
        assert_eq!(lanes.lade(size(&long)), Load::Apart(long));
        assert_eq!(count(&along(&mut lanes, u64::MAX), 2), 256);
    }

    #[test]
    fn what_a_block_that_never_commits_carried_goes_before_the_rest() {
        let mut lanes = Lanes::default();
        let (long, other) = (parcel(8, 1), parcel(9, 1));
        give(&mut lanes, SHOP, command(5, 9));
        give(&mut lanes, SHOP, other.clone());
        // Three blocks, the latest first.
        lanes.restore(&[command(3, 9)], None);
        lanes.restore(&[], Some(long.clone()));
        lanes.restore(&vec![command(2, Section::LIMIT); 4], None);
        lanes.restore(&[command(1, 9)], None);
        assert!(lanes.holds(GAME), "whichever lane it was of");
        assert_eq!(along(&mut lanes, u64::MAX), [1, 2, 2, 2]);
        assert_eq!(along(&mut lanes, u64::MAX), [2, 3, 5]);
        assert_eq!(lanes.lade(u64::MAX), Load::Apart(long));
        assert!(!lanes.is_empty() && !lanes.holds(SHOP));
        assert_eq!(lanes.lade(u64::MAX), Load::Apart(other));
        lanes.restore(&[command(1, 9)], None);
        assert!(!lanes.is_empty());
    }

    /// The tags of the commands sealed since the last such call, a section
    /// each.
    fn sealed(lanes: &mut Lanes) -> Vec<Vec<u8>> {
        let sealed = lanes.seal();
        let tags = |section: &Section| {
            let commands = section.commands().iter();
            commands.map(|command| command.as_bytes()[0]).collect()
        };
        let all = sealed.laden().iter().chain(sealed.next());
        all.map(tags).collect()
    }

    #[test]
    fn commands_are_sealed_once_they_fill_a_section_and_go_with_the_next_block() {
        let mut lanes = Lanes::default();
        let half = Section::FULL >> 1;
        give(&mut lanes, SHOP, command(1, half));
        give(&mut lanes, SHOP, command(2, half - 1));
        assert_eq!(sealed(&mut lanes), [[0; 0]; 0], "a byte is missing");
        give(&mut lanes, SHOP, command(3, 9));
        assert_eq!(sealed(&mut lanes), [[1, 2, 3]]);
        assert!(!lanes.is_empty() && lanes.holds(GAME), "they wait yet");
        give(&mut lanes, SHOP, command(4, 9));
        assert_eq!(sealed(&mut lanes), [[0; 0]; 0], "each counts once");
        assert_eq!(along(&mut lanes, BATCH - 1), [0; 0], "no room");
        assert_eq!(along(&mut lanes, BATCH), [1, 2, 3, 4]);
        assert_eq!(sealed(&mut lanes), [[4]], "what went in the end");
        assert!(lanes.is_empty() && !lanes.holds(SHOP));
        assert_eq!(lanes.loose, 0);
    }

    #[test]
    fn no_more_is_sealed_than_a_block_carries() {
        let mut lanes = Lanes::default();
        for tag in 0..32 {
            give(&mut lanes, SHOP, command(tag, Section::FULL));
        }
        // The last may be as long as a section is at most.
        assert_eq!(sealed(&mut lanes).len(), 13);
        assert_eq!(along(&mut lanes, BATCH).len(), 16);
        assert_eq!(sealed(&mut lanes).len(), 16, "3 with the block");
    }

    #[test]
    fn nothing_is_sealed_while_a_parcel_is_to_go() {
        let mut lanes = Lanes::default();
        let long = parcel(9, 1);
        give(&mut lanes, SHOP, command(1, Section::FULL));
        give(&mut lanes, SHOP, long.clone());
        give(&mut lanes, SHOP, command(2, Section::FULL));
        assert_eq!(sealed(&mut lanes), [[1]], "it was given before");
        assert_eq!(along(&mut lanes, u64::MAX), [1], "a block carries one kind");
        assert_eq!(lanes.lade(u64::MAX), Load::Apart(long));
        assert_eq!(sealed(&mut lanes), [[2]]);
    }

    #[test]
    fn what_is_sealed_waits_behind_what_comes_back() {
        let mut lanes = Lanes::default();
        give(&mut lanes, SHOP, command(3, Section::FULL));
        assert_eq!(sealed(&mut lanes), [[3]]);
        give(&mut lanes, SHOP, command(4, 9));
        lanes.restore(&[command(1, 9), command(2, 9)], None);
        assert_eq!(sealed(&mut lanes), [[1, 2, 3]]);
        assert_eq!(along(&mut lanes, u64::MAX), [1, 2, 3, 4]);
        assert_eq!(lanes.loose, 0);
    }

    proptest! {
        #![proptest_config(ProptestConfig {
            cases: 64,
            max_shrink_time: 10_000,
            ..ProptestConfig::default()
        })]

        /// Between two lanes that never run empty, the bytes that went differ by
        /// no more than the longest command; and all goes in the end, each
        /// lane's in order.
        #[test]
        fn busy_lanes_take_the_same_and_all_goes(
            lens in proptest::collection::vec((20_480_usize..40_960, 20_480_usize..40_960), 120..128),
        ) {
            let mut lanes = Lanes::default();
            for (at, (one, other)) in lens.iter().enumerate() {
                let tag = u8::try_from(at).unwrap();
                give(&mut lanes, SHOP, command(tag, *one));
                give(&mut lanes, GAME, command(tag | 128, *other));
            }
            let (mut shop, mut game) = (Vec::new(), Vec::new());
            for block in 0..256_usize {
                if lanes.is_empty() {
                    break;
                }
                for tag in along(&mut lanes, u64::MAX) {
                    let went = if tag < 128 { &mut shop } else { &mut game };
                    went.push(tag & 127);
                }
                let took = |went: &[u8], each: Vec<usize>| -> usize {
                    each.iter().take(went.len()).sum()
                };
                if block == 0 {
                    let one = took(&shop, lens.iter().map(|(one, _)| *one).collect());
                    let other = took(&game, lens.iter().map(|(_, other)| *other).collect());
                    prop_assert!(one.abs_diff(other) <= 40_960, "{one} and {other}");
                }
            }
            let all: Vec<u8> = (0..lens.len()).map(|at| u8::try_from(at).unwrap()).collect();
            prop_assert!(lanes.is_empty());
            prop_assert_eq!(&shop, &all);
            prop_assert_eq!(&game, &all);
        }
    }

    #[test]
    fn what_a_block_carries_past_the_lanes_goes_to_the_others_once() {
        let mut lanes = Lanes::default();
        let batch = Batch::fill(&mut [command(1, PART)].into());
        lanes.send(&batch);
        let sealed = lanes.seal();
        assert_eq!((sealed.laden(), sealed.next()), (batch.sections(), &[][..]));
        assert_eq!(lanes.seal(), Sealed::default());
    }
}
