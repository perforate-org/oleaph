//! Commands applied in several threads, and to the same end as one after
//! another.
//!
//! The keys are parted into lanes, spans side by side, each with about as
//! many of the commands, and each lane applies those whose keys all lie in
//! it, in their order, in a thread of its own. Then the lanes are made one
//! again. How many there are and where they part shows in nothing the state
//! holds, so each replica may choose for itself.
//!
//! Three things keep the outcome the same:
//!
//! - A command's version is its place among them, whatever became of those
//!   before it, and what it forgets and marks goes by its version alone.
//! - A command that names keys of several lanes, or one that such a command
//!   before it names, waits: once the lanes are one again, those that waited
//!   apply in their order. None of them names a key that a command after it
//!   changed.
//! - A command whose outcome depends on more than the keys it names, or on
//!   which versions were made before it, applies alone, after all those before
//!   it and before those after.

use std::collections::BTreeSet;
use std::num::NonZeroUsize;
use std::ops::Bound;

use crate::across::Deadline;
use crate::command::install::Writers;
use crate::command::kept::Procedures;
use crate::command::kept::running::chance::Chance;
use crate::command::kept::usage::charge::OBJECTS;
use crate::command::script::{Op, Script, Watch};
use crate::command::txn::{KeyRange, KvOp, ReadSet, WriteBatch};
use crate::command::{Command, OfKeys};
use crate::group::APPS;
use crate::outcome::Outcome;
use crate::span::{End, Span};
use crate::state::holding::charges::Charges;
use crate::state::medium::{Due, Lanes};
use crate::state::{KvStateOn, Noted};
use crate::version::Version;

/// The fewest commands worth a lane of their own, and the fewest keys to forget
/// versions of: with fewer, parting the keys and making them one again takes
/// as long as is won (`benches/lanes.rs`). Tests make do with less.
const FEW: usize = if cfg!(test) { 16 } else { 160 };

/// How many keys for each lane are looked at to part them.
const SAMPLED: usize = 64;

/// What is told of the changes commands make, by several threads each to its
/// own.
pub trait Notes: Default + Send {
    /// Takes note of `noted`.
    fn note(&mut self, noted: Noted<'_>);

    /// Takes in what `later` was told: of other keys, or after it was.
    fn join(&mut self, later: Self);
}

/// Both are told all.
impl<A: Notes, B: Notes> Notes for (A, B) {
    fn note(&mut self, noted: Noted<'_>) {
        self.0.note(noted);
        self.1.note(noted);
    }

    fn join(&mut self, later: Self) {
        self.0.join(later.0);
        self.1.join(later.1);
    }
}

/// A command and its version, with its place among those given.
type Placed = (usize, Version, Command);

/// Where a command applies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Place {
    /// In the lane of this number, among the others.
    Lane(usize),
    /// On the keys of them all, after the lanes.
    After,
}

/// What a lane came to.
struct Ran<M, N> {
    keys: M,
    due: Due,
    /// The last version it made, if it made one.
    made: Option<Version>,
    outcomes: Vec<(usize, Outcome)>,
    notes: N,
}

/// The keys named by the commands that wait for the lanes.
#[derive(Debug, Default)]
struct Waiting<'c> {
    points: BTreeSet<&'c [u8]>,
    spans: Vec<Span>,
}

impl<M: Lanes> KvStateOn<M> {
    /// Applies `commands`, each at its version, which grow from above the
    /// state's, and at `moment`, in up to `hands` threads: to the same end as
    /// [`KvState::apply_owing`](crate::state::KvState::apply_owing) of each in turn.
    /// It gives the outcome of each, and tells `notes` of the changes: of one
    /// key in the order they were made.
    ///
    /// # Errors
    ///
    /// When the medium fails: see [`KvStateOn`].
    pub fn apply_apart<N: Notes>(
        &mut self,
        moment: Deadline,
        commands: Vec<(Version, Command)>,
        hands: NonZeroUsize,
        notes: &mut N,
    ) -> Result<Vec<Outcome>, M::Error> {
        let mut outcomes = Vec::with_capacity(commands.len());
        let mut left = commands.into_iter();
        while !left.as_slice().is_empty() {
            let apart = self.apart(moment, left.as_slice());
            let lanes = hands.get().min(apart.checked_div(FEW).unwrap_or(0));
            if lanes > 1 {
                let some = left.by_ref().take(apart).collect();
                outcomes.append(&mut self.apply_in_lanes(moment, some, lanes, notes)?);
            } else {
                // With the one that is to apply alone, if there is one.
                let some = left.by_ref().take(apart.saturating_add(1)).collect();
                outcomes.append(&mut self.apply_in_turn(moment, some, notes)?);
            }
        }
        Ok(outcomes)
    }

