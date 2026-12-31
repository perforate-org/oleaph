//! Where the nodes of a [`Tree`](super::Tree) are, and what they held at
//! the seals it still reads.
//!
//! A write changes a part of a node where it is, and first keeps that part
//! as it was, if a seal names the node: a read of a seal goes back from
//! what a node holds now to what it held then. What was replaced lies in
//! the order it was, so keeping it and letting it go touch no node but the
//! one that changes.
//!
//! The places are in pages, which arenas may [share](Arena::shared): a write
//! copies the page it changes first, if another arena has it too.

use std::array;
use std::collections::VecDeque;
use std::num::{NonZeroU32, NonZeroU64};
use std::sync::Arc;

/// Where a node is in its arena, counted from 1. An arena holds fewer than
/// 2^32 nodes: their bytes alone would be hundreds of GB.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct At(NonZeroU32);

impl At {
    /// The place `index` places after the first.
    pub(super) fn new(index: usize) -> Option<Self> {
        let at = u32::try_from(index).ok()?.checked_add(1)?;
        NonZeroU32::new(at).map(Self)
    }

    /// How many places are before it.
    pub(super) fn index(self) -> Option<usize> {
        usize::try_from(self.0.get()).ok()?.checked_sub(1)
    }
}

/// The count of seals before a node came to hold what it holds, or a
/// write replaced that.
pub(super) type Generation = u64;

/// Which of all the [`Was`] an arena ever kept, counted from 1.
type Turn = NonZeroU64;

/// A node that writes change a part at a time.
pub(super) trait Node: Clone {
    /// A part of it, and what that part holds.
    type Part: Clone;

    /// Has a part hold what `part` says, and gives what it held before.
    fn swap(&mut self, part: Self::Part) -> Option<Self::Part>;
}

/// Nodes of one kind that writes change, in the generation they are in.
pub(super) trait Nodes<N: Node> {
    /// The node at `at`, as it is now.
    fn get(&self, at: At) -> Option<&N>;

    /// Has a part of the node at `at` hold what `part` says, in generation
    /// `now`, and gives what it held before.
    fn change(&mut self, at: At, now: Generation, part: N::Part) -> Option<N::Part>;

    /// Puts `node` in, made in generation `now`.
    fn put(&mut self, node: N, now: Generation) -> Option<At>;

    /// Takes a node out in generation `now`.
    fn free(&mut self, at: At, now: Generation);
}

/// A place that holds a node.
#[derive(Debug, Clone)]
struct Slot<N> {
    /// The turn at which it came to hold what it holds: that of what it
    /// last replaced, or of the first node made in its generation.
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

/// What nodes held that a seal may still ask for, in the order it was
/// replaced.
#[derive(Debug, Clone)]
struct Past<W> {
    kept: VecDeque<Was<W>>,
    /// How many before those `kept` were let go.
    forgotten: u64,
    /// The last generation a node was made in, and the turn of all those
    /// made in it.
    made: Option<(Generation, Turn)>,
}

impl<W> Past<W> {
    const fn new() -> Self {
        Self {
            kept: VecDeque::new(),
            forgotten: 0,
            made: None,
        }
    }

    /// What was replaced at `turn`, unless it was let go.
    fn get(&self, turn: Turn) -> Option<&Was<W>> {
        let kept = turn.get().checked_sub(self.forgotten)?.checked_sub(1)?;
        self.kept.get(usize::try_from(kept).ok()?)
    }

    /// How many turns there were.
    fn turns(&self) -> u64 {
        let kept = u64::try_from(self.kept.len()).unwrap_or(u64::MAX);
        self.forgotten.saturating_add(kept)
    }

    /// Takes a turn in generation `now`: that at which a node that held
    /// `held` since `since` holds something else.
    fn keep(&mut self, now: Generation, since: Option<Turn>, held: Option<W>) -> Option<Turn> {
        let turn = Turn::MIN.checked_add(self.turns())?;
        self.kept.push_back(Was {
            since: since.unwrap_or(turn),
            replaced: now,
            held,
        });
        Some(turn)
    }

