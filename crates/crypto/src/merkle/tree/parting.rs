//! Parting a tree in two where it is, however many keys it holds.
//!
//! Both trees go on over the same nodes, and each hangs what it keeps under
//! branches of its own: of all branches only those are changed that have keys
//! on both sides of where the tree parts, which are on one path.
//!
//! What a tree no longer holds then lies in its arenas still. It is taken out
//! a little at a time ([`Leavings::sweep`]), so that no write waits for it.

use super::batch::{Batch, ends};
use super::{Bed, Fork, Place, Root, hung};
use crate::merkle::arena::{Arena, At, Generation, Nodes as _};

/// How many nodes are taken out at a time: about as much work as a hundred
/// writes.
const SWEPT: usize = 256;

/// Nodes that a tree does not hold any more, and that are yet to be taken
/// out.
#[derive(Debug, Clone, Default)]
pub(super) struct Leavings {
    /// Each with everything below it.
    subtrees: Vec<Place>,
    /// Each alone.
    nodes: Vec<Place>,
}

/// What is left to do of taking a range out.
#[derive(Clone, Copy)]
enum Step {
    /// Take it out of the subtree here.
    Part(Root),
    /// Hang what is left of its two sides, those done last, on a branch.
    Join(At),
}

/// Where the keys of a subtree lie, as to a range.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Lies {
    Within,
    Beside,
    Across,
}

impl Leavings {
    pub(super) const fn new() -> Self {
        Self {
            subtrees: Vec::new(),
            nodes: Vec::new(),
        }
    }

    /// Adds the node at `place`, and all below it.
    fn add(&mut self, place: Place) {
        self.subtrees.push(place);
    }

    /// The next node to take out: those below it come later.
    fn next(&mut self, forks: &Arena<Fork>) -> Option<Place> {
        if let Some(node) = self.nodes.pop() {
            return Some(node);
        }
        let next = self.subtrees.pop()?;
        if let Place::Fork(at) = next
            && let Some(fork) = forks.get(at)
        {
            let below = [fork.right.node.place(), fork.left.node.place()];
            self.subtrees.extend(below);
        }
        Some(next)
    }

    /// Takes some of them out of `beds` and `forks`, in `generation`.
    pub(super) fn sweep(
        &mut self,
        (beds, forks): (&mut Arena<Bed>, &mut Arena<Fork>),
        generation: Generation,
    ) {
        for _ in 0..SWEPT {
            match self.next(forks) {
                Some(Place::Bed(at)) => beds.free(at, generation),
                Some(Place::Fork(at)) => forks.free(at, generation),
                None => return,
            }
        }
    }

    /// Those, and `bare`, which hold nothing for a tree over the same nodes.
    pub(super) fn and(&self, bare: impl IntoIterator<Item = Place>) -> Self {
        let mut all = self.clone();
        all.nodes.extend(bare);
        all
    }
}

/// The nodes of a tree, as what is to go is taken out of it.
pub(super) struct Parting<'t> {
    beds: &'t mut Arena<Bed>,
    forks: &'t mut Arena<Fork>,
    left: &'t mut Leavings,
    generation: Generation,
}

impl<'t> Parting<'t> {
    /// That of `beds` and `forks` in `generation`: what goes is among `left`
    /// after.
    pub(super) const fn new(
        (beds, forks): (&'t mut Arena<Bed>, &'t mut Arena<Fork>),
        left: &'t mut Leavings,
        generation: Generation,
    ) -> Self {
        Self {
            beds,
            forks,
            left,
            generation,
        }
    }

    /// Takes every key from `start` on to before `end`, if there is one, and
    /// every plot whose smallest key is there, out of the tree below `root`,
    /// subtrees of nothing else whole, and gives the root of what is left.
    pub(super) fn take_out(self, root: Root, start: &[u8], end: Option<&[u8]>) -> Root {
        let mut steps = vec![Step::Part(root)];
        let mut done: Vec<Root> = Vec::new();
        while let Some(step) = steps.pop() {
            let left = match step {
                Step::Part(None) => None,
                Step::Part(Some((place, hash))) => match (self.lies(place, start, end), place) {
                    (Lies::Within, _) => {
                        self.left.add(place);
                        None
                    }
                    (Lies::Across, Place::Fork(at)) => {
                        steps.push(Step::Join(at));
                        steps.extend(self.sides(at).map(Step::Part));
                        continue;
                    }
                    (Lies::Across, Place::Bed(_)) | (Lies::Beside, _) => Some((place, hash)),
                },
                Step::Join(at) => {
                    let right = done.pop().flatten();
                    let left = done.pop().flatten();
                    hung((&mut *self.forks, self.generation), at, (left, right))
                }
            };
            done.push(left);
        }
        let mut whole = done.pop().flatten();
        // Those left are in the bunches that hold others too.
        Batch::over((self.beds, self.forks), &mut whole, self.generation).clear(start, end);
        whole
    }

