//! What a leader keeps of its log from before its snapshot, for followers
//! that are still to catch up.

use std::collections::{BTreeSet, VecDeque};
use std::sync::Arc;

use super::config::Flow;
use crate::log::{Base, Entry, Log, Payload};
use crate::position::{Index, Position};

/// Names a stretch of the arrears, in the order of the log. No two of one
/// leader have the same.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub(crate) struct Lot(u64);

impl Lot {
    /// The one after `at` others.
    pub(crate) const fn nth(at: u64) -> Self {
        Self(at)
    }
}

/// What the driver is to do with stretches of the arrears on its shelf,
/// files that need not outlive the replica. It does so in order, and tells
/// what came of the first two.
#[derive(Debug, Clone)]
pub(crate) enum Stow {
    /// Put this one there ([`Arrears::stowed`]).
    Put(Lot, Arc<Log>),
    /// Read this one back ([`Arrears::fetched`]).
    Get(Lot),
    /// Remove all up to this one.
    DropThrough(Lot),
}

/// The shelf has not, or does not take, a stretch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Unshelved;

/// Whether the driver has a shelf, and room on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Shelf {
    #[default]
    Takes,
    /// It did not take a stretch: what is kept stays in memory until nothing
    /// is.
    Refuses,
}

/// Where the entries of a stretch are.
#[derive(Debug)]
enum Place {
    /// In memory alone.
    Here(Arc<Log>),
    /// In memory, and on their way to the shelf.
    Going(Arc<Log>),
    /// On the shelf alone.
    Shelved,
    /// On the shelf, and on their way back.
    Coming,
    /// On the shelf, and read back.
    Back(Arc<Log>),
}

impl Place {
    const fn log(&self) -> Option<&Arc<Log>> {
        match self {
            Self::Here(log) | Self::Going(log) | Self::Back(log) => Some(log),
            Self::Shelved | Self::Coming => None,
        }
    }
}

/// Entries that follow one another in the log.
#[derive(Debug)]
struct Stretch {
    base: Base,
    last: Index,
    bytes: usize,
    place: Place,
}

