//! Where the nodes of a [`Tree`](super::Tree) are, and what they held at
//! the seals it still reads.
//!
//! A write changes a node where it is, and first keeps what it replaces of
//! what a seal names, the whole node or a part: a read of a seal goes back
//! from what a node holds now to what it held then. What nodes held lies
//! in the order it was replaced, so keeping it and letting it go touch no node but the one
//! that changes.

use std::collections::VecDeque;
use std::num::{NonZeroU32, NonZeroU64};

/// Where a node is in its arena, counted from 1. An arena holds fewer than
/// 2^32 nodes: their bytes alone would be hundreds of GB.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct At(NonZeroU32);

impl At {
    /// The place `index` places after the first.
    fn new(index: usize) -> Option<Self> {
        let at = u32::try_from(index).ok()?.checked_add(1)?;
        NonZeroU32::new(at).map(Self)
    }

    /// How many places are before it.
    fn index(self) -> Option<usize> {
        usize::try_from(self.0.get()).ok()?.checked_sub(1)
    }
}

/// The count of seals before a node came to hold what it holds, or a
/// write replaced that.
pub(super) type Generation = u64;

/// Which of all the [`Was`] an arena ever kept, counted from 1.
type Turn = NonZeroU64;

/// A place that holds a node.
#[derive(Debug, Clone)]
struct Slot<N> {
    /// The turn at which it came to hold what it holds: that of what it
    /// held before, or of the first node made in its generation.
    since: Turn,
    node: N,
}

/// What a write replaced in a node.
#[derive(Debug, Clone)]
struct Was<W> {
    /// The turn at which the node came to hold that.
    since: Turn,
    /// The generation in which a write replaced it.
    replaced: Generation,
    /// `None` for a node made in that generation, which held nothing
    /// before it. All those made in one share one.
    held: Option<W>,
}

/// The turns a generation took so far.
#[derive(Debug, Clone, Copy)]
struct Turns {
    of: Generation,
    /// Its first.
    first: Turn,
    /// That of the nodes made in it, once one was.
    made: Option<Turn>,
}

/// What nodes held that a seal may still ask for, in the order it was
/// replaced.
#[derive(Debug, Clone)]
struct Past<W> {
    kept: VecDeque<Was<W>>,
    /// How many before those `kept` were let go.
    forgotten: u64,
    /// The turns of the last generation that took one.
    turns: Option<Turns>,
}

impl<W> Past<W> {
    const fn new() -> Self {
        Self {
            kept: VecDeque::new(),
            forgotten: 0,
            turns: None,
        }
    }

    /// What was replaced at `turn`, unless it was let go.
    fn get(&self, turn: Turn) -> Option<&Was<W>> {
        let kept = turn.get().checked_sub(self.forgotten)?.checked_sub(1)?;
        self.kept.get(usize::try_from(kept).ok()?)
    }

    /// The turns `now` took so far, if any.
    fn turns(&self, now: Generation) -> Option<Turns> {
        self.turns.filter(|turns| turns.of == now)
    }

    /// Whether generation `now` took `turn`.
    fn took(&self, now: Generation, turn: Turn) -> bool {
        self.turns(now).is_some_and(|turns| turns.first <= turn)
    }

    /// Takes a turn in generation `now`: that at which a node that held
    /// `held` since `since` holds something else.
    fn keep(&mut self, now: Generation, since: Option<Turn>, held: Option<W>) -> Option<Turn> {
        let kept = u64::try_from(self.kept.len()).ok()?;
        let turn = Turn::MIN.checked_add(self.forgotten.checked_add(kept)?)?;
        self.kept.push_back(Was {
            since: since.unwrap_or(turn),
            replaced: now,
            held,
        });
        self.turns = self.turns(now).or(Some(Turns {
            of: now,
            first: turn,
            made: None,
        }));
        Some(turn)
    }

    /// The turn of the nodes made in generation `now`, if any was.
    fn made(&self, now: Generation) -> Option<Turn> {
        self.turns(now)?.made
    }