    /// The turn of the nodes made in generation `now`, if any was.
    fn made(&self, now: Generation) -> Option<Turn> {
        self.made.filter(|(of, _)| *of == now).map(|(_, turn)| turn)
    }

    /// The turn of a node made in generation `now`.
    fn make(&mut self, now: Generation) -> Option<Turn> {
        if let Some(made) = self.made(now) {
            return Some(made);
        }
        let made = self.keep(now, None, None)?;
        self.made = Some((now, made));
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

/// How many places a page has: a write to one that is shared copies as many
/// nodes.
const PAGE: usize = 32;

/// Places side by side, each with the node it holds, if it holds one.
type Page<N> = [Option<Slot<N>>; PAGE];

/// Nodes of one kind.
#[derive(Debug, Clone)]
pub(super) struct Arena<N: Node> {
    pages: Vec<Arc<Page<N>>>,
    /// How many places were ever used: the first ones.
    used: usize,
    vacant: Vec<At>,
    /// Nodes a seal names that writes took out since, with the
    /// generation that took each out: the seals before it name them.
    retired: VecDeque<(Generation, At)>,
    past: Past<N::Part>,
}

impl<N: Node> Default for Arena<N> {
    fn default() -> Self {
        Self::new()
    }
}

/// The place `at` in `pages`, to change: its page is copied first if another
/// arena has it too.
fn place_in<N: Node>(pages: &mut [Arc<Page<N>>], at: At) -> Option<&mut Option<Slot<N>>> {
    let index = at.index()?;
    let page = pages.get_mut(index.div_euclid(PAGE))?;
    Arc::make_mut(page).get_mut(index.rem_euclid(PAGE))
}

impl<N: Node> Arena<N> {
    pub(super) const fn new() -> Self {
        Self {
            pages: Vec::new(),
            used: 0,
            vacant: Vec::new(),
            retired: VecDeque::new(),
            past: Past::new(),
        }
    }

    /// An arena of the same nodes, each at the same place, that shares them
    /// with this one until either changes them. No seal names any of them
    /// there, and nothing that writes took out here is there.
    pub(super) fn shared(&self) -> (Self, Vec<At>) {
        let past = Past {
            kept: VecDeque::new(),
            forgotten: self.past.turns(),
            made: None,
        };
        let shared = Self {
            pages: self.pages.clone(),
            used: self.used,
            vacant: self.vacant.clone(),
            retired: VecDeque::new(),
            past,
        };
        let retired = self.retired.iter().map(|(_, at)| *at);
        (shared, retired.collect())
    }

    fn slot(&self, at: At) -> Option<&Slot<N>> {
        let index = at.index()?;
        let page = self.pages.get(index.div_euclid(PAGE))?;
        page.get(index.rem_euclid(PAGE))?.as_ref()
    }

    fn slot_mut(&mut self, at: At) -> Option<&mut Option<Slot<N>>> {
        place_in(&mut self.pages, at)
    }

    /// The node at `at` as the seal of generation `then`, not released
    /// yet, names it.
    pub(super) fn held(&self, at: At, then: Generation) -> Option<N> {
        let slot = self.slot(at)?;
        let mut node = slot.node.clone();
        let mut since = slot.since;
        // A turn that was let go is before every seal still read.
        while let Some(was) = self.past.get(since)
            && was.replaced > then
        {
            let _later = node.swap(was.held.clone()?);
            since = was.since;
        }
        Some(node)
    }

    /// Whether the node at `at` was made in generation `now`, so that no
    /// seal names it.
    fn is_new(&self, at: At, now: Generation) -> bool {
        let made = self.past.made(now);
        self.slot(at).is_some_and(|slot| made == Some(slot.since))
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

    /// How many places it has, vacant or not.
    pub(super) const fn len(&self) -> usize {
        self.used
    }

    /// How many places it has, and how many of them hold a node.
    #[cfg(test)]
    pub(super) fn places(&self) -> (usize, usize) {
        let slots = self.pages.iter().flat_map(|page| page.iter());
        (self.used, slots.flatten().count())
    }
}

/// Changes kept for every seal that may still ask for what was before.
impl<N: Node> Nodes<N> for Arena<N> {
    /// The node at `at`, as it is now.
    fn get(&self, at: At) -> Option<&N> {
        self.slot(at).map(|slot| &slot.node)
    }

    /// Has a part of the node at `at` hold what `part` says, in generation
    /// `now`, and gives what it held before: that is kept too, unless no
    /// seal names the node.
    fn change(&mut self, at: At, now: Generation, part: N::Part) -> Option<N::Part> {
        let new = self.is_new(at, now);
        let slot = place_in(&mut self.pages, at)?.as_mut()?;
        let was = slot.node.swap(part)?;
        if !new {
            slot.since = self.past.keep(now, Some(slot.since), Some(was.clone()))?;
        }
        Some(was)
    }

    /// Puts `node` in, made in generation `now`.
    fn put(&mut self, node: N, now: Generation) -> Option<At> {
        let since = self.past.make(now)?;
        let made = Some(Slot { since, node });
        if let Some(at) = self.vacant.pop() {
            *self.slot_mut(at)? = made;
            return Some(at);
        }
        let at = At::new(self.used)?;
        if self.used.is_multiple_of(PAGE) {
            self.pages.push(Arc::new(array::from_fn(|_| None)));
        }
        *self.slot_mut(at)? = made;
        self.used = self.used.saturating_add(1);
        Some(at)
    }

    /// Takes a node out in generation `now`: at once, unless a seal names
    /// it.
    fn free(&mut self, at: At, now: Generation) {
        if self.is_new(at, now) {
            self.vacate(at);
        } else {
            self.retired.push_back((now, at));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Arena, At, Node, Nodes as _};

    #[derive(Debug, Clone, PartialEq)]
    struct Pair([u8; 2]);

    impl Node for Pair {
        type Part = (usize, u8);

        fn swap(&mut self, (at, holds): (usize, u8)) -> Option<(usize, u8)> {
            let held = self.0.get_mut(at)?;
            Some((at, std::mem::replace(held, holds)))
        }
    }

    /// What the node at `at` held at each of the first seals.
    fn held<const N: usize>(arena: &Arena<Pair>, at: At) -> [[u8; 2]; N] {
        std::array::from_fn(|then| arena.held(at, u64::try_from(then).unwrap()).unwrap().0)
    }

    #[test]
    fn what_a_seal_names_is_kept_until_released() {
        let mut arena = Arena::new();
        let at = arena.put(Pair([1, 1]), 0).unwrap();
        assert_eq!(arena.change(at, 0, (0, 2)), Some((0, 1)), "replaced");
        assert_eq!(
            arena.past.kept.len(),
            1,
            "that it was made: no seal names it"
        );
        assert_eq!(arena.change(at, 1, (0, 3)), Some((0, 2)), "replaced");
        assert_eq!(arena.change(at, 1, (1, 4)), Some((1, 1)), "the other part");
        assert_eq!(arena.change(at, 1, (0, 5)), Some((0, 3)), "again");
        assert_eq!(arena.change(at, 2, (1, 6)), Some((1, 4)), "replaced");
        assert_eq!(arena.change(at, 2, (2, 6)), None, "no such part");
        assert_eq!(arena.past.kept.len(), 5, "each since the first seal");
        assert_eq!(held(&arena, at), [[2, 1], [5, 4], [5, 6]]);
        arena.release(1);
        assert_eq!(arena.past.kept.len(), 1, "what the second seal names");
        assert_eq!(held::<3>(&arena, at)[1..], [[5, 4], [5, 6]]);
        arena.release(2);
        assert_eq!(arena.past.kept.len(), 0, "nothing sealed is left");
        assert_eq!(arena.held(at, 2), Some(Pair([5, 6])), "as it is");
    }
}
