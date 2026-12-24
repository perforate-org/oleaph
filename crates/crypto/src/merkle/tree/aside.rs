//! Changes to the nodes of an arena, kept beside it until they are put in:
//! so that several threads change subtrees of one tree at a time, each on
//! nodes no other touches, and none has to wait for another.

use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::hash::{BuildHasherDefault, Hasher};

use super::{Batch, Below, Child, Fork, Place, Root};
use crate::merkle::Digest;
use crate::merkle::arena::{Arena, At, Generation, Node, Nodes};
use crate::merkle::bits::Side;
use crate::merkle::plot::Bed;

/// Hashes places in an arena, which nobody chooses: far faster than what
/// keeps keys that somebody does apart.
#[derive(Default)]
struct Spread(u64);

impl Hasher for Spread {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        for byte in bytes {
            self.write_u32((*byte).into());
        }
    }

    fn write_u32(&mut self, i: u32) {
        // The table goes by the first and the last bits: both take all of the
        // place's, by the golden ratio.
        let spread = (self.0 ^ u64::from(i)).wrapping_mul(0x9e37_79b9_7f4a_7c15);
        self.0 = spread ^ (spread >> 32);
    }
}

/// An arena as it is with changes that are not in it yet.
///
/// Nodes made since are numbered from its end on: their places in the arena
/// are known once they are [put in](Changes::put_in).
struct Aside<'arena, N: Node> {
    arena: &'arena Arena<N>,
    changes: Changes<N>,
}

/// What changed in an arena.
struct Changes<N: Node> {
    /// How many places the arena had.
    before: usize,
    /// The arena's nodes that changed and are still there, as they are now.
    changed: HashMap<At, N, BuildHasherDefault<Spread>>,
    /// The changes to them, in the order they were made.
    parts: Vec<(At, N::Part)>,
    /// The arena's nodes that were taken out.
    freed: Vec<At>,
    /// The nodes made since, but for those taken out again.
    made: Vec<Option<N>>,
}

impl<'arena, N: Node> Aside<'arena, N> {
    /// `arena` as it is.
    fn new(arena: &'arena Arena<N>) -> Self {
        Self {
            arena,
            changes: Changes {
                before: arena.len(),
                changed: HashMap::default(),
                parts: Vec::new(),
                freed: Vec::new(),
                made: Vec::new(),
            },
        }
    }
}

impl<N: Node> Changes<N> {
    /// Which of the nodes made since is at `at`, if one is.
    fn made(&self, at: At) -> Option<usize> {
        at.index()?.checked_sub(self.before)
    }

    /// Puts all but the nodes made since in `arena`, in generation `now`,
    /// each part as `known` gives it; and gives those nodes.
    fn put_in(
        self,
        arena: &mut Arena<N>,
        now: Generation,
        known: impl Fn(N::Part) -> N::Part,
    ) -> Vec<Option<N>> {
        for (at, part) in self.parts {
            if self.changed.contains_key(&at) {
                let _was = arena.change(at, now, known(part));
            }
        }
        for at in self.freed {
            arena.free(at, now);
        }
        self.made
    }
}

impl<N: Node> Nodes<N> for Aside<'_, N> {
    fn get(&self, at: At) -> Option<&N> {
        match self.changes.made(at) {
            Some(made) => self.changes.made.get(made)?.as_ref(),
            None => self.changes.changed.get(&at).or_else(|| self.arena.get(at)),
        }
    }

    fn change(&mut self, at: At, _: Generation, part: N::Part) -> Option<N::Part> {
        if let Some(made) = self.changes.made(at) {
            return self.changes.made.get_mut(made)?.as_mut()?.swap(part);
        }
        let node = match self.changes.changed.entry(at) {
            Entry::Occupied(changed) => changed.into_mut(),
            Entry::Vacant(first) => first.insert(self.arena.get(at)?.clone()),
        };
        let was = node.swap(part.clone())?;
        self.changes.parts.push((at, part));
        Some(was)
    }

    fn put(&mut self, node: N, _: Generation) -> Option<At> {
        let at = At::new(self.changes.before.checked_add(self.changes.made.len())?)?;
        self.changes.made.push(Some(node));
        Some(at)
    }

    fn free(&mut self, at: At, _: Generation) {
        if let Some(made) = self.changes.made(at) {
            if let Some(made) = self.changes.made.get_mut(made) {
                *made = None;
            }
        } else {
            let _changed = self.changes.changed.remove(&at);
            self.changes.freed.push(at);
        }
    }
}

/// Where the nodes made beside an arena are in it.
struct Settled {
    before: usize,
    made: Vec<Option<At>>,
}

impl Settled {
    /// Puts the nodes `made` beside `arena`, when it had `before` places, in
    /// it as they are, in generation `now`.
    fn put<N: Node>(
        arena: &mut Arena<N>,
        now: Generation,
        (before, made): (usize, impl Iterator<Item = Option<N>>),
    ) -> Self {
        Self {
            before,
            made: made.map(|node| arena.put(node?, now)).collect(),
        }
    }

    /// Hands `tell` each of the nodes `made` that is still there, as it was
    /// beside the arena, with where it is now.
    fn each<N>(&self, made: Vec<Option<N>>, mut tell: impl FnMut(At, N)) {
        for (at, node) in self.made.iter().zip(made) {
            if let Some((at, node)) = at.zip(node) {
                tell(at, node);
            }
        }
    }

    /// Where the node is that was at `at` beside the arena.
    fn of(&self, at: At) -> At {
        let made = at.index().and_then(|at| at.checked_sub(self.before));
        made.and_then(|made| *self.made.get(made)?).unwrap_or(at)
    }
}

