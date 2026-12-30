//! Making a [`Witness`] of a tree as a seal names it.

use std::cmp::Ordering;
use std::ops::Bound;

use super::{Fork, Place, Sealed};
use crate::merkle::arena::{Arena, At, Nodes as _};
use crate::merkle::bits::{Side, side};
use crate::merkle::bunch::{cut_down, furthest};
use crate::merkle::plot::{Bed, Plot};
use crate::merkle::stand::Stand;
use crate::merkle::twig::Twig;
use crate::merkle::witness::{Item, Span, Witness};
use crate::merkle::{Digest, Leaves};

/// The leaves of a plot could not be read.
pub(super) struct Shut;

/// Reads a tree as it was sealed.
pub(super) struct Reading<'tree, F> {
    beds: &'tree Arena<Bed>,
    forks: &'tree Arena<Fork>,
    sealed: Sealed,
    /// Reads the leaves of a plot.
    open: F,
    /// The plot opened last: the keys nearest to a range on either side,
    /// and those in it, are often in one.
    opened: Option<(At, Leaves)>,
}

/// The keys a witness shows: those between the nearest keys outside the
/// range on either side, or without end where there is none.
struct Shown {
    below: Option<Vec<u8>>,
    above: Option<Vec<u8>>,
}

impl Shown {
    /// Whether a subtree whose keys run from `first` to `last` holds a key
    /// it shows.
    fn meets(&self, first: &[u8], last: &[u8]) -> bool {
        let below = self.below.as_deref();
        let above = self.above.as_deref();
        below.is_none_or(|below| last.cmp(below) != Ordering::Less)
            && above.is_none_or(|above| first.cmp(above) != Ordering::Greater)
    }
}

impl<'tree, F: FnMut(&Plot) -> Option<Leaves>> Reading<'tree, F> {
    /// Reads the tree of `beds` and `forks` as it was `sealed`.
    pub(super) const fn new(
        (beds, forks): (&'tree Arena<Bed>, &'tree Arena<Fork>),
        sealed: Sealed,
        open: F,
    ) -> Self {
        Self {
            beds,
            forks,
            sealed,
            open,
            opened: None,
        }
    }

    /// The tree cut down to what shows `range`.
    pub(super) fn witness(mut self, range: (Bound<&[u8]>, Bound<&[u8]>)) -> Result<Witness, Shut> {
        let Some(root) = self.sealed.root else {
            return Ok(Witness::new(vec![Item::Empty]));
        };
        let span = Span::new(range);
        if span.is_empty() {
            return Ok(Witness::new(vec![Item::Pruned(self.sealed.hash)]));
        }
        let shown = Shown {
            below: self.nearest(root, |key| span.is_below(key), Side::Right)?,
            above: self.nearest(root, |key| span.is_above(key), Side::Left)?,
        };
        let mut items = Vec::new();
        let mut pending = vec![(root, self.sealed.hash)];
        while let Some((place, hash)) = pending.pop() {
            let ends = self.ends(place);
            if ends.is_some_and(|(first, last)| !shown.meets(first, last)) {
                items.push(Item::Pruned(hash));
                continue;
            }
            let fork = match place {
                Place::Bed(at) => {
                    items.extend(self.shown(at, &shown)?);
                    continue;
                }
                Place::Fork(at) => self.fork(at),
            };
            if let Some(Fork { at, left, right }) = fork {
                items.push(Item::Fork(at));
                pending.push((right.node.place(), right.hash));
                pending.push((left.node.place(), left.hash));
            }
        }
        Ok(Witness::new(items))
    }

    /// The smallest and the largest key that starts with `prefix`.
    pub(super) fn under(&self, prefix: &[u8]) -> Option<(&'tree [u8], &'tree [u8])> {
        let mut place = self.sealed.root?;
        loop {
            let (first, last) = self.ends(place)?;
            if first.starts_with(prefix) && last.starts_with(prefix) {
                return Some((first, last));
            }
            match place {
                Place::Fork(at) => {
                    let fork = self.fork(at)?;
                    place = fork.child(side(prefix, fork.at)).node.place();
                }
                Place::Bed(at) => {
                    let names = self.beds.get(at)?.bunch()?.names();
                    let mut names = names.filter(|key| key.starts_with(prefix));
                    let one = names.next()?;
                    return Some((one, names.next_back().unwrap_or(one)));
                }
            }
        }
    }