    /// The turn of a node made in generation `now`.
    fn make(&mut self, now: Generation) -> Option<Turn> {
        if let Some(made) = self.made(now) {
            return Some(made);
        }
        let made = self.keep(now, None, None)?;
        self.turns.as_mut()?.made = Some(made);
        Some(made)
    }

    /// Lets go of what only seals before generation `kept` ask for.
    fn release(&mut self, kept: Generation) {
        while let Some(was) = self.kept.front()
            && was.replaced <= kept
        {
            let _forgotten = self.kept.pop_front();
            self.forgotten = self.forgotten.saturating_add(1);
        }
    }
}

/// Nodes of one kind, `N`, with what writes replaced in them: a `W` for
/// each write that is kept.
#[derive(Debug, Clone)]
pub(super) struct Arena<N, W> {
    nodes: Vec<Option<Slot<N>>>,
    vacant: Vec<At>,
    /// Nodes a seal names that writes took out since, with the
    /// generation that took each out: the seals before it name them.
    retired: VecDeque<(Generation, At)>,
    past: Past<W>,
}

impl<N, W> Default for Arena<N, W> {
    fn default() -> Self {
        Self::new()
    }
}

impl<N, W> Arena<N, W> {
    pub(super) const fn new() -> Self {
        Self {
            nodes: Vec::new(),
            vacant: Vec::new(),
            retired: VecDeque::new(),
            past: Past::new(),
        }
    }

    fn slot(&self, at: At) -> Option<&Slot<N>> {
        self.nodes.get(at.index()?)?.as_ref()
    }

    fn slot_mut(&mut self, at: At) -> Option<&mut Option<Slot<N>>> {
        self.nodes.get_mut(at.index()?)
    }

    /// The node at `at`, as it is now.
    pub(super) fn get(&self, at: At) -> Option<&N> {
        self.slot(at).map(|slot| &slot.node)
    }

    /// What writes replaced in the node at `at` since the seal of
    /// generation `then`, not released yet: the last write first.
    pub(super) fn since(&self, at: At, then: Generation) -> impl Iterator<Item = &W> {
        let mut since = self.slot(at).map(|slot| slot.since);
        std::iter::from_fn(move || {
            // A turn that was let go is before every seal still read.
            let was = self.past.get(since?).filter(|was| was.replaced > then)?;
            since = Some(was.since);
            was.held.as_ref()
        })
    }

    /// Whether the node at `at` was made in generation `now`, so that no
    /// seal names it.
    pub(super) fn is_new(&self, at: At, now: Generation) -> bool {
        let made = self.past.made(now);
        self.slot(at).is_some_and(|slot| made == Some(slot.since))
    }

    /// The node at `at`, to change where nothing a seal names is lost.
    fn get_mut(&mut self, at: At) -> Option<&mut N> {
        Some(&mut self.slot_mut(at)?.as_mut()?.node)
    }

    /// The node at `at`, to change in generation `now`: what the change
    /// replaces, `was`, is kept first, unless no seal names the node.
    pub(super) fn replace(&mut self, at: At, now: Generation, was: W) -> Option<&mut N> {
        if !self.is_new(at, now) {
            let since = self.slot(at)?.since;
            let turn = self.past.keep(now, Some(since), Some(was))?;
            self.slot_mut(at)?.as_mut()?.since = turn;
        }
        self.get_mut(at)
    }

    /// Puts `node` in, made in generation `now`.
    pub(super) fn put(&mut self, node: N, now: Generation) -> Option<At> {
        let since = self.past.make(now)?;
        let made = Some(Slot { since, node });
        if let Some(at) = self.vacant.pop() {
            *self.slot_mut(at)? = made;
            return Some(at);
        }
        let at = At::new(self.nodes.len())?;
        self.nodes.push(made);
        Some(at)
    }