/// What the arrears have of the log after an index.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Kept<'a> {
    /// Entries in memory.
    Here(&'a Log),
    /// Entries on the shelf, in a stretch that starts there.
    Shelved(&'a Base),
}

/// The entries that a snapshot took the place of, as far as a follower may
/// ask for them yet: one that lags, or takes an earlier snapshot while the
/// leader goes on. Without them it would need the new snapshot, and by the
/// time it took that, the next.
///
/// It ends where the log starts, and is cut into stretches. Once those take
/// more memory than they may ([`Flow::resident`]), the ones that no follower
/// reads now go to the driver's shelf: a follower that takes a large image
/// may need more of the log after it than fits in memory.
///
/// None of it outlives the leader: one that starts again sends its snapshot.
/// What a follower is sent of it, a leader that had not put its snapshot in
/// their place yet would send it too, so `specs/raft/raft.qnt`, where each
/// leader does that when it likes, needs no word of it.
#[derive(Debug, Default)]
pub(crate) struct Arrears {
    /// In the order of the log, each where the one before it ends.
    stretches: VecDeque<Stretch>,
    /// The name of the first: those after it have the next ones.
    first: Lot,
    /// Those of them in memory, and the bytes they take.
    loaded: BTreeSet<Lot>,
    memory: usize,
    /// How many of these are on their way to the shelf, and leave memory soon.
    going: usize,
    shelf: Shelf,
    /// What the driver is to do next.
    stows: Vec<Stow>,
}

impl Arrears {
    /// Takes `gone`, the entries that went from the front of the log, which
    /// started at `base`: all that is left of them if a follower `needs` those
    /// after an index before their last.
    pub(crate) fn take(&mut self, base: Base, gone: Vec<Entry>, needs: Option<Index>, flow: Flow) {
        let start = base.last().index();
        let end = start.plus(gone.len());
        // A shelf that still writes as much as may be in memory does not keep
        // up with the log.
        if self.last().is_some_and(|last| last != start) || self.going > flow.behind() {
            self.clear();
        }
        if self.stretches.is_empty() && needs.is_none_or(|needs| Some(needs) >= end) {
            return;
        }
        for (from, entries) in cut(Log::new(base, gone), flow.lot()) {
            self.put(from, entries, flow.lot());
        }
    }

    /// Takes `entries`, which follow `base`: into its last stretch, if that
    /// has yet to come to `lot` bytes.
    fn put(&mut self, base: Base, entries: Vec<Entry>, lot: usize) {
        let weighs = entries.iter().map(Entry::weight);
        let bytes = weighs.fold(0, usize::saturating_add);
        self.memory = self.memory.saturating_add(bytes);
        if let Some(stretch) = self.stretches.back_mut()
            && stretch.bytes < lot
            && let Place::Here(log) = &mut stretch.place
            && let Some(log) = Arc::get_mut(log)
        {
            for entry in entries {
                stretch.last = log.push(entry);
            }
            stretch.bytes = stretch.bytes.saturating_add(bytes);
            return;
        }
        let log = Log::new(base.clone(), entries);
        let _new = self.loaded.insert(self.name(self.stretches.len()));
        self.stretches.push_back(Stretch {
            base,
            last: log.last_index(),
            bytes,
            place: Place::Here(Arc::new(log)),
        });
    }

    /// Lets go of what no follower needs: those that need any `need` what
    /// comes after an index. Of the rest, it has what follows each index in
    /// `reads` in memory, and the stretch after that, and moves others to the
    /// shelf as `flow` says. It lets go of all if they take too much memory
    /// even so, but for what is on its way there: the log may give more at
    /// once than may stay. Returns what the driver is to do next, in order.
    pub(crate) fn settle(
        &mut self,
        needs: Option<Index>,
        reads: &[Index],
        flow: Flow,
    ) -> Vec<Stow> {
        self.sort_out(needs, reads, flow);
        std::mem::take(&mut self.stows)
    }

    fn sort_out(&mut self, needs: Option<Index>, reads: &[Index], flow: Flow) {
        let Some(needs) = needs else {
            return self.clear();
        };
        let gone = self.stretches.partition_point(|had| had.last <= needs);
        self.drop_first(gone);
        let read: BTreeSet<usize> = reads
            .iter()
            .filter_map(|after| self.at(*after))
            .flat_map(|at| [at, at.saturating_add(1)])
            .collect();
        for at in &read {
            let name = self.name(*at);
            if let Some(stretch) = self.stretches.get_mut(*at)
                && matches!(stretch.place, Place::Shelved)
            {
                stretch.place = Place::Coming;
                self.stows.push(Stow::Get(name));
            }
        }
        if self.memory > flow.resident() {
            let read = read.into_iter().map(|at| self.name(at)).collect();
            self.unload(&read, flow);
        }
        if self.memory.saturating_sub(self.going) > flow.behind() {
            self.clear();
        }
    }

    /// Moves the stretches out of memory that are not among those `read`.
    fn unload(&mut self, read: &BTreeSet<Lot>, flow: Flow) {
        let unread: Vec<Lot> = self.loaded.difference(read).copied().collect();
        for name in unread {
            let Some(stretch) = find(&mut self.stretches, self.first, name) else {
                continue;
            };
            match &stretch.place {
                Place::Back(_) => {
                    stretch.place = Place::Shelved;
                    self.memory = self.memory.saturating_sub(stretch.bytes);
                    let _was = self.loaded.remove(&name);
                }
                Place::Here(log) if stretch.bytes >= flow.lot() && self.shelf == Shelf::Takes => {
                    let log = Arc::clone(log);
                    self.going = self.going.saturating_add(stretch.bytes);
                    stretch.place = Place::Going(Arc::clone(&log));
                    self.stows.push(Stow::Put(name, log));
                }
                Place::Here(_) | Place::Going(_) | Place::Shelved | Place::Coming => {}
            }
        }
    }

    /// Whether it keeps nothing, and wants nothing done.
    pub(crate) fn is_empty(&self) -> bool {
        self.stretches.is_empty() && self.stows.is_empty()
    }

    /// The shelf holds the stretch `name`, or the driver has no room on it for
    /// that, or none at all.
    pub(crate) fn stowed(&mut self, name: Lot, put: Result<(), Unshelved>) {
        match put {
            Ok(()) => {
                let _was = self.went(name, Place::Back);
            }
            Err(Unshelved) => {
                if self.went(name, Place::Here) {
                    self.shelf = Shelf::Refuses;
                }
            }
        }
    }

    /// Has the stretch `name`, which was on its way to the shelf, where `now`
    /// says. Returns whether it was.
    fn went(&mut self, name: Lot, now: impl FnOnce(Arc<Log>) -> Place) -> bool {
        let Some(stretch) = find(&mut self.stretches, self.first, name) else {
            return false;
        };
        let Place::Going(log) = &stretch.place else {
            return false;
        };
        stretch.place = now(Arc::clone(log));
        self.going = self.going.saturating_sub(stretch.bytes);
        true
    }

    /// The driver read the stretch `name` back, or could not: it is lost
    /// then, and with it all before it.
    pub(crate) fn fetched(&mut self, name: Lot, entries: Option<Vec<Entry>>) {
        let Some(stretch) = self.find(name) else {
            return;
        };
        if !matches!(stretch.place, Place::Coming) {
            return;
        }
        let log = entries.map(|entries| Log::new(stretch.base.clone(), entries));
        if let Some(log) = log.filter(|log| log.last_index() == stretch.last) {
            let bytes = stretch.bytes;
            stretch.place = Place::Back(Arc::new(log));
            self.memory = self.memory.saturating_add(bytes);
            let _new = self.loaded.insert(name);
        } else {
            let lost = usize::try_from(name.0.saturating_sub(self.first.0)).unwrap_or(usize::MAX);
            self.drop_first(lost.saturating_add(1));
        }
    }

    /// What it has of the log after the first `after` entries, if it has all
    /// of that up to where the leader's log starts.
    pub(crate) fn after(&self, after: Index) -> Option<Kept<'_>> {
        let stretch = self.stretches.get(self.at(after)?)?;
        let here = stretch.place.log().map(|log| Kept::Here(log));
        Some(here.unwrap_or(Kept::Shelved(&stretch.base)))
    }

    /// Which stretch has the entry after the first `after`.
    fn at(&self, after: Index) -> Option<usize> {
        let at = self.stretches.partition_point(|had| had.last <= after);
        let stretch = self.stretches.get(at)?;
        (stretch.base.last().index() <= after).then_some(at)
    }

    /// The index of its last entry.
    fn last(&self) -> Option<Index> {
        self.stretches.back().map(|stretch| stretch.last)
    }

    /// The name of the stretch at `at`.
    fn name(&self, at: usize) -> Lot {
        let at = u64::try_from(at).unwrap_or(u64::MAX);
        Lot::nth(self.first.0.saturating_add(at))
    }

    fn find(&mut self, name: Lot) -> Option<&mut Stretch> {
        find(&mut self.stretches, self.first, name)
    }

    /// Lets go of its first `count` stretches.
    fn drop_first(&mut self, count: usize) {
        let mut shelved = None;
        for stretch in self.stretches.drain(..count.min(self.stretches.len())) {
            let name = self.first;
            self.first = Lot::nth(name.0.saturating_add(1));
            if self.loaded.remove(&name) {
                self.memory = self.memory.saturating_sub(stretch.bytes);
            }
            if matches!(stretch.place, Place::Going(_)) {
                self.going = self.going.saturating_sub(stretch.bytes);
            }
            if !matches!(stretch.place, Place::Here(_)) {
                shelved = Some(name);
            }
        }
        if let Some(last) = shelved {
            self.stows.push(Stow::DropThrough(last));
        }
        if self.stretches.is_empty() {
            self.shelf = Shelf::Takes;
        }
    }

    fn clear(&mut self) {
        self.drop_first(usize::MAX);
    }
}

