//! The tree: a crit-bit tree whose branches carry the hashes of what they
//! branch to.
//!
//! Each branch splits its keys at the first bit where they differ, so the
//! shape follows from the keys alone. Keys may make the tree as deep as
//! it holds keys (`a`, `aa`, `aaa`, ...), and anyone allowed to write
//! chooses the keys, so nothing here recurses: every walk keeps its own
//! path.
//!
//! Most of a binary tree's branches are near its leaves, and a branch
//! takes more memory than a leaf. So a few leaves side by side are one
//! [`Bunch`], without the branches between them, and only the branches
//! above bunches are kept: bunches and branches each live in an
//! [`Arena`]. How leaves are bunched follows from the writes, but shows
//! in no hash or witness.
//!
//! A tree need not hold all its leaves itself: a [`Plot`] stands for a
//! subtree whose leaves are kept elsewhere, so that a tree over more keys
//! than fit in memory keeps only what is above its plots. One who changes
//! a key in a plot works out what the plot becomes, a [`Stand`], and
//! [turns](Batch::turn) it. What lies below the lowest branches, a bunch
//! or a plot, is a [`Bed`].
//!
//! [`Stand`]: super::Stand
//!
//! A tree can [`Tree::seal`] what it holds: the arenas keep what its nodes
//! held then, until [`Tree::release`] lets every seal that could ask go.
//!
//! A [`Batch`] keeps its place between its writes: the path to the last
//! key it met. The next key starts where it leaves that path, and a bed
//! or a branch is hashed as the path leaves it, once for all the writes
//! below it when they come in the order of their keys.
//!
//! A tree [splits](Tree::split_off) into two in place: both share the nodes,
//! and each copies those it changes.

mod aside;
mod batch;
mod parting;
mod reading;
mod tending;

pub use self::batch::Batch;
pub use self::tending::{Written, tend, write};

use std::ops::Bound;

use crate::merkle::arena::{Arena, At, Generation, Node, Nodes};
use crate::merkle::bits::{Position, Side, side};
use crate::merkle::plot::{Bed, Plot};
use crate::merkle::tree::aside::Grown;
use crate::merkle::tree::parting::{Leavings, Parting};
use crate::merkle::tree::reading::Reading;
use crate::merkle::twig::Twig;
use crate::merkle::witness::{Item, Witness};
use crate::merkle::{Digest, Leaves, empty, fork};

/// A branch: the keys below it agree up to `at`, and go left or right by
/// their bit there.
#[derive(Debug, Clone, Copy)]
struct Fork {
    at: Position,
    left: Child,
    right: Child,
}

/// What a branch knows of the node on one of its sides.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Child {
    node: Below,
    hash: Digest,
}

impl Child {
    /// What a branch among `forks` knows of the node at `place`, whose hash
    /// is `hash`, on its side `went`.
    fn of(
        forks: &(impl Nodes<Fork> + ?Sized),
        went: Side,
        (place, hash): (Place, Digest),
    ) -> Option<Self> {
        let node = match place {
            Place::Bed(bed) => Below::Bed(bed),
            Place::Fork(node) => Below::Fork {
                node,
                edge: forks.get(node)?.child(went).node.edge(),
            },
        };
        Some(Self { node, hash })
    }
}

/// A node below a branch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Below {
    Bed(At),
    /// Another branch, with the bed that has its outermost key on this
    /// side: the smallest on the left, the largest on the right.
    Fork {
        node: At,
        edge: At,
    },
}

impl Below {
    /// The bed with the outermost key.
    const fn edge(self) -> At {
        match self {
            Self::Bed(edge) | Self::Fork { edge, .. } => edge,
        }
    }

    const fn place(self) -> Place {
        match self {
            Self::Bed(bed) => Place::Bed(bed),
            Self::Fork { node, .. } => Place::Fork(node),
        }
    }
}

/// Where a node is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Place {
    Bed(At),
    Fork(At),
}

impl Fork {
    const fn child(&self, went: Side) -> &Child {
        match went {
            Side::Left => &self.left,
            Side::Right => &self.right,
        }
    }

    const fn child_mut(&mut self, went: Side) -> &mut Child {
        match went {
            Side::Left => &mut self.left,
            Side::Right => &mut self.right,
        }
    }

    fn hash(&self) -> Digest {
        fork(self.at, self.left.hash, self.right.hash)
    }
}

/// A write changes one child of a branch at a time: most branches are near
/// the leaves, where only one side of them changes from one seal to the
/// next.
impl Node for Fork {
    type Part = (Side, Child);

    fn swap(&mut self, (went, child): Self::Part) -> Option<Self::Part> {
        Some((went, std::mem::replace(self.child_mut(went), child)))
    }
}

/// The root of a tree and its hash: none of one that holds nothing.
type Root = Option<(Place, Digest)>;