    /// The first key after `key`, unless that lies in a plot.
    pub(super) fn after(&self, key: &[u8]) -> Option<&'tree [u8]> {
        let mut place = self.sealed.root?;
        let mut next = None;
        loop {
            let (first, last) = self.ends(place)?;
            if key < first {
                return Some(first);
            }
            if last <= key {
                return next;
            }
            let fork = match place {
                Place::Fork(at) => self.fork(at)?,
                Place::Bed(at) => {
                    let mut names = self.beds.get(at)?.bunch()?.names();
                    return names.find(|name| key < *name);
                }
            };
            let right = fork.child(Side::Right).node.place();
            let start = self.edge(right, Side::Left)?;
            place = if key < start {
                next = Some(start);
                fork.child(Side::Left).node.place()
            } else {
                right
            };
        }
    }

    /// The subtree from the key `first` to `last`, cut as [`Tree::twigs`]
    /// says.
    ///
    /// [`Tree::twigs`]: super::Tree::twigs
    pub(super) fn twigs(
        &self,
        (first, last): (&[u8], &[u8]),
        mut cut: impl FnMut(&[u8], &[u8]) -> bool,
    ) -> Option<Vec<Twig>> {
        let mut top = (self.sealed.root?, self.sealed.hash);
        while self.ends(top.0)? != (first, last) {
            let fork = match top.0 {
                Place::Fork(at) => self.fork(at)?,
                Place::Bed(at) => return self.within(at, (first, last)).map(|twig| vec![twig]),
            };
            let child = fork.child(side(first, fork.at));
            top = (child.node.place(), child.hash);
        }
        let mut twigs = Vec::new();
        let mut pending = vec![top];
        while let Some((place, hash)) = pending.pop() {
            let ends = self.ends(place)?;
            match place {
                Place::Fork(at) if cut(ends.0, ends.1) => {
                    let Fork { left, right, .. } = self.fork(at)?;
                    pending.push((right.node.place(), right.hash));
                    pending.push((left.node.place(), left.hash));
                }
                Place::Fork(_) | Place::Bed(_) => twigs.push(Twig::new(ends, hash)),
            }
        }
        Some(twigs)
    }

    /// The hashes of the beds whose keys all lie from `first` to `last`.
    pub(super) fn tips(&self, first: &[u8], last: &[u8]) -> Vec<Digest> {
        let mut tips = Vec::new();
        let mut pending = Vec::from_iter(self.sealed.root.map(|root| (root, self.sealed.hash)));
        while let Some((place, hash)) = pending.pop() {
            let Some((start, end)) = self.ends(place) else {
                continue;
            };
            // None of one that is all before or all after them is looked at.
            if [(end, first), (last, start)]
                .iter()
                .any(|(one, next)| one < next)
            {
                continue;
            }
            if let Place::Fork(at) = place {
                let sides = self.fork(at).map(|fork| [fork.right, fork.left]);
                let sides = sides.into_iter().flatten();
                pending.extend(sides.map(|side| (side.node.place(), side.hash)));
            } else if first <= start && end <= last {
                tips.push(hash);
            }
        }
        tips
    }

    /// The subtree from the key `first` to `last` inside of the bunch at
    /// `at`.
    fn within(&self, at: At, (first, last): (&[u8], &[u8])) -> Option<Twig> {
        let leaves = self.beds.get(at)?.bunch()?.leaves();
        let leaves = leaves.filter(|(key, _)| (first..=last).contains(key));
        let stand = Stand::over(leaves.map(|(key, digest)| Stand::leaf(key, digest)))?;
        ((stand.first(), stand.last()) == (first, last)).then(|| Twig::from(&stand))
    }

    /// The part of a witness that shows what is `shown` of the bed at `at`.
    fn shown(&mut self, at: At, shown: &Shown) -> Result<Vec<Item>, Shut> {
        let wanted = |key: &[u8]| shown.meets(key, key);
        // A bunch changes where it is; a plot does not.
        if let Some(Bed::Bunch(bunch)) = self.beds.held(at, self.sealed.generation) {
            return Ok(cut_down(bunch.leaves(), wanted).unwrap_or_default());
        }
        let leaves = self.leaves(at)?.iter();
        let leaves = leaves.map(|(key, digest)| (key.as_slice(), *digest));
        Ok(cut_down(leaves, wanted).unwrap_or_default())
    }

    /// The leaves of the plot at `at`.
    fn leaves(&mut self, at: At) -> Result<&Leaves, Shut> {
        if self.opened.as_ref().is_none_or(|(opened, _)| *opened != at) {
            let plot = self.beds.get(at).and_then(Bed::plot).ok_or(Shut)?;
            self.opened = Some((at, (self.open)(plot).ok_or(Shut)?));
        }
        self.opened.as_ref().map(|(_, leaves)| leaves).ok_or(Shut)
    }

    /// The key under `from` that is nearest to the range among those that
    /// are `outside` it: the largest such key when `toward` is
    /// [`Side::Right`], the smallest when it is [`Side::Left`].
    fn nearest(
        &mut self,
        from: Place,
        outside: impl Fn(&[u8]) -> bool,
        toward: Side,
    ) -> Result<Option<Vec<u8>>, Shut> {
        let mut place = from;
        let at = loop {
            let node = match place {
                Place::Bed(at) => break at,
                Place::Fork(node) => node,
            };
            match self.nearer(node, &outside, toward) {
                Some(near) => place = near,
                None => return Ok(None),
            }
        };
        let Some(bed) = self.beds.get(at) else {
            return Ok(None);
        };
        // Its outermost key tells without its leaves in most trees' ends.
        if !bed.outermost(toward.other()).is_some_and(&outside) {
            return Ok(None);
        }
        if let Some(key) = bed.outermost(toward).filter(|key| outside(key)) {
            return Ok(Some(key.to_vec()));
        }
        let nearest = if let Some(bunch) = bed.bunch() {
            furthest(bunch.names(), outside, toward)
        } else {
            let names = self.leaves(at)?.iter().map(|(key, _)| key.as_slice());
            furthest(names, outside, toward)
        };
        Ok(nearest.map(<[u8]>::to_vec))
    }

    /// Which child of the branch at `node` holds the key [`Reading::nearest`] looks for.
    /// Keys on the left all come before those on the right: it is on the
    /// nearer side when that side's key nearest the other side is still
    /// outside.
    fn nearer(&self, node: At, outside: impl Fn(&[u8]) -> bool, toward: Side) -> Option<Place> {
        let fork = self.fork(node)?;
        let near = fork.child(toward).node.place();
        let far = fork.child(toward.other()).node.place();
        let edge = self.edge(near, toward.other())?;
        Some(if outside(edge) { near } else { far })
    }

    /// The branch at `at`.
    fn fork(&self, at: At) -> Option<Fork> {
        self.forks.held(at, self.sealed.generation)
    }

    /// The outermost key on one side of what is below `place`.
    fn edge(&self, place: Place, on: Side) -> Option<&'tree [u8]> {
        let bed = match place {
            Place::Bed(at) => at,
            Place::Fork(at) => {
                let fork = self.fork(at)?;
                fork.child(on).node.edge()
            }
        };
        self.beds.get(bed)?.outermost(on)
    }

    /// The smallest and the largest key below `place`.
    fn ends(&self, place: Place) -> Option<(&'tree [u8], &'tree [u8])> {
        Some((
            self.edge(place, Side::Left)?,
            self.edge(place, Side::Right)?,
        ))
    }
}
