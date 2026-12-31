//! Those among whom turns go round, and how much each had.

use std::collections::{BTreeMap, BTreeSet};

use crate::room::Room;

/// Those named by a `K`, each with what it has waiting, a `W`.
///
/// Each has a clock, which goes on by what it has. Whoever's clock is earliest
/// comes next. One that asked for nothing for a while does not make up for it:
/// its clock is put forward to where the turns are, which goes on by what all
/// had, shared among those there are. So those who come one after another, each
/// for the first time, do not keep one that comes again waiting for good.
#[derive(Debug)]
pub(crate) struct Level<K, W> {
    /// Where the turns are.
    now: u64,
    each: BTreeMap<K, Member<W>>,
    /// Those that have something waiting, by their clocks, and then by who
    /// came first.
    ready: BTreeSet<(u64, u64, K)>,
    /// How many there are when those that are of no more use are looked for.
    crowded: usize,
}

/// One of those that take turns.
#[derive(Debug, Default)]
pub(crate) struct Member<W> {
    clock: u64,
    /// The number it came with, while it has something waiting.
    since: Option<u64>,
    held: Room,
    waiting: W,
}

impl<W> Member<W> {
    /// What it has under way.
    pub(crate) const fn held(&self) -> Room {
        self.held
    }

    /// What it has waiting.
    pub(crate) const fn waiting(&self) -> &W {
        &self.waiting
    }
}

/// Fewer than these are not worth looking through.
const FEW: usize = 64;

impl<K, W> Default for Level<K, W> {
    fn default() -> Self {
        Self {
            now: 0,
            each: BTreeMap::new(),
            ready: BTreeSet::new(),
            crowded: FEW,
        }
    }
}

impl<K: Ord + Copy, W: Default> Level<K, W> {
    /// Has `whom` wait for its turn, if it does not yet, as the request
    /// `number` came: what it has waiting.
    pub(crate) fn wait(&mut self, whom: K, number: u64) -> &mut W {
        if self.each.len() >= self.crowded {
            self.tidy();
        }
        let member = self.each.entry(whom).or_default();
        if member.since.is_none() {
            member.since = Some(number);
            member.clock = member.clock.max(self.now);
            let _new = self.ready.insert((member.clock, number, whom));
        }
        &mut member.waiting
    }

    /// Those that have something waiting, whoever comes next first.
    pub(crate) fn in_turn(&self) -> impl Iterator<Item = (K, &Member<W>)> {
        let ready = self.ready.iter();
        ready.filter_map(|(_, _, whom)| Some((*whom, self.each.get(whom)?)))
    }

    /// What `whom` has waiting, if it is known.
    pub(crate) fn waiting_of(&mut self, whom: K) -> Option<&mut W> {
        Some(&mut self.each.get_mut(&whom)?.waiting)
    }

    /// It is the turn of `whom`, who holds `room` more from now on.
    pub(crate) fn turn(&mut self, whom: K, room: Room) {
        if let Some(member) = self.each.get_mut(&whom) {
            member.held = member.held.plus(room);
            self.now = self.now.max(member.clock);
        }
    }

    /// Moves the clock of `whom` on by `more`, or back by `less`.
    pub(crate) fn charge(&mut self, whom: K, (more, less): (u64, u64)) {
        if let Some(member) = self.each.get_mut(&whom) {
            let was = member.clock;
            member.clock = was.saturating_add(more).saturating_sub(less);
            if let Some(since) = member.since {
                let _was = self.ready.remove(&(was, since, whom));
                let _new = self.ready.insert((member.clock, since, whom));
            }
        }
    }

    /// `whom` has nothing waiting any more.
    pub(crate) fn rest(&mut self, whom: K) {
        if let Some(member) = self.each.get_mut(&whom)
            && let Some(since) = member.since.take()
        {
            let _was = self.ready.remove(&(member.clock, since, whom));
        }
    }

    /// `whom` gives `room` back, having had it at a cost of `cost`.
    pub(crate) fn give_back(&mut self, whom: K, room: Room, cost: u64) {
        let among = u64::try_from(self.ready.len()).unwrap_or(u64::MAX);
        let each = cost.checked_div(among.saturating_add(1));
        self.now = self.now.saturating_add(each.unwrap_or(0));
        if let Some(member) = self.each.get_mut(&whom) {
            member.held = member.held.minus(room).unwrap_or_default();
        }
    }

    /// Forgets those who hold nothing, wait for nothing, and would have their
    /// clocks put forward anyway.
    fn tidy(&mut self) {
        let now = self.now;
        self.each.retain(|_, member| {
            member.since.is_some() || !member.held.is_none() || member.clock > now
        });
        self.crowded = self.each.len().saturating_mul(2).max(FEW);
    }

    /// How many it knows.
    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.each.len()
    }
}

#[cfg(test)]
mod tests {
    use super::{FEW, Level};
    use crate::room::Room;

    #[test]
    fn those_of_no_more_use_are_forgotten_and_no_others() {
        let mut level = Level::<_, ()>::default();
        for (whom, number) in [("waits", 0), ("holds", 1), ("had much", 2), ("done", 3)] {
            let () = level.wait(whom, number);
        }
        for whom in ["holds", "had much", "done"] {
            level.rest(whom);
        }
        level.turn("holds", Room::new(1, 0));
        level.charge("had much", (1, 0));
        level.tidy();
        let known: Vec<_> = level.each.keys().copied().collect();
        assert_eq!(known, ["had much", "holds", "waits"]);
        assert!(level.each.values().all(|member| member.clock <= 1));
    }

    #[test]
    fn a_few_are_not_looked_through_whenever_one_comes() {
        let mut level = Level::<_, ()>::default();
        for whom in 0..10 {
            let () = level.wait(whom, whom);
            level.rest(whom);
        }
        assert_eq!(level.len(), 10);
    }

    #[test]
    fn those_who_come_once_do_not_pile_up_beside_many_that_wait() {
        let mut level = Level::<_, ()>::default();
        for whom in 0..1000 {
            let () = level.wait(whom, whom);
            if whom > 100 {
                level.rest(whom);
            }
        }
        assert!(level.len() < FEW.checked_mul(4).unwrap(), "{}", level.len());
    }
}