/// An ordered Merkle tree: keys, each with the [`Digest`] of its content,
/// named all together by [`Tree::root`].
#[derive(Debug, Clone, Default)]
pub struct Tree {
    beds: Arena<Bed>,
    forks: Arena<Fork>,
    /// The root and its hash.
    root: Root,
    /// What it held that is still to be taken out.
    left: Leavings,
    /// The generation writes change nodes in now: as many as there were
    /// seals.
    generation: Generation,
    /// The first generation whose seal may still be read.
    kept: Generation,
}

/// What a tree held when it was sealed: read it with [`Tree::witness_at`]
/// until [`Tree::release`] lets it go.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sealed {
    generation: Generation,
    root: Option<Place>,
    hash: Digest,
}

impl Sealed {
    /// The root of what the tree held.
    #[must_use]
    pub const fn root(&self) -> Digest {
        self.hash
    }
}

impl Tree {
    /// A tree that holds nothing.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            beds: Arena::new(),
            forks: Arena::new(),
            root: None,
            left: Leavings::new(),
            generation: 0,
            kept: 0,
        }
    }

    /// Keeps what it holds now readable, however it changes after: until
    /// [`Tree::release`] lets this seal go.
    ///
    /// It also takes out some of what it no longer holds since it was
    /// [parted](Tree::split_off).
    pub fn seal(&mut self) -> Sealed {
        let nodes = (&mut self.beds, &mut self.forks);
        self.left.sweep(nodes, self.generation);
        let sealed = self.now();
        self.generation = self.generation.saturating_add(1);
        sealed
    }

    /// What a seal made now would name.
    fn now(&self) -> Sealed {
        Sealed {
            generation: self.generation,
            root: self.root.map(|(root, _)| root),
            hash: self.root(),
        }
    }

    /// Lets every seal before `sealed` go: the nodes only they named are
    /// made again, and what nodes held only for them is forgotten.
    pub fn release(&mut self, sealed: &Sealed) {
        self.kept = self.kept.max(sealed.generation);
        self.beds.release(self.kept);
        self.forks.release(self.kept);
    }

    /// The witness [`Tree::witness`] would have given when it was
    /// `sealed`, unless [`Tree::release`] let that seal go.
    #[must_use]
    pub fn witness_at(
        &self,
        sealed: &Sealed,
        range: (Bound<&[u8]>, Bound<&[u8]>),
    ) -> Option<Witness> {
        (self.kept..self.generation)
            .contains(&sealed.generation)
            .then(|| self.shut(sealed, range))
    }

    /// [`Tree::witness_at`] of a tree with plots: `open` reads the leaves
    /// of one, all of them in the order of their keys. `None` also when it
    /// could not. It opens those that hold a key in the range or the
    /// nearest key on either side of it.
    #[must_use]
    pub fn witness_open(
        &self,
        sealed: &Sealed,
        range: (Bound<&[u8]>, Bound<&[u8]>),
        open: impl FnMut(&Plot) -> Option<Leaves>,
    ) -> Option<Witness> {
        if !(self.kept..self.generation).contains(&sealed.generation) {
            return None;
        }
        Reading::new((&self.beds, &self.forks), *sealed, open)
            .witness(range)
            .ok()
    }

    /// [`Tree::witness`] of a tree with plots, whose leaves `open` reads as
    /// for [`Tree::witness_open`].
    #[must_use]
    pub fn witness_opening(
        &self,
        range: (Bound<&[u8]>, Bound<&[u8]>),
        open: impl FnMut(&Plot) -> Option<Leaves>,
    ) -> Option<Witness> {
        Reading::new((&self.beds, &self.forks), self.now(), open)
            .witness(range)
            .ok()
    }

    /// Moves every key from `start` on to before `end`, if there is one, and
    /// every plot whose smallest key is there, into a tree of their own.
    ///
    /// It takes no longer for a tree of many keys: the two share what neither
    /// changes. No seal made before is of the new tree.
    #[must_use]
    pub fn split_off(&mut self, start: &[u8], end: Option<&[u8]>) -> Self {
        let mut moved = self.shared();
        moved.take_out(&[], Some(start));
        if let Some(end) = end {
            moved.take_out(end, None);
        }
        self.take_out(start, end);
        moved
    }

    /// A tree that holds the same, over the same nodes.
    fn shared(&self) -> Self {
        let (beds, bare_beds) = self.beds.shared();
        let (forks, bare_forks) = self.forks.shared();
        let bare_beds = bare_beds.into_iter().map(Place::Bed);
        let bare = bare_beds.chain(bare_forks.into_iter().map(Place::Fork));
        Self {
            beds,
            forks,
            root: self.root,
            left: self.left.and(bare),
            generation: self.generation,
            kept: self.generation,
        }
    }

    /// Takes every key from `start` on to before `end`, if there is one, and
    /// every plot whose smallest key is there, out.
    fn take_out(&mut self, start: &[u8], end: Option<&[u8]>) {
        let nodes = (&mut self.beds, &mut self.forks);
        let parting = Parting::new(nodes, &mut self.left, self.generation);
        self.root = parting.take_out(self.root, start, end);
    }

    /// How many keys it holds.
    #[cfg(test)]
    fn len(&self) -> usize {
        let mut pending: Vec<_> = self.root.iter().map(|(root, _)| *root).collect();
        let mut len = 0_usize;
        while let Some(place) = pending.pop() {
            match place {
                Place::Fork(at) => {
                    let fork = self.forks.get(at).unwrap();
                    pending.extend([fork.left.node.place(), fork.right.node.place()]);
                }
                Place::Bed(at) => {
                    let held = match self.beds.get(at).unwrap() {
                        Bed::Bunch(bunch) => bunch.names().count(),
                        Bed::Plot(plot) => plot.stand().leaves(),
                    };
                    len = held.saturating_add(len);
                }
            }
        }
        len
    }

    /// Whether it holds no key.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.root.is_none()
    }

    /// The hash that names every key it holds and their digests.
    #[must_use]
    pub fn root(&self) -> Digest {
        self.root.map_or_else(empty, |(_, hash)| hash)
    }

    /// The digest of `key`'s content, if it holds `key`: `None` also for
    /// a key in a plot, see [`Tree::plot`].
    #[must_use]
    pub fn get(&self, key: &[u8]) -> Option<Digest> {
        let bunch = self.bed(key)?.bunch()?;
        bunch.digest(bunch.find(key).ok()?)
    }

    /// The plot that `key` is in, or would be in: its leaves tell whether
    /// the tree holds `key`.
    #[must_use]
    pub fn plot(&self, key: &[u8]) -> Option<&Plot> {
        let plot = self.bed(key)?.plot()?;
        plot.stand().takes(key).then_some(plot)
    }

    /// The bed the branches lead `key` to.
    fn bed(&self, key: &[u8]) -> Option<&Bed> {
        let (mut place, _) = self.root?;
        loop {
            match place {
                Place::Bed(at) => return self.beds.get(at),
                Place::Fork(at) => {
                    let fork = self.forks.get(at)?;
                    place = fork.child(side(key, fork.at)).node.place();
                }
            }
        }
    }

    /// Sets `key`'s digest to `digest`, and gives the one it replaced.
    pub fn insert(&mut self, key: &[u8], digest: Digest) -> Option<Digest> {
        self.batch().insert(key, digest)
    }

    /// Takes `key` out, and gives its digest, if it held `key`.
    pub fn remove(&mut self, key: &[u8]) -> Option<Digest> {
        self.batch().remove(key)
    }

    /// Changes to make together: a bed or a branch that many of them
    /// pass is hashed once rather than once for each, when they come in the
    /// order of their keys.
    pub fn batch(&mut self) -> Batch<'_> {
        Batch::over(
            (&mut self.beds, &mut self.forks),
            &mut self.root,
            self.generation,
        )
    }

    /// The smallest and the largest key it holds that starts with `prefix`,
    /// if any does and none lies in a plot with others that do not.
    #[must_use]
    pub fn ends(&self, prefix: &[u8]) -> Option<(&[u8], &[u8])> {
        Reading::new((&self.beds, &self.forks), self.now(), |_: &Plot| None).under(prefix)
    }

    /// The first key it holds after `key`: `None` when it holds none, or that
    /// may lie inside of a plot.
    #[must_use]
    pub fn after(&self, key: &[u8]) -> Option<&[u8]> {
        Reading::new((&self.beds, &self.forks), self.now(), |_: &Plot| None).after(key)
    }

    /// The subtree whose keys run from `first` to `last`, those it holds
    /// there, cut into smaller ones, side by side in the order of their
    /// keys: a subtree is cut at the branch at its top as long as `cut`,
    /// given its smallest and its largest key, says so. A bunch or a plot
    /// stays whole.
    ///
    /// `None` when it holds no subtree of just those keys, or one inside of
    /// a plot.
    #[must_use]
    pub fn twigs(
        &self,
        (first, last): (&[u8], &[u8]),
        cut: impl FnMut(&[u8], &[u8]) -> bool,
    ) -> Option<Vec<Twig>> {
        Reading::new((&self.beds, &self.forks), self.now(), |_: &Plot| None)
            .twigs((first, last), cut)
    }

    /// The hashes of the smallest subtrees it keeps apart, its bunches and
    /// plots, whose keys all lie from `first` to `last`, in their order.
    #[must_use]
    pub fn tips(&self, first: &[u8], last: &[u8]) -> Vec<Digest> {
        Reading::new((&self.beds, &self.forks), self.now(), |_: &Plot| None).tips(first, last)
    }

    /// The tree cut down to what shows every key it holds in `range` and
    /// that it holds no other there: the keys in it, the nearest key on
    /// either side, and the hashes of everything else.
    #[must_use]
    pub fn witness(&self, range: (Bound<&[u8]>, Bound<&[u8]>)) -> Witness {
        self.shut(&self.now(), range)
    }

    /// The witness of the tree as it was `sealed`, whose plots stay shut:
    /// where one would have to be opened, it shows nothing but the root.
    fn shut(&self, sealed: &Sealed, range: (Bound<&[u8]>, Bound<&[u8]>)) -> Witness {
        Reading::new((&self.beds, &self.forks), *sealed, |_: &Plot| None)
            .witness(range)
            .unwrap_or_else(|_shut| Witness::new(vec![Item::Pruned(sealed.hash)]))
    }

    /// Where its top is, with the hash there.
    const fn top(&self) -> Root {
        self.root
    }

    /// The branch at `node`, and the first key below it.
    fn fork_at(&self, node: At) -> Option<(&Fork, &[u8])> {
        let fork = self.forks.get(node)?;
        let first = self.beds.get(fork.left.node.edge())?;
        Some((fork, first.outermost(Side::Left)?))
    }

    /// What its subtree at `root` becomes by `change`, beside it: nothing of
    /// the tree changes until that is [put in](Self::graft).
    fn grown<E>(
        &self,
        root: (Place, Digest),
        change: impl FnOnce(&mut Batch<'_>) -> Result<(), E>,
    ) -> Result<Grown, E> {
        Grown::of((&self.beds, &self.forks), root, self.generation, change)
    }

    /// Puts `grown` in, and gives where it is: the branches above it are yet
    /// to be [told](Self::joined).
    fn graft(&mut self, grown: Grown) -> Root {
        let nodes = (&mut self.beds, &mut self.forks);
        grown.put_in(nodes, self.generation)
    }

    /// Hangs `left` and `right`, or nothing, on the sides of the branch at
    /// `node`, and gives what is there then with its hash: one side alone
    /// takes the branch's place, also at the top.
    fn joined(&mut self, node: At, sides: (Root, Root)) -> Root {
        let is_top = matches!(self.root, Some((Place::Fork(top), _)) if top == node);
        let joined = hung((&mut self.forks, self.generation), node, sides);
        if is_top {
            self.root = joined;
        }
        joined
    }
}