    /// Applies `commands` one after another.
    fn apply_in_turn<N: Notes>(
        &mut self,
        moment: Deadline,
        commands: Vec<(Version, Command)>,
        notes: &mut N,
    ) -> Result<Vec<Outcome>, M::Error> {
        let outcomes = commands.into_iter().map(|(version, command)| {
            self.apply_owing((version, moment), command, |change| notes.note(change))
        });
        outcomes.collect()
    }

    /// Forgets versions as [`KvState::forget_owed`](crate::state::KvState::forget_owed)
    /// does, in up to `hands` threads.
    ///
    /// # Errors
    ///
    /// When the medium fails: see [`KvStateOn`].
    pub fn forget_apart<N: Notes>(
        &mut self,
        hands: NonZeroUsize,
        notes: &mut N,
    ) -> Result<(), M::Error> {
        let forgetting = self.forgetting();
        let reached = if hands.get() > 1 {
            self.due.learn(&self.keys)?;
            self.due.take(forgetting, FEW.saturating_mul(2))
        } else {
            Vec::new()
        };
        if reached.is_empty() {
            return self.forget_owed(|change| notes.note(change));
        }
        let lanes = hands.get().min(reached.len().div_ceil(FEW));
        let cuts = cuts(sampled(&reached, lanes).map(Vec::as_slice), lanes);
        let mut parts = self.part(&cuts);
        for key in reached {
            if let Some(lane) = parts.get_mut(lane_of(&cuts, &key)) {
                lane.due.put(key, forgetting);
            }
        }
        let ran = oleaph_hands::split(parts, hands, |mut state| {
            let mut told = N::default();
            state.forget_owed(|change| told.note(change))?;
            Ok(Ran {
                keys: state.keys,
                due: state.due,
                made: None,
                outcomes: Vec::new(),
                notes: told,
            })
        })?;
        let _outcomes = self.unite(ran, notes)?;
        Ok(())
    }

    /// How many of the first of `commands` may apply in lanes at `moment`:
    /// none when the first is to apply alone.
    fn apart(&self, moment: Deadline, commands: &[(Version, Command)]) -> usize {
        // The first to move the clock on makes a version whatever becomes of
        // it.
        if !self.clock.is_settled(moment) || self.writers() != Writers::Anyone {
            return 0;
        }
        // How far back a command reads and forgets goes by the bytes those
        // before it wrote over.
        if self.lookback.limit().is_some() {
            return 0;
        }
        let last = commands.last().map_or(self.version, |(last, _)| *last);
        let oldest = self.lookback.horizon(last);
        // One readable, or not, whichever versions those before it make.
        let may = |command: &Command| {
            let readable = |at| oldest <= at && at <= self.version;
            apart(command).is_some_and(|command| command.read_at().is_none_or(readable))
        };
        commands
            .iter()
            .take_while(|(_, command)| may(command))
            .count()
    }

    /// Applies `commands` as [`KvStateOn::apply_apart`] does, all of which
    /// may, in `lanes` threads.
    fn apply_in_lanes<N: Notes>(
        &mut self,
        moment: Deadline,
        commands: Vec<(Version, Command)>,
        lanes: usize,
        notes: &mut N,
    ) -> Result<Vec<Outcome>, M::Error> {
        let cuts = {
            let lowest = sampled(&commands, lanes).filter_map(|(_, command)| points(command).min());
            cuts(lowest, lanes)
        };
        let places = places(&commands, &cuts);
        let mut waiting = Vec::new();
        let mut of_lanes: Vec<Vec<Placed>> = Vec::new();
        of_lanes.resize_with(cuts.len().saturating_add(1), Vec::new);
        for ((at, place), (version, command)) in places.into_iter().enumerate().zip(commands) {
            let queue = match place {
                Place::Lane(lane) => of_lanes.get_mut(lane).unwrap_or(&mut waiting),
                Place::After => &mut waiting,
            };
            queue.push((at, version, command));
        }
        let hands = NonZeroUsize::new(lanes).unwrap_or(NonZeroUsize::MIN);
        let tasks = self.part(&cuts).into_iter().zip(of_lanes).collect();
        let ran = oleaph_hands::split(tasks, hands, |(state, own)| state.run_lane(moment, own))?;
        let mut outcomes = self.unite(ran, notes)?;
        if !waiting.is_empty() {
            let whole = self.part(&[]).into_iter();
            let after = whole.map(|state| state.run_lane(moment, waiting.split_off(0)));
            let after = after.collect::<Result<_, _>>()?;
            outcomes.append(&mut self.unite(after, notes)?);
        }
        // Those of each lane are in order.
        outcomes.sort_by_key(|(at, _)| *at);
        Ok(outcomes.into_iter().map(|(_, outcome)| outcome).collect())
    }