    /// What is on the sides of the branch at `at`: the right first.
    fn sides(&self, at: At) -> [Root; 2] {
        let fork = self.forks.get(at);
        let sides = fork.map(|fork| [fork.right, fork.left]);
        sides.map_or([None; 2], |sides| {
            sides.map(|child| Some((child.node.place(), child.hash)))
        })
    }

    /// Where the keys below `place` lie, as to those from `start` on to before
    /// `end`, if there is one.
    fn lies(&self, place: Place, start: &[u8], end: Option<&[u8]>) -> Lies {
        let Some((first, last)) = ends((&*self.beds, &*self.forks), place) else {
            return Lies::Across;
        };
        let is_before = |key: &[u8]| end.is_none_or(|end| key < end);
        if first >= start && is_before(last) {
            Lies::Within
        } else if last.cmp(start).is_lt() || !is_before(first) {
            Lies::Beside
        } else {
            Lies::Across
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::ops::Bound;

    use proptest::prelude::*;

    use super::SWEPT;
    use crate::merkle::{Digest, Plot, Stand, Tree};

    type Model = BTreeMap<Vec<u8>, Digest>;

    /// More nodes than any tree here has.
    const PLACES: usize = 1 << 13;

    const ALL: (Bound<&[u8]>, Bound<&[u8]>) = (Bound::Unbounded, Bound::Unbounded);

    fn digest(content: usize) -> Digest {
        Digest::of(&content.to_le_bytes())
    }

    /// Keys that are often close to one another.
    fn key() -> impl Strategy<Value = Vec<u8>> {
        let short = proptest::collection::vec(prop_oneof![0u8..4, any::<u8>()], 0..5);
        let long = (0u8..3, 0u8..3).prop_map(|(of, last)| [vec![of; 300], vec![last]].concat());
        prop_oneof![9 => short, 1 => long]
    }

    fn writes(most: usize) -> impl Strategy<Value = Vec<(Vec<u8>, Option<u8>)>> {
        let content = proptest::option::weighted(0.8, any::<u8>());
        proptest::collection::vec((key(), content), 0..most)
    }

    /// Writes to a tree, and to `model`, what it holds.
    fn write(tree: &mut Tree, model: &mut Model, writes: &[(Vec<u8>, Option<u8>)]) {
        let mut batch = tree.batch();
        for (key, content) in writes {
            let content = content.map(|content| Digest::of(&[content]));
            let (held, known) = match content {
                Some(new) => (batch.insert(key, new), model.insert(key.clone(), new)),
                None => (batch.remove(key), model.remove(key)),
            };
            assert_eq!(held, known);
        }
    }

    /// The root of a tree grown of `model` alone.
    fn root(model: &Model) -> Digest {
        let mut tree = Tree::new();
        for (key, held) in model {
            let _new = tree.insert(key, *held);
        }
        tree.root()
    }

    /// Seals `tree` until it swept all it no longer holds, lets every seal go,
    /// and checks that no node is left but its own.
    fn swept(tree: &mut Tree) {
        for _ in 0..=PLACES.div_ceil(SWEPT) {
            let _sealed = tree.seal();
        }
        let last = tree.seal();
        tree.release(&last);
        assert!(tree.left.subtrees.is_empty() && tree.left.nodes.is_empty());
        let (beds, forks) = (tree.beds.places().1, tree.forks.places().1);
        assert_eq!(forks, beds.saturating_sub(1), "each of its own");
        let held = tree.witness(ALL).verify(tree.root(), ALL).unwrap().len();
        assert!(beds <= held, "none without a key");
    }

    proptest! {
        /// A tree that split holds what a map that did holds, and so does the
        /// new one, with the roots of trees grown of those keys alone: also
        /// once each changed, and split again.
        #[test]
        fn both_halves_are_trees_of_their_keys(
            before in proptest::collection::vec(writes(80), 1..3),
            splits in proptest::collection::vec(
                (key(), proptest::option::of(key()), writes(20), writes(20)),
                1..4,
            ),
        ) {
            let (mut tree, mut model) = (Tree::new(), Model::new());
            for writes in &before {
                write(&mut tree, &mut model, writes);
                let _sealed = tree.seal();
            }
            for (start, end, own, others) in splits {
                let sealed = tree.seal();
                let then = model.clone();
                let mut right = tree.split_off(&start, end.as_deref());
                let is_right = |key: &[u8]| {
                    key >= start.as_slice() && end.as_deref().is_none_or(|end| key < end)
                };
                let mut moved: Model = then.clone();
                moved.retain(|key, _| is_right(key));
                model.retain(|key, _| !is_right(key));
                prop_assert_eq!(tree.root(), root(&model));
                prop_assert_eq!(right.root(), root(&moved));
                prop_assert_eq!(right.witness_at(&sealed, ALL), None, "not its seal");

                write(&mut tree, &mut model, &own);
                write(&mut right, &mut moved, &others);
                prop_assert_eq!((tree.root(), tree.len()), (root(&model), model.len()));
                prop_assert_eq!((right.root(), right.len()), (root(&moved), moved.len()));
                let shown = tree.witness_at(&sealed, ALL).unwrap();
                let shown = shown.verify(root(&then), ALL).unwrap().len();
                prop_assert_eq!(shown, then.len(), "a seal keeps all it had");
                swept(&mut right);
                prop_assert_eq!(right.root(), root(&moved), "swept");
            }
            swept(&mut tree);
            prop_assert_eq!(tree.root(), root(&model), "swept");
        }
    }

    #[test]
    fn a_plot_goes_with_its_smallest_key() {
        let mut tree = Tree::new();
        let plot = |keys: [u8; 2]| {
            let leaves = keys.map(|key| [key]);
            let leaves = leaves.iter().map(|key| Stand::leaf(key, digest(1)));
            Plot::new(&Stand::over(leaves).unwrap(), keys[0].into())
        };
        for keys in [[0, 1], [0x40, 0x41], [0x80, 0x81]] {
            assert!(tree.batch().plant(plot(keys)));
        }
        let right = tree.split_off(&[0x40], Some(&[0x81]));
        let place = |of: &Tree, key| of.plot(&[key]).map(Plot::place);
        assert_eq!(
            [0, 0x40, 0x80].map(|key| place(&tree, key)),
            [Some(0), None, None]
        );
        let moved = [None, Some(0x40), Some(0x80)];
        assert_eq!([0, 0x40, 0x80].map(|key| place(&right, key)), moved);
    }

    #[test]
    fn a_split_leaves_every_node_where_it_is() {
        let mut tree = Tree::new();
        for key in 0..10_000_usize {
            let _new = tree.insert(&key.to_be_bytes(), digest(key));
        }
        let (beds, forks) = (tree.beds.places().1, tree.forks.places().1);
        let mut right = tree.split_off(&5_003_usize.to_be_bytes(), None);
        for half in [&tree, &right] {
            assert!(half.beds.places().1.abs_diff(beds) < 4, "but on the path");
            assert!(
                half.forks.places().1.abs_diff(forks) < 40,
                "but on the path"
            );
        }
        assert_eq!((tree.len(), right.len()), (5_003, 4_997));
        swept(&mut right);
        assert!(right.beds.places().1 < beds.div_ceil(2) + 4, "let go");
    }

    #[test]
    fn a_split_goes_down_one_path_alone() {
        let mut tree = Tree::new();
        for key in 0..10_000_usize {
            let _new = tree.insert(&key.to_be_bytes(), digest(key));
        }
        let start = 5_003_usize.to_be_bytes();
        let generation = tree.generation;
        let mut left = super::Leavings::new();
        let nodes = (&mut tree.beds, &mut tree.forks);
        let parting = super::Parting::new(nodes, &mut left, generation);
        let mut pending: Vec<_> = tree.root.iter().map(|(root, _)| *root).collect();
        let mut across = 0_usize;
        while let Some(place) = pending.pop() {
            if let (super::Lies::Across, super::Place::Fork(at)) =
                (parting.lies(place, &start, None), place)
            {
                across += 1;
                pending.extend(parting.sides(at).into_iter().flatten().map(|(on, _)| on));
            }
        }
        assert!((1..40).contains(&across), "{across} branches");
    }
}