    /// Takes a node out in generation `now`: at once, unless a seal names
    /// it.
    pub(super) fn free(&mut self, at: At, now: Generation) {
        if self.is_new(at, now) {
            self.vacate(at);
        } else {
            self.retired.push_back((now, at));
        }
    }

    fn vacate(&mut self, at: At) {
        if self.slot_mut(at).is_some_and(|slot| slot.take().is_some()) {
            self.vacant.push(at);
        }
    }

    /// Lets every seal before generation `kept` go: the nodes only they
    /// named are made again, and what nodes held only for them is
    /// forgotten.
    pub(super) fn release(&mut self, kept: Generation) {
        // In the order of the generations that took them out.
        while let Some(&(replaced, at)) = self.retired.front()
            && replaced <= kept
        {
            let _freed = self.retired.pop_front();
            self.vacate(at);
        }
        self.past.release(kept);
    }

    /// How many places it has, and how many of them hold a node.
    #[cfg(test)]
    pub(super) fn places(&self) -> (usize, usize) {
        (self.nodes.len(), self.nodes.iter().flatten().count())
    }
}

/// Nodes that writes replace whole: each keeps what it was at the last
/// seal once, however often a write changes it before the next.
impl<N: Clone> Arena<N, N> {
    /// The node at `at` as the seal of generation `then`, not released
    /// yet, names it.
    pub(super) fn held(&self, at: At, then: Generation) -> Option<&N> {
        self.since(at, then).last().or_else(|| self.get(at))
    }

    /// The node at `at`, to change in generation `now`.
    pub(super) fn change(&mut self, at: At, now: Generation) -> Option<&mut N> {
        let slot = self.slot(at)?;
        if self.past.took(now, slot.since) {
            return self.get_mut(at);
        }
        let was = slot.node.clone();
        self.replace(at, now, was)
    }
}

#[cfg(test)]
mod tests {
    use super::Arena;

    #[test]
    fn what_a_node_was_is_kept_once_a_generation_until_released() {
        let mut arena = Arena::<u8, u8>::new();
        let at = arena.put(1, 0).unwrap();
        *arena.change(at, 0).unwrap() = 2;
        assert_eq!(arena.past.kept.len(), 1, "that it was made");
        *arena.change(at, 1).unwrap() = 3;
        *arena.change(at, 1).unwrap() = 4;
        assert_eq!(arena.past.kept.len(), 2, "and what the first seal names");
        *arena.change(at, 2).unwrap() = 5;
        let held = |now: &Arena<u8, u8>| [0, 1, 2].map(|then| now.held(at, then).copied());
        assert_eq!(held(&arena), [Some(2), Some(4), Some(5)]);
        arena.release(1);
        assert_eq!(arena.past.kept.len(), 1, "what the second seal names");
        assert_eq!(held(&arena)[1..], [Some(4), Some(5)]);
        arena.release(2);
        assert_eq!(arena.past.kept.len(), 0, "nothing sealed is left");
        assert_eq!(arena.held(at, 2), Some(&5));
    }

    #[test]
    fn every_change_to_part_of_a_node_a_seal_names_is_kept() {
        let mut arena = Arena::<[u8; 2], (usize, u8)>::new();
        let at = arena.put([1, 1], 0).unwrap();
        arena.replace(at, 0, (0, 1)).unwrap()[0] = 2;
        assert_eq!(arena.past.kept.len(), 1, "no seal names it yet");
        arena.replace(at, 1, (0, 2)).unwrap()[0] = 3;
        arena.replace(at, 1, (1, 1)).unwrap()[1] = 4;
        arena.replace(at, 2, (0, 3)).unwrap()[0] = 5;
        assert_eq!(arena.get(at), Some(&[5, 4]), "as it is now");
        let since = |then| arena.since(at, then).copied().collect::<Vec<_>>();
        assert_eq!(since(0), [(0, 3), (1, 1), (0, 2)], "the last first");
        assert_eq!(since(1), [(0, 3)], "after the second seal");
        assert_eq!(since(2), [], "nothing since the last");
    }
}
