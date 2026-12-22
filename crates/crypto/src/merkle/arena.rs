//! Where the nodes of a [`Tree`](super::Tree) are, and what they held at
//! the seals it still reads.
//!
//! A write changes a node where it is, and first keeps what the node held
//! at the last seal: a read of a seal goes back from what a node holds
//! now to what it held then. What nodes held lies in the order it was
//! replaced, so keeping it and letting it go touch no node but the one
//! that changes.

use std::collections::VecDeque;
use std::num::NonZeroU64;

/// Where a node is in its arena. An arena holds no more than 2^32 nodes:
/// their bytes alone would be hundreds of GB.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct At(u32);

/// The count of seals before a node came to hold what it holds, or a
/// write replaced that.
pub(super) type Generation = u64;

/// Which of all the [`Was`] an arena ever kept, counted from 1.
type Turn = NonZeroU64;

/// A node, part of which a write may change.
pub(super) trait Node {
    /// What a write may change.
    type Held: Clone;

    /// What it holds now.
    fn held(&self) -> &Self::Held;

    /// What it holds now, to change.
    fn held_mut(&mut self) -> &mut Self::Held;
}

/// A place that holds a node.
#[derive(Debug, Clone)]
struct Slot<N> {
    /// When it came to hold what it holds.
    since: Generation,
    /// What it held before, if a seal may have named that.
    before: Option<Turn>,
    node: N,
}

/// What a node held until a write replaced it.
#[derive(Debug, Clone)]
struct Was<H> {
    since: Generation,
    before: Option<Turn>,
    replaced: Generation,
    held: H,
}

/// Nodes of one kind.
#[derive(Debug, Clone)]
pub(super) struct Arena<N: Node> {
    nodes: Vec<Option<Slot<N>>>,
    vacant: Vec<At>,
    /// Nodes a seal names that writes took out since, with the
    /// generation that took each out: the seals before it name them.
    retired: VecDeque<(Generation, At)>,
    /// What nodes held that a seal may still ask for, in the order it
    /// was replaced.
    past: VecDeque<Was<N::Held>>,
    /// How many before those in `past` were let go.
    forgotten: u64,
}

impl<N: Node> Default for Arena<N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<N: Node> Arena<N> {
    pub(super) const fn new() -> Self {
        Self {
            nodes: Vec::new(),
            vacant: Vec::new(),
            retired: VecDeque::new(),
            past: VecDeque::new(),
            forgotten: 0,
        }
    }

    fn slot(&self, at: At) -> Option<&Slot<N>> {
        self.nodes.get(usize::try_from(at.0).ok()?)?.as_ref()
    }

    fn slot_mut(&mut self, at: At) -> Option<&mut Option<Slot<N>>> {
        self.nodes.get_mut(usize::try_from(at.0).ok()?)
    }

    /// The node at `at`, as it is now.
    pub(super) fn get(&self, at: At) -> Option<&N> {
        self.slot(at).map(|slot| &slot.node)
    }

    /// What the node at `at` held as the seal of generation `then` names
    /// it.
    pub(super) fn held(&self, at: At, then: Generation) -> Option<&N::Held> {
        let slot = self.slot(at)?;
        let (mut since, mut before) = (slot.since, slot.before);
        let mut held = slot.node.held();
        while since > then {
            let kept = before?.get().checked_sub(self.forgotten)?;
            let was = self.past.get(usize::try_from(kept.checked_sub(1)?).ok()?)?;
            held = &was.held;
            (since, before) = (was.since, was.before);
        }
        Some(held)
    }

    /// What the node at `at` holds, to change in generation `now`: what
    /// it held is kept first, where a seal names it.
    pub(super) fn change(&mut self, at: At, now: Generation) -> Option<&mut N::Held> {
        let slot = self.nodes.get_mut(usize::try_from(at.0).ok()?)?.as_mut()?;
        if slot.since != now {
            self.past.push_back(Was {
                since: slot.since,
                before: slot.before,
                replaced: now,
                held: slot.node.held().clone(),
            });
            let kept = u64::try_from(self.past.len()).ok()?;
            slot.since = now;
            slot.before = Turn::new(self.forgotten.saturating_add(kept));
        }
        Some(slot.node.held_mut())
    }

    /// Puts `node` in, made in generation `now`.
    pub(super) fn put(&mut self, node: N, now: Generation) -> Option<At> {
        let made = Some(Slot {
            since: now,
            before: None,
            node,
        });
        if let Some(at) = self.vacant.pop() {
            *self.slot_mut(at)? = made;
            return Some(at);
        }
        let at = At(u32::try_from(self.nodes.len()).ok()?);
        self.nodes.push(made);
        Some(at)
    }

    /// Takes a node out in generation `now`: at once, unless a seal names
    /// it.
    pub(super) fn free(&mut self, at: At, now: Generation) {
        let sealed = self
            .slot(at)
            .is_some_and(|slot| slot.since != now || slot.before.is_some());
        if sealed {
            self.retired.push_back((now, at));
        } else {
            self.vacate(at);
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
        // Both queues are in the order of the generations that replaced
        // what they hold.
        while let Some(&(replaced, at)) = self.retired.front()
            && replaced <= kept
        {
            let _freed = self.retired.pop_front();
            self.vacate(at);
        }
        while let Some(was) = self.past.front()
            && was.replaced <= kept
        {
            let _forgotten = self.past.pop_front();
            self.forgotten = self.forgotten.saturating_add(1);
        }
    }

    /// How many places it has, and how many of them hold a node.
    #[cfg(test)]
    pub(super) fn places(&self) -> (usize, usize) {
        (self.nodes.len(), self.nodes.iter().flatten().count())
    }
}