/// The nodes of a tree with changes that are not in it yet.
struct Beside<'tree> {
    beds: Aside<'tree, Bed>,
    forks: Aside<'tree, Fork>,
}

/// What changed in the nodes of a tree.
struct Changed {
    beds: Changes<Bed>,
    forks: Changes<Fork>,
}

/// What a subtree became beside its tree.
pub(super) struct Grown {
    /// Where it is among the nodes beside the tree's.
    root: Root,
    /// How many keys it has more than before, and how many fewer.
    more: usize,
    fewer: usize,
    changed: Changed,
}

impl Grown {
    /// What the subtree at `root` becomes by `change`, beside the nodes `beds`
    /// and `forks` of its tree, which is in generation `now`.
    pub(super) fn of<E>(
        nodes: (&Arena<Bed>, &Arena<Fork>),
        root: (Place, Digest),
        now: Generation,
        change: impl FnOnce(&mut Batch<'_>) -> Result<(), E>,
    ) -> Result<Self, E> {
        // Half of all numbers, so that it counts up and down alike.
        const HAD: usize = usize::MAX >> 1;
        let mut beside = Beside::new(nodes);
        let (mut root, mut len) = (Some(root), HAD);
        let mut batch = beside.batch((&mut root, &mut len), now);
        change(&mut batch)?;
        drop(batch);
        Ok(Self {
            root,
            more: len.saturating_sub(HAD),
            fewer: HAD.saturating_sub(len),
            changed: beside.into_changed(),
        })
    }

    /// Puts it in the nodes `beds` and `forks` of the tree, in generation
    /// `now`, has `len` count its keys, and gives where it is.
    pub(super) fn put_in(
        self,
        nodes: (&mut Arena<Bed>, &mut Arena<Fork>),
        len: &mut usize,
        now: Generation,
    ) -> Root {
        *len = len.saturating_add(self.more).saturating_sub(self.fewer);
        let (place, hash) = self.root.unzip();
        self.changed.put_in(nodes, now, place).zip(hash)
    }
}

impl<'tree> Beside<'tree> {
    /// The nodes `beds` and `forks` of a tree as they are.
    fn new((beds, forks): (&'tree Arena<Bed>, &'tree Arena<Fork>)) -> Self {
        Self {
            beds: Aside::new(beds),
            forks: Aside::new(forks),
        }
    }

    /// Changes to the subtree at `root`, of which `len` counts the keys, to
    /// be put in in generation `now`.
    fn batch<'to>(
        &'to mut self,
        subtree: (&'to mut Root, &'to mut usize),
        now: Generation,
    ) -> Batch<'to> {
        Batch::over((&mut self.beds, &mut self.forks), subtree, now)
    }

    /// What changed.
    fn into_changed(self) -> Changed {
        Changed {
            beds: self.beds.changes,
            forks: self.forks.changes,
        }
    }
}

impl Changed {
    /// Puts the changes in the nodes `beds` and `forks` of the tree, in
    /// generation `now`, and gives where the node is that was at `root`
    /// beside them.
    fn put_in(
        self,
        (beds, forks): (&mut Arena<Bed>, &mut Arena<Fork>),
        now: Generation,
        root: Option<Place>,
    ) -> Option<Place> {
        let had = self.beds.before;
        let made = self.beds.put_in(beds, now, |part| part);
        let beds = &Settled::put(beds, now, (had, made.into_iter()));
        // Branches made since name one another, so all are put in before any
        // is told where the others are.
        let forked = (self.forks.before, self.forks.made.iter().copied());
        let nodes = &Settled::put(forks, now, forked);
        let known = |(went, child): (Side, Child)| {
            let node = match child.node {
                Below::Bed(bed) => Below::Bed(beds.of(bed)),
                Below::Fork { node, edge } => Below::Fork {
                    node: nodes.of(node),
                    edge: beds.of(edge),
                },
            };
            (went, Child { node, ..child })
        };
        let parted = self.forks.put_in(forks, now, known);
        nodes.each(parted, |at, fork| {
            let _left = forks.change(at, now, known((Side::Left, fork.left)));
            let _right = forks.change(at, now, known((Side::Right, fork.right)));
        });
        root.map(|root| match root {
            Place::Bed(bed) => Place::Bed(beds.of(bed)),
            Place::Fork(fork) => Place::Fork(nodes.of(fork)),
        })
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::hash::Hasher as _;

    use super::Spread;

    #[test]
    fn places_are_hashed_apart() {
        let hash = |places: [u32; 2]| {
            let mut spread = Spread::default();
            for place in places {
                spread.write_u32(place);
            }
            spread.finish()
        };
        let pairs = (0..64).flat_map(|first| (0..64).map(move |then| [first, then]));
        let hashes: BTreeSet<u64> = pairs.map(hash).collect();
        assert_eq!(hashes.len(), 4096);
        let mut bytes = Spread::default();
        bytes.write(&[7, 9]);
        assert_eq!(bytes.finish(), hash([7, 9]), "one by one");
    }

    #[test]
    fn the_first_and_the_last_bits_of_hashes_are_as_many_of_each() {
        for (step, shift) in [(1, 0), (1, 57), (128, 0), (128, 57)] {
            let mut of_bits = [0_u32; 128];
            for place in 0..1024 {
                let mut spread = Spread::default();
                spread.write_u32(place * step);
                let bits = (spread.finish() >> shift) & 127;
                of_bits[usize::try_from(bits).unwrap()] += 1;
            }
            // Eight each, were they alike.
            assert!(of_bits.iter().all(|many| *many < 24), "{of_bits:?}");
        }
    }
}
