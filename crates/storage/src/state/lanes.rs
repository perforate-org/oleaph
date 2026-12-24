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
use std::panic::resume_unwind;
use std::thread;

use super::medium::{Due, Lanes};
use super::{KvStateOn, Noted};
use crate::across::Deadline;
use crate::command::Command;
use crate::command::install::Writers;
use crate::command::kept::Procedures;
use crate::command::kept::charge::OBJECTS;
use crate::command::script::Op;
use crate::command::txn::{KvOp, Transaction, WriteBatch};
use crate::group::APPS;
use crate::outcome::Outcome;
use crate::span::{End, Span};
use crate::version::Version;

/// The fewest commands worth a thread of their own.
const FEW: usize = 16;

/// The fewest keys to forget versions of worth a thread of their own.
const FEW_FORGOTTEN: usize = 32;

/// How many keys for each lane are looked at to part them.
const SAMPLED: usize = 32;

/// What is told of the changes commands make, by several threads each to its
/// own.
pub trait Notes: Default + Send {
    /// Takes note of `noted`.
    fn note(&mut self, noted: Noted<'_>);

    /// Takes in what `later` was told: of other keys, or after it was.
    fn join(&mut self, later: Self);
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
    state: KvStateOn<M>,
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
    /// [`KvState::apply_owing`](super::KvState::apply_owing) of each in turn.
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
                for (version, command) in left.by_ref().take(apart.saturating_add(1)) {
                    let noted = |noted: Noted<'_>| notes.note(noted);
                    outcomes.push(self.apply_owing((version, moment), command, noted)?);
                }
            }
        }
        Ok(outcomes)
    }

    /// Forgets versions as [`KvState::forget_owed`](super::KvState::forget_owed)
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
            self.due.take(forgetting, FEW_FORGOTTEN.saturating_mul(2))
        } else {
            Vec::new()
        };
        if reached.is_empty() {
            return self.forget_owed(|noted| notes.note(noted));
        }
        let lanes = hands.get().min(reached.len().div_ceil(FEW_FORGOTTEN));
        let cuts = cuts(sampled(&reached, lanes).map(Vec::as_slice), lanes);
        let mut lanes = self.part(&cuts);
        for key in reached {
            if let Some(lane) = lanes.get_mut(lane_of(&cuts, &key)) {
                lane.due.put(key, forgetting);
            }
        }
        let ran = in_threads(lanes, |mut state| {
            let mut notes = N::default();
            state.forget_owed(|noted| notes.note(noted))?;
            Ok(Ran {
                state,
                made: None,
                outcomes: Vec::new(),
                notes,
            })
        })?;
        let _outcomes = self.unite(ran, notes);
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
        let last = commands.last().map_or(self.version, |(last, _)| *last);
        let oldest = self.retention.horizon(last);
        // One readable, or not, whichever versions those before it make.
        let may = |command: &Command| {
            let read_at = read_at(command);
            is_apart(command) && read_at.is_none_or(|at| oldest <= at && at <= self.version)
        };
        let apart = commands.iter().take_while(|(_, command)| may(command));
        apart.count()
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
        let tasks = self.part(&cuts).into_iter().zip(of_lanes).collect();
        let ran = in_threads(tasks, |(state, commands)| state.run_lane(moment, commands))?;
        let mut outcomes = self.unite(ran, notes);
        if !waiting.is_empty() {
            let whole = self.part(&[]).into_iter();
            let ran = whole.map(|state| state.run_lane(moment, waiting.split_off(0)));
            let ran = ran.collect::<Result<_, _>>()?;
            outcomes.append(&mut self.unite(ran, notes));
        }
        outcomes.sort_unstable_by_key(|(at, _)| *at);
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
            let noted = |noted: Noted<'_>| notes.note(noted);
            outcomes.push((at, self.apply_owing((version, moment), command, noted)?));
            if self.version == version {
                made = Some(version);
            }
        }
        Ok(Ran {
            state: self,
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
                retention: self.retention,
                clock: self.clock.clone(),
                locks: self.locks.aside(),
                procedures: Procedures::EMPTY,
                transit: self.transit.aside(),
                held: self.held,
                due: Due::none(),
            })
            .collect()
    }

    /// Takes back the keys of the lanes that `ran`, and gives what became of
    /// their commands.
    fn unite<N: Notes>(&mut self, ran: Vec<Ran<M, N>>, notes: &mut N) -> Vec<(usize, Outcome)> {
        let mut outcomes = Vec::new();
        let mut keys = Vec::with_capacity(ran.len());
        let mut last = self.version;
        for mut lane in ran {
            keys.push(lane.state.keys);
            self.due.join(lane.state.due);
            outcomes.append(&mut lane.outcomes);
            notes.join(lane.notes);
            last = lane.made.map_or(last, |made| made.max(last));
        }
        self.keys.unite(keys);
        if last > self.version {
            self.version = last;
            let horizon = self.forgetting().horizon();
            let forgot = |marked| notes.note(Noted::Moment(marked));
            let _same = self.clock.mark(last, horizon, forgot);
        }
        outcomes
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
        !(self.points.is_empty() && self.spans.is_empty())
            && (points(command).any(is_named) || spans.iter().any(holds_named))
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
        let spans = spans(command);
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

/// Runs each of `tasks` in a thread of its own, the first in this one, and
/// gives what they came to in their order.
fn in_threads<T: Send, R: Send, E: Send>(
    tasks: Vec<T>,
    run: impl Fn(T) -> Result<R, E> + Sync,
) -> Result<Vec<R>, E> {
    let mut tasks = tasks.into_iter();
    let Some(first) = tasks.next() else {
        return Ok(Vec::new());
    };
    let run = &run;
    thread::scope(|scope| {
        let others: Vec<_> = tasks.map(|task| scope.spawn(move || run(task))).collect();
        let first = run(first);
        let others = others
            .into_iter()
            .map(|other| other.join().unwrap_or_else(|panic| resume_unwind(panic)));
        std::iter::once(first).chain(others).collect()
    })
}

/// Whether what becomes of `command` depends on nothing but the keys it names
/// and the version it read them at, and it changes nothing else: not what an
/// app is charged for.
fn is_apart(command: &Command) -> bool {
    let is_charged = |key: &[u8]| key.starts_with(APPS) || key.starts_with(OBJECTS);
    command.is_of_keys()
        && !points(command).any(is_charged)
        && !spans(command)
            .iter()
            .any(|span| is_charged(span.start()) || span.contains(APPS) || span.contains(OBJECTS))
}

/// The version `command` read keys at, if it goes by one.
fn read_at(command: &Command) -> Option<Version> {
    match command {
        Command::Txn(transaction) => Some(transaction.read_at()),
        Command::Script(script) => script.watch().map(|watch| watch.at()),
        _ => None,
    }
}

/// The keys `command` names one by one, if it is
/// [of keys](Command::is_of_keys).
fn points(command: &Command) -> impl Iterator<Item = &[u8]> {
    let (transaction, script) = match command {
        Command::Txn(transaction) => (Some(transaction), None),
        Command::Script(script) => (None, Some(script)),
        _ => (None, None),
    };
    let batch = match command {
        Command::Kv(batch) => Some(batch),
        _ => transaction.map(Transaction::writes),
    };
    let written = batch.into_iter().flat_map(WriteBatch::ops).map(KvOp::key);
    let read = transaction.into_iter().flat_map(|read| read.reads().keys());
    let run = script.into_iter().flat_map(|script| script.keys());
    written.chain(read.map(Vec::as_slice)).chain(run)
}

/// The spans whose every key `command` names, if it is
/// [of keys](Command::is_of_keys).
fn spans(command: &Command) -> Vec<Span> {
    let of = |range: &crate::command::txn::KeyRange| Span::between(range.start(), range.end());
    match command {
        Command::Txn(transaction) => transaction.reads().ranges().iter().filter_map(of).collect(),
        Command::Script(script) => {
            let members = script.ops().iter().flat_map(Op::clears);
            members.filter_map(|members| of(&members.range())).collect()
        }
        _ => Vec::new(),
    }
}
