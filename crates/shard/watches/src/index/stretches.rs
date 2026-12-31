//! Which of many stretches meet one: a tree by where each starts, whose
//! branches know how far those under them reach.
//!
//! The tree is a treap: every node draws a rank, and none is above one of a
//! higher rank. So it is as deep as one made in a random order, whatever the
//! order in which those who watch come and go.

use std::cmp::Ordering;
use std::hash::{BuildHasher as _, RandomState};
use std::mem;

use super::{Ids, Left, WatchId};
use crate::stretch::{Place, Stretch, Until, is_past};

type Tree<P> = Option<Box<Node<P>>>;

#[derive(Debug)]
struct Node<P> {
    stretch: Stretch<P>,
    ids: Ids,
    rank: u64,
    /// How far this stretch and those under it reach.
    furthest: Until<P>,
    before: Tree<P>,
    after: Tree<P>,
}

/// The stretches that some watch.
#[derive(Debug)]
pub(super) struct Stretches<P> {
    root: Tree<P>,
    ranks: RandomState,
    drawn: u64,
}

impl<P> Default for Stretches<P> {
    fn default() -> Self {
        Self {
            root: None,
            ranks: RandomState::new(),
            drawn: 0,
        }
    }
}

impl<P: Place> Stretches<P> {
    pub(super) fn add(&mut self, stretch: Stretch<P>, id: WatchId) {
        if let Some(ids) = find(&mut self.root, &stretch) {
            ids.add(id);
            return;
        }
        self.drawn = self.drawn.wrapping_add(1);
        let node = Node {
            furthest: stretch.end().clone(),
            ids: Ids::One(id),
            rank: self.ranks.hash_one(self.drawn),
            before: None,
            after: None,
            stretch,
        };
        put(&mut self.root, Box::new(node));
    }

    pub(super) fn remove(&mut self, stretch: &Stretch<P>, id: WatchId) {
        let ids = find(&mut self.root, stretch);
        if ids.is_some_and(|ids| ids.remove(id) == Left::Nothing) {
            take(&mut self.root, stretch);
        }
    }

    pub(super) fn at(&self, place: &P, found: &mut Vec<WatchId>) {
        look(self.root.as_deref(), &|start| start <= place, place, found);
    }

    pub(super) fn within(&self, stretch: &Stretch<P>, found: &mut Vec<WatchId>) {
        let starts = |start: &P| is_past(stretch.end(), start);
        look(self.root.as_deref(), &starts, stretch.start(), found);
    }
}

/// Adds to `found` those of `tree` that reach past `from` and start where
/// `starts` holds, which holds of none after one it does not hold of.
fn look<P: Place>(
    tree: Option<&Node<P>>,
    starts: &impl Fn(&P) -> bool,
    from: &P,
    found: &mut Vec<WatchId>,
) {
    let Some(node) = tree.filter(|node| is_past(&node.furthest, from)) else {
        return;
    };
    look(node.before.as_deref(), starts, from, found);
    if starts(node.stretch.start()) {
        if is_past(node.stretch.end(), from) {
            found.extend(node.ids.each());
        }
        look(node.after.as_deref(), starts, from, found);
    }
}

/// Who watches exactly `stretch`.
fn find<'t, P: Place>(tree: &'t mut Tree<P>, stretch: &Stretch<P>) -> Option<&'t mut Ids> {
    let mut next = tree;
    while let Some(node) = next {
        next = match stretch.cmp(&node.stretch) {
            Ordering::Less => &mut node.before,
            Ordering::Greater => &mut node.after,
            Ordering::Equal => return Some(&mut node.ids),
        };
    }
    None
}

/// Puts `new`, whose stretch is not in `tree`, there.
fn put<P: Place>(tree: &mut Tree<P>, mut new: Box<Node<P>>) {
    match tree {
        Some(node) if node.rank >= new.rank => {
            let side = match new.stretch.cmp(&node.stretch) {
                Ordering::Less => &mut node.before,
                Ordering::Equal | Ordering::Greater => &mut node.after,
            };
            put(side, new);
            node.reach();
        }
        _ => {
            (new.before, new.after) = cut(tree.take(), &new.stretch);
            new.reach();
            *tree = Some(new);
        }
    }
}

/// Those of `tree` before `at`, and those after it.
fn cut<P: Place>(tree: Tree<P>, at: &Stretch<P>) -> (Tree<P>, Tree<P>) {
    let Some(mut node) = tree else {
        return (None, None);
    };
    match node.stretch.cmp(at) {
        Ordering::Less => {
            let (before, after) = cut(node.after.take(), at);
            node.after = before;
            node.reach();
            (Some(node), after)
        }
        Ordering::Equal | Ordering::Greater => {
            let (before, after) = cut(node.before.take(), at);
            node.before = after;
            node.reach();
            (before, Some(node))
        }
    }
}

/// Removes `stretch` from `tree`.
fn take<P: Place>(tree: &mut Tree<P>, stretch: &Stretch<P>) {
    let Some(node) = tree else {
        return;
    };
    match stretch.cmp(&node.stretch) {
        Ordering::Less => take(&mut node.before, stretch),
        Ordering::Greater => take(&mut node.after, stretch),
        Ordering::Equal => {
            let (before, after) = (node.before.take(), node.after.take());
            *tree = joined(before, after);
            return;
        }
    }
    node.reach();
}

/// All of `before` and `after`, which comes after all of it.
fn joined<P: Place>(before: Tree<P>, after: Tree<P>) -> Tree<P> {
    let (mut one, mut other) = match (before, after) {
        (Some(one), Some(other)) => (one, other),
        (one, other) => return one.or(other),
    };
    if one.rank >= other.rank {
        one.after = joined(one.after.take(), Some(other));
        one.reach();
        Some(one)
    } else {
        other.before = joined(Some(one), other.before.take());
        other.reach();
        Some(other)
    }
}

impl<P: Place> Node<P> {
    /// Says how far it reaches, now that those under it changed.
    fn reach(&mut self) {
        let under = [&self.before, &self.after].into_iter().flatten();
        let furthest = under
            .map(|node| &node.furthest)
            .fold(self.stretch.end(), Ord::max);
        if self.furthest != *furthest {
            let _was = mem::replace(&mut self.furthest, furthest.clone());
        }
    }
}

#[cfg(test)]
mod tests {
    use std::ops::RangeFrom;

    use super::{Node, Stretch, Stretches, WatchId};

    fn stretch(at: u16) -> Stretch<Box<[u8]>> {
        Stretch::of(at.to_be_bytes().into())
    }

    /// Counts in `count` those of `tree`, none of which is above one of a
    /// higher rank.
    fn ranked<P>(tree: Option<&Node<P>>, above: u64, count: &mut RangeFrom<usize>) {
        if let Some(node) = tree {
            assert!(node.rank <= above);
            let _counted = count.next();
            ranked(node.before.as_deref(), node.rank, count);
            ranked(node.after.as_deref(), node.rank, count);
        }
    }

    fn count(stretches: &Stretches<Box<[u8]>>) -> Option<usize> {
        let mut count = 0..;
        ranked(stretches.root.as_deref(), u64::MAX, &mut count);
        count.next()
    }

    #[test]
    fn it_is_as_deep_as_one_made_in_a_random_order() {
        let mut stretches = Stretches::default();
        for at in 0..256 {
            stretches.add(stretch(at), WatchId::new(at.into()));
        }
        assert_eq!(count(&stretches), Some(256));
        for at in (0..256).step_by(2) {
            stretches.remove(&stretch(at), WatchId::new(at.into()));
        }
        assert_eq!(count(&stretches), Some(128));
    }
}