/// The one `name` of `stretches`, which `first` names the first of.
fn find(stretches: &mut VecDeque<Stretch>, first: Lot, name: Lot) -> Option<&mut Stretch> {
    let at = usize::try_from(name.0.checked_sub(first.0)?).ok()?;
    stretches.get_mut(at)
}

/// `log` in parts of about `lot` bytes, each with what it follows. A part
/// ends only where a log [may](Log::may_end).
fn cut(log: Log, lot: usize) -> Vec<(Base, Vec<Entry>)> {
    let start = log.start();
    let first = log.snapshot();
    let mut change = first.change();
    let mut ends = Vec::new();
    let mut bytes = 0_usize;
    for (at, entry) in (1..).zip(log.after(start)) {
        let Some(end) = start.plus(at) else { break };
        bytes = bytes.saturating_add(entry.weight());
        if let Payload::Change(members) = entry.payload() {
            change = Some((end, members));
        }
        if bytes >= lot && log.may_end(end) {
            let change = change.map(|(changed, members)| (changed, members.clone()));
            ends.push((at, Base::new(Position::new(end, entry.term()), change)));
            bytes = 0;
        }
    }
    let mut entries = log.into_entries();
    let mut parts = Vec::with_capacity(ends.len().saturating_add(1));
    for (at, base) in ends.into_iter().rev() {
        let part = entries.split_off(at.min(entries.len()));
        if !part.is_empty() {
            parts.push((base, part));
        }
    }
    parts.push((first, entries));
    parts.reverse();
    parts
}