    /// Applies `commands` to this, a lane.
    fn run_lane<N: Notes>(
        mut self,
        moment: Deadline,
        commands: Vec<Placed>,
    ) -> Result<Ran<M, N>, M::Error> {
        let mut notes = N::default();
        let mut made = None;
        let mut outcomes = Vec::with_capacity(commands.len());
        for (at, version, command) in commands {
            // What the commands before it made of its keys is not after this,
            // whichever lane made it.
            self.version = Version::new(version.get().saturating_sub(1));
            let stamp = (version, moment);
            let outcome = self.apply_owing(stamp, command, |change| notes.note(change))?;
            outcomes.push((at, outcome));
            if self.version == version {
                made = Some(version);
            }
        }
        Ok(Ran {
            keys: self.keys,
            due: self.due,
            made,
            outcomes,
            notes,
        })
    }

    /// Moves its keys into lanes, parted before each of `cuts`: states that
    /// apply commands on their keys as it does, but hold nothing else of it.
    fn part(&mut self, cuts: &[Vec<u8>]) -> Vec<Self> {
        let lanes = self.keys.part(cuts).into_iter();
        lanes
            .map(|keys| Self {
                keys,
                version: self.version,
                lookback: self.lookback.clone(),
                clock: self.clock.clone(),
                locks: self.locks.aside(),
                procedures: Procedures::default(),
                transit: self.transit.aside(),
                held: self.held,
                due: Due::none(),
                charges: Charges::Apart,
                chance: Chance::Call,
            })
            .collect()
    }

    /// Takes back the keys of the lanes that `ran`, and gives what became of
    /// their commands.
    ///
    /// # Errors
    ///
    /// When the medium cannot read a key.
    fn unite<N: Notes>(
        &mut self,
        ran: Vec<Ran<M, N>>,
        notes: &mut N,
    ) -> Result<Vec<(usize, Outcome)>, M::Error> {
        let mut outcomes = Vec::new();
        let mut keys = Vec::with_capacity(ran.len());
        let mut made = None;
        for mut lane in ran {
            keys.push(lane.keys);
            self.due.join(&lane.due);
            outcomes.append(&mut lane.outcomes);
            notes.join(lane.notes);
            made = made.max(lane.made);
        }
        self.keys.unite(keys)?;
        if let Some(made) = made {
            // Those that waited may all be before what a lane made.
            self.version = self.version.max(made);
            let horizon = self.forgetting().horizon();
            let forgot = |marked| notes.note(Noted::Moment(marked));
            let _same = self.clock.mark(self.version, horizon, forgot);
        }
        Ok(outcomes)
    }
}

impl<'c> Waiting<'c> {
    /// Whether `command`, which names `spans`, names a key that one of these
    /// does.
    fn meets(&self, command: &Command, spans: &[Span]) -> bool {
        let is_named = |point: &[u8]| {
            self.points.contains(point) || self.spans.iter().any(|span| span.contains(point))
        };
        let holds_named = |span: &Span| {
            let bounds = (Bound::Included(span.start()), span.end().bound());
            self.points.range::<[u8], _>(bounds).next().is_some()
                || self.spans.iter().any(|other| other.overlaps(span))
        };
        points(command).any(is_named) || spans.iter().any(holds_named)
    }

    /// Has `command`, which names `spans`, wait too.
    fn add(&mut self, command: &'c Command, spans: Vec<Span>) {
        self.points.extend(points(command));
        self.spans.extend(spans);
    }
}