/// Has the branch at `node` of `forks` hold its two sides, or the one left
/// take its place, in `generation`: what is there then.
fn hung(
    (forks, generation): (&mut Arena<Fork>, Generation),
    node: At,
    (left, right): (Root, Root),
) -> Root {
    let (Some(left), Some(right)) = (left, right) else {
        forks.free(node, generation);
        return left.or(right);
    };
    for (went, under) in [(Side::Left, left), (Side::Right, right)] {
        let child = Child::of(forks, went, under)?;
        if *forks.get(node)?.child(went) != child {
            let _was = forks.change(node, generation, (went, child));
        }
    }
    Some((Place::Fork(node), forks.get(node)?.hash()))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::ops::Bound;

    use proptest::prelude::*;

    use super::{Below, Fork, Place, Tree};
    use crate::merkle::arena::Nodes as _;
    use crate::merkle::bits::Side;
    use crate::merkle::{Digest, Leaves, Plot, Stand};

    /// Writes to a tree: a key and its new digest, or none to remove it.
    fn writes() -> impl Strategy<Value = Vec<(Vec<u8>, Option<u8>)>> {
        proptest::collection::vec((key(), proptest::option::of(any::<u8>())), 0..80)
    }

    /// A key that often is close to another: short, or too long to share a
    /// bunch.
    fn key() -> impl Strategy<Value = Vec<u8>> {
        let short = proptest::collection::vec(0u8..3, 0..4);
        let long =
            (0u8..3, 0u8..3).prop_map(|(first, last)| [vec![first; 300], vec![last]].concat());
        prop_oneof![9 => short, 1 => long]
    }

    fn digest(content: u8) -> Digest {
        Digest::of(&[content])
    }

    /// A tree built afresh from `model`'s keys, the largest first.
    fn rebuilt(model: &BTreeMap<Vec<u8>, Digest>) -> Tree {
        let mut tree = Tree::new();
        for (key, digest) in model.iter().rev() {
            assert_eq!(tree.insert(key, *digest), None, "a new key");
        }
        tree
    }

    #[test]
    fn an_empty_tree_has_the_empty_root() {
        let mut tree = Tree::new();
        let none = tree.root();
        assert!(tree.is_empty(), "empty");
        assert_eq!(tree.insert(b"a", digest(1)), None, "new");
        assert!(!tree.is_empty(), "holds a key");
        assert_ne!(tree.root(), none, "a key changes the root");
        assert_eq!(tree.insert(b"a", digest(2)), Some(digest(1)), "replaced");
        assert_eq!(tree.remove(b"b"), None, "not held");
        assert_eq!(tree.remove(b"a"), Some(digest(2)), "removed");
        assert_eq!(tree.root(), none, "empty again");
        assert_eq!(tree.len(), 0, "no keys");
    }

    #[test]
    fn a_tree_has_ends_of_the_keys_with_a_prefix() {
        let mut tree = Tree::new();
        assert_eq!(tree.ends(b""), None, "no key");
        let tens = (0..10).flat_map(|ten| (0..10).map(move |one| [ten, one]));
        let keys: Vec<[u8; 2]> = tens.collect();
        for key in &keys {
            let _new = tree.insert(key, Digest::of(key));
        }
        let ends = |first: usize, last: usize| Some((&keys[first][..], &keys[last][..]));
        assert_eq!(tree.ends(b""), ends(0, 99), "all");
        assert_eq!(tree.ends(&[4]), ends(40, 49), "ten of them");
        assert_eq!(tree.ends(&[4, 2]), ends(42, 42), "one");
        assert_eq!(tree.ends(&[4, 10]), None, "none");
    }

    #[test]
    fn deep_trees_need_no_deep_stack() {
        let mut tree = Tree::new();
        let keys: Vec<Vec<u8>> = (0..5_000).map(|len| vec![b'a'; len]).collect();
        for key in &keys {
            assert_eq!(tree.insert(key, digest(0)), None, "new");
        }
        assert_eq!(tree.len(), keys.len(), "all held");
        assert_eq!(tree.get(&keys[4_999]), Some(digest(0)), "the deepest");
        for key in &keys {
            assert_eq!(tree.remove(key), Some(digest(0)), "removed");
        }
        assert!(tree.is_empty(), "empty");
    }

    #[test]
    fn a_batch_hashes_only_the_branches_it_touched() {
        let mut tree = Tree::new();
        for first in b"ab" {
            for last in 0..8 {
                assert_eq!(tree.insert(&[*first, last], digest(0)), None, "new");
            }
        }
        // The bunch of the keys that start with `b`, which a write to
        // one with `a` leaves as it was: marked, so a hash of it would show.
        let marked = digest(9);
        let Some((Place::Fork(root), _)) = tree.root else {
            panic!("the root is a branch");
        };
        let mut child = tree.forks.get(root).unwrap().right;
        child.hash = marked;
        let _was = tree.forks.change(root, 0, (Side::Right, child));
        let _old = tree.batch().insert(&[b'a', 0], digest(1));
        let kept: &Fork = tree.forks.get(root).unwrap();
        assert_eq!(kept.right.hash, marked, "left as it was");
    }

    #[test]
    fn a_bunch_left_as_it_was_is_not_hashed_again() {
        let mut tree = Tree::new();
        let keys = std::iter::once(0_u8).chain(0x40..0x48).chain(0x80..0x88);
        for key in keys {
            assert_eq!(tree.insert(&[key], digest(0)), None, "new");
        }
        // Without the first key, the bunch beside it takes the place of
        // the branch above both, with the hash that branch knew: marked.
        let marked = digest(9);
        let Some((Place::Fork(root), _)) = tree.root else {
            panic!("the root is a branch");
        };
        let Place::Fork(left) = tree.forks.get(root).unwrap().left.node.place() else {
            panic!("a branch over the first key");
        };
        let mut child = tree.forks.get(left).unwrap().right;
        child.hash = marked;
        let _was = tree.forks.change(left, 0, (Side::Right, child));
        assert_eq!(tree.remove(&[0]), Some(digest(0)), "removed");
        let kept = tree.forks.get(root).unwrap().left;
        assert!(matches!(kept.node, Below::Bed(_)), "moved up");
        assert_eq!(kept.hash, marked, "as it was");
    }

    #[test]
    fn a_plot_is_not_planted_around_keys_the_tree_holds() {
        let mut tree = Tree::new();
        for key in (0x40..0x48).chain(0x60..0x68_u8) {
            assert_eq!(tree.insert(&[key], digest(0)), None, "new");
        }
        let root = tree.root();
        let plot = |first, last| {
            let leaves = [[first], [last]];
            let leaves = leaves.iter().map(|key| Stand::leaf(key, digest(1)));
            Plot::new(&Stand::over(leaves).unwrap(), 7)
        };
        assert!(!tree.batch().plant(plot(0, 0x80)), "on both sides of them");
        assert_eq!((tree.root(), tree.len()), (root, 16), "left as it was");
        assert!(tree.batch().plant(plot(0, 1)), "beside them");
        assert_eq!(tree.len(), 18, "with its leaves");
    }

    #[test]
    fn leaves_are_bunched() {
        let mut tree = Tree::new();
        for key in 0..64_u8 {
            assert_eq!(tree.insert(&[key], digest(0)), None, "new");
        }
        assert_eq!(tree.beds.places().1, 8, "as many as each may hold");
        assert_eq!(tree.forks.places().1, 7, "branches between them");
        for key in (0..64_u8).filter(|key| key % 8 != 0) {
            assert_eq!(tree.remove(&[key]), Some(digest(0)), "removed");
        }
        assert_eq!(tree.len(), 8, "one of each");
        assert_eq!(tree.beds.places().1, 2, "joined, four in each");
        assert_eq!(tree.forks.places().1, 1, "a branch between them");
    }

    #[test]
    fn a_batch_goes_on_after_it_emptied_the_tree() {
        let mut tree = Tree::new();
        let mut batch = tree.batch();
        assert_eq!(batch.insert(b"a", digest(1)), None, "new");
        assert_eq!(batch.remove(b"a"), Some(digest(1)), "removed");
        assert_eq!(batch.remove(b"a"), None, "gone");
        assert_eq!(batch.insert(b"b", digest(2)), None, "new");
        drop(batch);
        let mut other = Tree::new();
        assert_eq!(other.insert(b"b", digest(2)), None, "new");
        assert_eq!(tree.root(), other.root(), "holds the same");
    }

    #[test]
    fn removed_nodes_are_reused() {
        let mut tree = Tree::new();
        for round in 0..100 {
            assert_eq!(tree.insert(b"a", digest(round)), None, "new");
            assert_eq!(tree.insert(b"b", digest(round)), None, "new");
            assert_eq!(tree.remove(b"a"), Some(digest(round)), "removed");
            assert_eq!(tree.remove(b"b"), Some(digest(round)), "removed");
        }
        assert_eq!(tree.beds.places(), (1, 0), "bunches");
        assert_eq!(tree.forks.places(), (0, 0), "branches");
    }

    #[test]
    fn a_seal_keeps_what_the_tree_held_until_released() {
        let mut tree = Tree::new();
        assert_eq!(tree.insert(b"a", digest(1)), None, "new");
        assert_eq!(tree.insert(b"b", digest(1)), None, "new");
        let sealed = tree.seal();
        assert_eq!(sealed.root(), tree.root(), "the root it sealed");
        assert_eq!(tree.insert(b"a", digest(2)), Some(digest(1)), "replaced");
        assert_eq!(tree.remove(b"b"), Some(digest(1)), "removed");
        assert_ne!(tree.root(), sealed.root(), "moved on");
        let everything = (Bound::Unbounded, Bound::Unbounded);
        let witness = tree.witness_at(&sealed, everything).unwrap();
        let shown = witness.verify(sealed.root(), everything).unwrap();
        let shown: Vec<(&[u8], Digest)> = shown.into_iter().collect();
        assert_eq!(
            shown,
            vec![(b"a".as_slice(), digest(1)), (b"b".as_slice(), digest(1))],
            "as it was"
        );
        let later = tree.seal();
        tree.release(&later);
        assert_eq!(tree.witness_at(&sealed, everything), None, "let go");
        assert!(tree.witness_at(&later, everything).is_some(), "kept");
        assert_eq!(tree.beds.places(), (2, 1), "only that of `a` left");
        assert_eq!(tree.forks.places(), (0, 0), "no branch");
    }

    #[test]
    fn a_seal_not_made_yet_reads_nothing() {
        let mut tree = Tree::new();
        let sealed = tree.seal();
        let mut other = Tree::new();
        let everything = (Bound::Unbounded, Bound::Unbounded);
        assert_eq!(other.witness_at(&sealed, everything), None, "not its seal");
        let _own = other.seal();
        assert!(
            other.witness_at(&sealed, everything).is_some(),
            "as old as one of its own"
        );
    }

    /// A tree with plots, and the leaves of each plot by its place.
    #[derive(Default)]
    struct Garden {
        tree: Tree,
        kept: BTreeMap<u64, Leaves>,
    }

    impl Garden {
        fn plot(&mut self, leaves: Leaves) -> Plot {
            let place = u64::try_from(self.kept.len()).unwrap();
            let stand = Stand::over(leaves.iter().map(|(key, held)| Stand::leaf(key, *held)));
            let plot = Plot::new(&stand.unwrap(), place);
            let _new = self.kept.insert(place, leaves);
            plot
        }

        /// Sets the digest of `key`, or takes it out.
        fn write(&mut self, key: &[u8], content: Option<Digest>) {
            let Some(place) = self.tree.plot(key).map(Plot::place) else {
                let _old = match content {
                    Some(content) => self.tree.insert(key, content),
                    None => self.tree.remove(key),
                };
                return;
            };
            let _left = match content {
                Some(content) => self.tree.insert(key, content),
                None => self.tree.remove(key),
            };
            let mut leaves = self.kept[&place].clone();
            leaves.retain(|(held, _)| held != key);
            leaves.extend(content.map(|content| (key.to_vec(), content)));
            leaves.sort();
            if leaves.is_empty() {
                assert_eq!(self.tree.batch().uproot(key).unwrap().place(), place);
            } else {
                let plot = self.plot(leaves);
                let was = self.tree.batch().turn(key, plot);
                assert_eq!(was.unwrap().place(), place);
            }
        }

        /// Has a plot hold the largest subtree with `key` of no more than
        /// `most` of the leaves of `model`.
        fn stow(&mut self, model: &BTreeMap<Vec<u8>, Digest>, key: &[u8], most: usize) {
            let all: Leaves = model
                .iter()
                .map(|(name, held)| (name.clone(), *held))
                .collect();
            let runs = (0..all.len()).flat_map(|from| {
                let rest = all.get(from..).unwrap_or_default();
                (1..=most.min(rest.len())).filter_map(|len| rest.get(..len))
            });
            let subtrees = runs.filter(|run| {
                let ends = (run[0].0.as_slice(), run.last().unwrap().0.as_slice());
                let stand = Stand::known(ends, run.len(), digest(0));
                let taken = all.iter().filter(|(held, _)| stand.takes(held)).count();
                stand.takes(key) && taken == run.len()
            });
            let stowed = subtrees
                .max_by_key(|run| run.len())
                .unwrap_or_default()
                .to_vec();
            if stowed.is_empty() {
                return;
            }
            let plot = self.plot(stowed.clone());
            let early = self.tree.batch().plant(plot.clone());
            assert!(!early, "its leaves are there still");
            let root = self.tree.root();
            // The plots it is of go, and their leaves go back to the tree.
            for (gone, _) in &stowed {
                let _plot = self.tree.batch().uproot(gone);
            }
            let mut batch = self.tree.batch();
            for (name, held) in &all {
                let _old = batch.insert(name, *held);
            }
            let start = &stowed[0].0;
            let after = all.iter().skip_while(|leaf| !stowed.contains(leaf));
            let end = after.map(|(name, _)| name.as_slice()).nth(stowed.len());
            batch.clear(start, end);
            drop(batch);
            let left = all.len().checked_sub(stowed.len());
            assert_eq!(Some(self.tree.len()), left, "the rest");
            assert!(self.tree.batch().plant(plot), "room for it");
            assert_eq!(self.tree.root(), root, "holds the same");
        }
    }

    proptest! {
        /// A tree some of whose leaves are in plots is the tree it would
        /// be without them: the same root, count, and witnesses, at every
        /// seal.
        #[test]
        fn plots_show_in_no_root_or_witness(
            steps in proptest::collection::vec(
                (writes(), proptest::collection::vec((key(), 1usize..12), 0..4)),
                1..5,
            ),
            low in key(),
            high in key(),
        ) {
            let mut garden = Garden::default();
            let mut model = BTreeMap::new();
            let mut seals = Vec::new();
            let ranges = [
                (Bound::Included(low.as_slice()), Bound::Excluded(high.as_slice())),
                (Bound::Included(low.as_slice()), Bound::Included(low.as_slice())),
                (Bound::Excluded(low.as_slice()), Bound::Unbounded),
            ];
            for (writes, stowed) in steps {
                for (key, content) in writes {
                    let content = content.map(digest);
                    garden.write(&key, content);
                    match content {
                        Some(content) => { let _old = model.insert(key, content); }
                        None => { let _old = model.remove(&key); }
                    }
                }
                prop_assert_eq!(garden.tree.root(), rebuilt(&model).root());
                for (key, most) in stowed {
                    garden.stow(&model, &key, most);
                }
                prop_assert_eq!(garden.tree.root(), rebuilt(&model).root());
                prop_assert_eq!(garden.tree.len(), model.len());
                for (key, held) in &model {
                    let shut = garden.tree.plot(key).is_some();
                    prop_assert_eq!(garden.tree.get(key), (!shut).then_some(*held));
                }
                seals.push((garden.tree.seal(), rebuilt(&model)));
            }
            for (sealed, plain) in &seals {
                for range in ranges {
                    let witness = garden.tree.witness_open(sealed, range, |plot| {
                        garden.kept.get(&plot.place()).cloned()
                    });
                    prop_assert_eq!(witness, Some(plain.witness(range)));
                }
            }
            for range in ranges {
                let kept = |plot: &Plot| garden.kept.get(&plot.place()).cloned();
                let witness = garden.tree.witness_opening(range, kept);
                prop_assert_eq!(witness, Some(rebuilt(&model).witness(range)));
            }
        }
    }

    proptest! {
        /// Writes made in a batch, on a tree that held some keys, leave
        /// it as the same writes made one by one would: the same root,
        /// and witnesses that show what it holds.
        #[test]
        fn a_batch_writes_what_writes_one_by_one_would(
            before in writes(),
            batched in writes(),
            low in proptest::collection::vec(0u8..3, 0..3),
        ) {
            let mut tree = Tree::new();
            let mut model = BTreeMap::new();
            for (key, content) in before {
                if let Some(content) = content {
                    let _old = tree.insert(&key, digest(content));
                    let _held = model.insert(key, digest(content));
                } else {
                    let _old = tree.remove(&key);
                    let _held = model.remove(&key);
                }
            }
            {
                let mut batch = tree.batch();
                for (key, content) in batched {
                    let (held, expected) = if let Some(content) = content {
                        (
                            batch.insert(&key, digest(content)),
                            model.insert(key.clone(), digest(content)),
                        )
                    } else {
                        (batch.remove(&key), model.remove(&key))
                    };
                    prop_assert_eq!(held, expected);
                }
            }
            prop_assert_eq!(tree.len(), model.len());
            prop_assert_eq!(tree.root(), rebuilt(&model).root());
            let range = (Bound::Included(low.as_slice()), Bound::Unbounded);
            let witness = tree.witness(range);
            let shown = witness.verify(tree.root(), range);
            let expected: Vec<(Vec<u8>, Digest)> = model
                .range::<[u8], _>(range)
                .map(|(key, held)| (key.clone(), *held))
                .collect();
            prop_assert_eq!(
                shown.map(|shown| shown.into_iter().map(|(key, held)| (key.to_vec(), held)).collect::<Vec<_>>()),
                Ok(expected)
            );
        }

        /// Every seal a tree keeps shows what it held then, however it
        /// changed after, and the nodes of seals let go are made again.
        #[test]
        fn seals_show_what_the_tree_held(
            steps in proptest::collection::vec(writes(), 1..6),
            kept in 0usize..4,
            low in proptest::collection::vec(0u8..3, 0..3),
        ) {
            let mut tree = Tree::new();
            let mut model = BTreeMap::new();
            let mut seals = Vec::new();
            for step in steps {
                for (key, content) in step {
                    if let Some(content) = content {
                        let _old = tree.insert(&key, digest(content));
                        let _held = model.insert(key, digest(content));
                    } else {
                        let _old = tree.remove(&key);
                        let _held = model.remove(&key);
                    }
                }
                seals.push((tree.seal(), model.clone()));
                let past = seals.len().saturating_sub(kept.saturating_add(1));
                if let Some((oldest, _)) = seals.get(past) {
                    tree.release(&oldest.clone());
                    let _gone: Vec<_> = seals.drain(..past).collect();
                }
                let range = (Bound::Included(low.as_slice()), Bound::Unbounded);
                let now = tree.witness(range).verify(tree.root(), range).map(|shown| shown.len());
                prop_assert_eq!(now, Ok(model.range::<[u8], _>(range).count()));
                for (sealed, then) in &seals {
                    prop_assert_eq!(sealed.root(), rebuilt(then).root());
                    let witness = tree.witness_at(sealed, range).unwrap();
                    let shown: Vec<(Vec<u8>, Digest)> = witness
                        .verify(sealed.root(), range)
                        .unwrap()
                        .into_iter()
                        .map(|(key, held)| (key.to_vec(), held))
                        .collect();
                    let expected: Vec<(Vec<u8>, Digest)> = then
                        .range::<[u8], _>(range)
                        .map(|(key, held)| (key.clone(), *held))
                        .collect();
                    prop_assert_eq!(shown, expected);
                }
            }
            let latest = tree.seal();
            tree.release(&latest);
            let (bunches, forks) = (tree.beds.places().1, tree.forks.places().1);
            prop_assert_eq!(forks, bunches.saturating_sub(1));
            prop_assert!(bunches <= model.len());
        }

        /// A tree holds what a map holds, and its root follows from what
        /// it holds alone, not from the order of the writes.
        #[test]
        fn a_tree_holds_what_a_map_holds(writes in writes()) {
            let mut tree = Tree::new();
            let mut model = BTreeMap::new();
            for (key, content) in writes {
                let (held, expected) = if let Some(content) = content {
                    (
                        tree.insert(&key, digest(content)),
                        model.insert(key.clone(), digest(content)),
                    )
                } else {
                    (tree.remove(&key), model.remove(&key))
                };
                prop_assert_eq!(held, expected);
                prop_assert_eq!(tree.get(&key), model.get(&key).copied());
                prop_assert_eq!(tree.len(), model.len());
            }
            prop_assert_eq!(tree.root(), rebuilt(&model).root());
            for (key, held) in &model {
                prop_assert_eq!(tree.get(key), Some(*held));
            }
        }
    }
}