/// Where each of `commands` applies, with lanes parted at `cuts`.
fn places(commands: &[(Version, Command)], cuts: &[Vec<u8>]) -> Vec<Place> {
    let mut waiting = Waiting::default();
    let mut placed = Vec::with_capacity(commands.len());
    for (_, command) in commands {
        let spans = command.of_keys().map_or_else(Vec::new, OfKeys::spans);
        let place = match lane_for(command, &spans, cuts) {
            Some(lane) if !waiting.meets(command, &spans) => Place::Lane(lane),
            _ => {
                waiting.add(command, spans);
                Place::After
            }
        };
        placed.push(place);
    }
    placed
}

/// The lane that holds every key `command`, which names `spans`, names, if
/// one does: the first for one that names none.
fn lane_for(command: &Command, spans: &[Span], cuts: &[Vec<u8>]) -> Option<usize> {
    let from = spans.iter().map(|span| lane_of(cuts, span.start()));
    let to = spans.iter().map(|span| match span.end() {
        End::Before(end) => cuts.partition_point(|cut| cut < end),
        End::Unbounded => cuts.len(),
    });
    let points = points(command).map(|point| lane_of(cuts, point));
    let mut lanes = points.chain(from).chain(to);
    let first = lanes.next().unwrap_or(0);
    lanes.all(|lane| lane == first).then_some(first)
}

/// The lane that holds `key`, with lanes parted at `cuts`.
fn lane_of(cuts: &[Vec<u8>], key: &[u8]) -> usize {
    cuts.partition_point(|cut| cut.as_slice() <= key)
}

/// Some of `all`, enough to part `lanes` lanes by.
fn sampled<T>(all: &[T], lanes: usize) -> impl Iterator<Item = &T> {
    let step = all.len().checked_div(lanes.saturating_mul(SAMPLED));
    all.iter().step_by(step.unwrap_or(0).max(1))
}

/// Where to part `lanes` lanes, or fewer, so that about as many of `keys` lie
/// in each.
fn cuts<'k>(keys: impl Iterator<Item = &'k [u8]>, lanes: usize) -> Vec<Vec<u8>> {
    let mut keys: Vec<_> = keys.collect();
    keys.sort_unstable();
    let shares = (1..lanes).filter_map(|lane| lane.saturating_mul(keys.len()).checked_div(lanes));
    let mut cuts: Vec<_> = shares.filter_map(|at| keys.get(at).copied()).collect();
    cuts.dedup();
    // Nothing would lie before the first.
    cuts.retain(|cut| keys.first().is_some_and(|first| first < cut));
    cuts.into_iter().map(<[u8]>::to_vec).collect()
}

/// `command`, if what becomes of it depends on nothing but the keys it names
/// and the version it read them at, and it changes nothing else: not what an
/// app is charged for.
fn apart(command: &Command) -> Option<OfKeys<'_>> {
    let is_charged = |key: &[u8]| key.starts_with(APPS) || key.starts_with(OBJECTS);
    let spans_charged =
        |span: &Span| is_charged(span.start()) || span.contains(APPS) || span.contains(OBJECTS);
    let of_keys = command.of_keys()?;
    let charged = of_keys.points().any(is_charged) || of_keys.spans().iter().any(spans_charged);
    (!charged).then_some(of_keys)
}

/// The keys `command` names one by one.
fn points(command: &Command) -> impl Iterator<Item = &[u8]> {
    command.of_keys().into_iter().flat_map(OfKeys::points)
}

impl<'c> OfKeys<'c> {
    /// The version it read keys at, if it goes by one.
    fn read_at(self) -> Option<Version> {
        match self {
            Self::Writes(_) => None,
            Self::Txn(transaction) => Some(transaction.read_at()),
            Self::Script(script) => script.watch().map(Watch::at),
        }
    }

    /// The keys it names one by one.
    fn points(self) -> impl Iterator<Item = &'c [u8]> {
        let (batch, reads, script) = match self {
            Self::Writes(batch) => (Some(batch), None, None),
            Self::Txn(transaction) => (Some(transaction.writes()), Some(transaction.reads()), None),
            Self::Script(script) => (None, None, Some(script)),
        };
        let written = batch.into_iter().flat_map(WriteBatch::ops).map(KvOp::key);
        let read = reads.into_iter().flat_map(ReadSet::keys);
        let run = script.into_iter().flat_map(Script::keys);
        written.chain(read.map(Vec::as_slice)).chain(run)
    }

    /// The spans whose every key it names.
    fn spans(self) -> Vec<Span> {
        let of = |range: &KeyRange| Span::between(range.start(), range.end());
        match self {
            Self::Writes(_) => Vec::new(),
            Self::Txn(transaction) => transaction.reads().ranges().iter().filter_map(of).collect(),
            Self::Script(script) => {
                let members = script.ops().iter().flat_map(Op::clears);
                members.filter_map(|members| of(&members.range())).collect()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::ops::Bound::{self, Excluded, Included, Unbounded};

    use super::{Place, apart, cuts, lane_for, places, sampled};
    use crate::command::txn::{KeyRange, ReadSet, Transaction, WriteBatch};
    use crate::command::{Command, OfKeys};
    use crate::version::Version;

    fn put(keys: &[&str]) -> Command {
        let none = WriteBatch::new();
        Command::Kv(keys.iter().fold(none, |batch, key| batch.put(*key, "1")))
    }

    /// One that reads what lies between `start` and `end`.
    fn scan(start: Bound<&[u8]>, end: Bound<&[u8]>) -> Command {
        let reads = ReadSet::new(BTreeSet::default(), vec![KeyRange::new(start, end)]);
        Command::Txn(Transaction::new(Version::ZERO, reads, WriteBatch::new()))
    }

    fn parted() -> [Vec<u8>; 2] {
        [b"h".to_vec(), b"p".to_vec()]
    }

    #[test]
    fn a_command_is_of_the_lane_that_holds_all_it_names() {
        let lane = |command: Command| {
            let spans = command.of_keys().map_or_else(Vec::new, OfKeys::spans);
            lane_for(&command, &spans, &parted())
        };
        assert_eq!(lane(put(&[])), Some(0));
        assert_eq!(lane(put(&["a", "g"])), Some(0));
        assert_eq!(lane(put(&["h"])), Some(1));
        assert_eq!(lane(put(&["z"])), Some(2));
        assert_eq!(lane(put(&["a", "h"])), None);
        assert_eq!(lane(scan(Included(b"a"), Excluded(b"h"))), Some(0));
        assert_eq!(lane(scan(Included(b"a"), Included(b"h"))), None);
        assert_eq!(lane(scan(Included(b"h"), Excluded(b"p"))), Some(1));
        assert_eq!(lane(scan(Included(b"h"), Unbounded)), None);
        assert_eq!(lane(scan(Included(b"p"), Unbounded)), Some(2));
    }

    #[test]
    fn what_names_a_key_of_one_that_waits_waits() {
        let commands = [
            put(&["b"]),
            put(&["a", "z"]),
            put(&["a"]),
            put(&["b"]),
            scan(Included(b"x"), Unbounded),
            put(&["y"]),
            scan(Included(b"q"), Excluded(b"x")),
        ];
        let commands = commands.map(|command| (Version::ZERO, command));
        let (lane, after) = (Place::Lane, Place::After);
        assert_eq!(
            places(&commands, &parted()),
            [lane(0), after, after, lane(0), after, after, lane(2)]
        );
    }

    #[test]
    fn what_an_app_is_charged_for_is_not_apart() {
        let is_apart = |command: Command| apart(&command).is_some();
        assert!(is_apart(put(&["a"])));
        assert!(!is_apart(put(&["a", "app/shop/a"])));
        assert!(!is_apart(put(&["objects/a"])));
        assert!(!is_apart(scan(Included(b"n"), Excluded(b"p"))));
        assert!(!is_apart(scan(
            Included(b"objects/a"),
            Included(b"objects/b")
        )));
        assert!(!is_apart(scan(Included(b"a"), Excluded(b"b"))));
        assert!(is_apart(scan(Included(b"x"), Unbounded)));
        assert!(!is_apart(scan(Unbounded, Unbounded)));
        assert!(!is_apart(scan(
            Included(b"app/shop/"),
            Included(b"app/shop/b")
        )));
    }

    #[test]
    fn lanes_part_where_as_many_keys_lie_in_each() {
        let keys: Vec<[u8; 1]> = (0..100_u8).rev().map(|key| [key]).collect();
        let of = |lanes| cuts(keys.iter().map(<[u8; 1]>::as_slice), lanes);
        assert_eq!(of(4), [[25], [50], [75]]);
        assert!(of(1).is_empty());
        let same = [b"a".as_slice(), b"a", b"a", b"b"];
        assert_eq!(cuts(same.into_iter(), 4), [b"b"], "none before the first");
        assert_eq!(sampled(&keys, 2).count(), 100, "each of a few");
        let many = [0; 1000];
        assert_eq!(sampled(&many, 2).count(), 143, "one in seven of many");
    }
}
