//! The tree: a crit-bit tree whose branches carry the hashes of what they
//! branch to.
//!
//! Each branch splits its keys at the first bit where they differ, so the
//! shape follows from the keys alone. Keys may make the tree as deep as
//! it holds keys (`a`, `aa`, `aaa`, ...), and anyone allowed to write
//! chooses the keys, so nothing here recurses: leaves and branches each
//! live in an [`Arena`] and every walk keeps its own path.
//!
//! A tree can [`Tree::seal`] what it holds: the arenas keep what its nodes
//! held then, until [`Tree::release`] lets every seal that could ask go.
//!
//! A [`Batch`] keeps its place between its writes: the path to the last
//! key it met. The next key starts where it leaves that path, and a
//! branch is hashed as the path leaves it, once for all the writes below
//! it when they come in the order of their keys.

use std::cmp::Ordering;
use std::ops::Bound;

use crate::merkle::arena::{Arena, At, Generation, Node};
use crate::merkle::bits::{Position, Side, side, split};
use crate::merkle::witness::{Item, Witness};
use crate::merkle::{Digest, empty, fork, leaf};

/// A key and the digest of its content.
#[derive(Debug, Clone)]
struct Leaf {
    key: Box<[u8]>,
    digest: Digest,
}

impl Node for Leaf {
    type Held = Digest;

    fn held(&self) -> &Digest {
        &self.digest
    }

    fn held_mut(&mut self) -> &mut Digest {
        &mut self.digest
    }
}

/// A branch: the keys below it agree up to `at`, and go left or right by
/// their bit there.
#[derive(Debug, Clone, Copy)]
struct Fork {
    at: Position,
    left: Child,
    right: Child,
}

impl Node for Fork {
    type Held = Self;

    fn held(&self) -> &Self {
        self
    }

    fn held_mut(&mut self) -> &mut Self {
        self
    }
}

/// What a branch knows of the node on one of its sides.
#[derive(Debug, Clone, Copy)]
struct Child {
    node: Below,
    hash: Digest,
}

/// A node below a branch.
#[derive(Debug, Clone, Copy)]
enum Below {
    Leaf(At),
    /// Another branch, with the leaf that has its outermost key on this
    /// side: the smallest on the left, the largest on the right.
    Fork {
        node: At,
        edge: At,
    },
}

impl Below {
    /// The leaf with the outermost key.
    const fn edge(self) -> At {
        match self {
            Self::Leaf(edge) | Self::Fork { edge, .. } => edge,
        }
    }

    const fn place(self) -> Place {
        match self {
            Self::Leaf(leaf) => Place::Leaf(leaf),
            Self::Fork { node, .. } => Place::Fork(node),
        }
    }
}

/// Where a node is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Place {
    Leaf(At),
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

/// A node as it is, or as it was at a seal.
#[derive(Debug, Clone, Copy)]
enum View<'a> {
    Leaf(&'a [u8], Digest),
    Fork(&'a Fork),
}

/// An ordered Merkle tree: keys, each with the [`Digest`] of its content,
/// named all together by [`Tree::root`].
#[derive(Debug, Clone, Default)]
pub struct Tree {
    leaves: Arena<Leaf>,
    forks: Arena<Fork>,
    /// The root and its hash.
    root: Option<(Place, Digest)>,
    len: usize,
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
            leaves: Arena::new(),
            forks: Arena::new(),
            root: None,
            len: 0,
            generation: 0,
            kept: 0,
        }
    }

    /// Keeps what it holds now readable, however it changes after: until
    /// [`Tree::release`] lets this seal go.
    pub fn seal(&mut self) -> Sealed {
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
        self.leaves.release(self.kept);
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
            .then(|| self.witness_from(sealed, range))
    }

    /// How many keys it holds.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.len
    }

    /// Whether it holds no key.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// The hash that names every key it holds and their digests.
    #[must_use]
    pub fn root(&self) -> Digest {
        self.root.map_or_else(empty, |(_, hash)| hash)
    }

    /// The digest of `key`'s content, if it holds `key`.
    #[must_use]
    pub fn get(&self, key: &[u8]) -> Option<Digest> {
        let (mut place, _) = self.root?;
        loop {
            match place {
                Place::Leaf(at) => {
                    let leaf = self.leaves.get(at)?;
                    return (*leaf.key == *key).then_some(leaf.digest);
                }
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

    /// Changes to make together: a branch that many of them pass is
    /// hashed once rather than once for each, when they come in the
    /// order of their keys.
    pub const fn batch(&mut self) -> Batch<'_> {
        Batch {
            tree: self,
            path: Vec::new(),
            changed: 0,
            leaf: None,
        }
    }

    /// The tree cut down to what shows every key it holds in `range` and
    /// that it holds no other there: the keys in it, the nearest key on
    /// either side, and the hashes of everything else.
    #[must_use]
    pub fn witness(&self, range: (Bound<&[u8]>, Bound<&[u8]>)) -> Witness {
        self.witness_from(&self.now(), range)
    }

    /// [`Tree::witness`] of the tree as it was `sealed`.
    fn witness_from(&self, sealed: &Sealed, range: (Bound<&[u8]>, Bound<&[u8]>)) -> Witness {
        let Some(root) = sealed.root else {
            return Witness::new(vec![Item::Empty]);
        };
        let span = crate::merkle::witness::Span::new(range);
        if span.is_empty() {
            return Witness::new(vec![Item::Pruned(sealed.hash)]);
        }
        let then = sealed.generation;
        let shown = Shown {
            below: self.nearest((root, then), |key| span.is_below(key), Side::Right),
            above: self.nearest((root, then), |key| span.is_above(key), Side::Left),
        };
        let mut items = Vec::new();
        let mut pending = vec![(root, sealed.hash)];
        while let Some((place, hash)) = pending.pop() {
            let Some(view) = self.view(place, then) else {
                continue;
            };
            let ends = match view {
                View::Leaf(key, _) => Some((key, key)),
                View::Fork(fork) => self.ends(fork),
            };
            let item = match (view, ends) {
                (_, Some((first, last))) if !shown.meets(first, last) => Item::Pruned(hash),
                (View::Leaf(key, digest), _) => Item::Leaf(key.to_vec(), digest),
                (View::Fork(fork), _) => {
                    pending.push((fork.right.node.place(), fork.right.hash));
                    pending.push((fork.left.node.place(), fork.left.hash));
                    Item::Fork(fork.at)
                }
            };
            items.push(item);
        }
        Witness::new(items)
    }

    /// The leaf under `from`, as it was at a generation, with the key
    /// nearest to the range among those that are `outside` it: the
    /// largest such key when `toward` is [`Side::Right`], the smallest
    /// when it is [`Side::Left`].
    fn nearest(
        &self,
        (from, then): (Place, Generation),
        outside: impl Fn(&[u8]) -> bool,
        toward: Side,
    ) -> Option<&[u8]> {
        let mut at = from;
        loop {
            match self.view(at, then)? {
                View::Leaf(key, _) => return outside(key).then_some(key),
                View::Fork(fork) => at = self.nearer((fork, then), &outside, toward)?,
            }
        }
    }

    /// Which child of `fork`, as it was at a generation, holds the key
    /// [`Tree::nearest`] looks for. Keys on the left all come before those
    /// on the right: it is on the nearer side when that side's key nearest
    /// the other side is still outside.
    fn nearer(
        &self,
        (fork, then): (&Fork, Generation),
        outside: impl Fn(&[u8]) -> bool,
        toward: Side,
    ) -> Option<Place> {
        let near = fork.child(toward).node.place();
        let edge = match self.view(near, then)? {
            View::Leaf(key, _) => Some(key),
            View::Fork(near) => self.key(near.child(toward.other()).node.edge()),
        };
        Some(if edge.is_some_and(outside) {
            near
        } else {
            fork.child(toward.other()).node.place()
        })
    }

    fn key(&self, leaf: At) -> Option<&[u8]> {
        self.leaves.get(leaf).map(|leaf| &*leaf.key)
    }

    /// The smallest and the largest key below `fork`.
    fn ends(&self, fork: &Fork) -> Option<(&[u8], &[u8])> {
        let first = self.key(fork.left.node.edge())?;
        Some((first, self.key(fork.right.node.edge())?))
    }

    /// The node at `place` as the seal of generation `then` names it.
    fn view(&self, place: Place, then: Generation) -> Option<View<'_>> {
        match place {
            Place::Leaf(at) => {
                let digest = self.leaves.held(at, then)?;
                self.key(at).map(|key| View::Leaf(key, *digest))
            }
            Place::Fork(at) => self.forks.held(at, then).map(View::Fork),
        }
    }

    /// What a branch knows of the node at `place`, whose hash is `hash`,
    /// on its side `went`.
    fn child(&self, went: Side, (place, hash): (Place, Digest)) -> Option<Child> {
        let node = match place {
            Place::Leaf(leaf) => Below::Leaf(leaf),
            Place::Fork(node) => Below::Fork {
                node,
                edge: self.forks.get(node)?.child(went).node.edge(),
            },
        };
        Some(Child { node, hash })
    }

    /// Hangs `node`, with its hash, on `parent`'s side, or as the root.
    fn hang(&mut self, parent: Option<&Step>, node: (Place, Digest)) {
        let Some(parent) = parent else {
            self.root = Some(node);
            return;
        };
        if let Some(child) = self.child(parent.went, node)
            && let Some(fork) = self.forks.change(parent.node, self.generation)
        {
            *fork.child_mut(parent.went) = child;
        }
    }

    /// The node on `parent`'s side, or the root, with its hash.
    fn hung(&self, parent: Option<&Step>) -> Option<(Place, Digest)> {
        let Some(parent) = parent else {
            return self.root;
        };
        let child = self.forks.get(parent.node)?.child(parent.went);
        Some((child.node.place(), child.hash))
    }
}

/// A branch on a path, and the side the path takes there.
#[derive(Debug, Clone, Copy)]
struct Step {
    node: At,
    at: Position,
    went: Side,
}

/// Where a [`Batch`] finds a key.
#[derive(Debug, Clone, Copy)]
enum Sought {
    /// In the leaf its path leads to.
    Held(At),
    /// Nowhere: it differs from the key its path leads to first here.
    Apart(Position),
    /// Nowhere, as the tree is empty.
    Empty,
}

/// Changes to a [`Tree`] whose hashes are up to date once it drops: until
/// then the branches on its path are not hashed again yet.
#[derive(Debug)]
pub struct Batch<'tree> {
    tree: &'tree mut Tree,
    /// The branches from the root to `leaf`.
    path: Vec<Step>,
    /// How many branches of `path`, from the root, a write changed what
    /// is below: those to hash as the path leaves them.
    changed: usize,
    /// The leaf the path leads to, once it met a key.
    leaf: Option<At>,
}

impl Batch<'_> {
    /// Sets `key`'s digest to `digest`, and gives the one it replaced.
    pub fn insert(&mut self, key: &[u8], digest: Digest) -> Option<Digest> {
        let hash = leaf(key, digest);
        let replaced = match self.seek(key) {
            Sought::Held(found) => {
                let now = self.tree.generation;
                let held = self.tree.leaves.change(found, now)?;
                let replaced = std::mem::replace(held, digest);
                let leaf = Place::Leaf(found);
                self.tree.hang(self.path.last(), (leaf, hash));
                Some(replaced)
            }
            Sought::Apart(at) => {
                // The new branch goes above the first one on the path that
                // splits a later bit: every key under it shares the bits
                // before that.
                self.rise(at);
                let below = self.tree.hung(self.path.last())?;
                let added = self.add(key, digest)?;
                let went = side(key, at);
                let new = self.tree.child(went, (added, hash))?;
                let old = self.tree.child(went.other(), below)?;
                let (left, right) = match went {
                    Side::Left => (new, old),
                    Side::Right => (old, new),
                };
                let fork = Fork { at, left, right };
                let node = self.tree.forks.put(fork, self.tree.generation)?;
                self.path.push(Step { node, at, went });
                None
            }
            Sought::Empty => {
                let added = self.add(key, digest)?;
                self.tree.hang(None, (added, hash));
                None
            }
        };
        self.changed = self.path.len();
        replaced
    }

    /// A new leaf for `key`, which the path leads to from now on.
    fn add(&mut self, key: &[u8], digest: Digest) -> Option<Place> {
        let key = key.into();
        let made = Leaf { key, digest };
        let added = self.tree.leaves.put(made, self.tree.generation)?;
        self.leaf = Some(added);
        self.tree.len = self.tree.len.saturating_add(1);
        Some(Place::Leaf(added))
    }

    /// Takes `key` out, and gives its digest, if it held `key`.
    pub fn remove(&mut self, key: &[u8]) -> Option<Digest> {
        let Sought::Held(found) = self.seek(key) else {
            return None;
        };
        let now = self.tree.generation;
        let removed = self.tree.leaves.get(found)?.digest;
        self.tree.leaves.free(found, now);
        self.tree.len = self.tree.len.saturating_sub(1);
        self.leaf = None;
        if let Some(parent) = self.path.pop() {
            let sibling = *self.tree.forks.get(parent.node)?.child(parent.went.other());
            self.tree.forks.free(parent.node, now);
            let sibling = (sibling.node.place(), sibling.hash);
            self.tree.hang(self.path.last(), sibling);
            self.changed = self.path.len();
            let _any = self.fall(key);
        } else {
            self.tree.root = None;
        }
        Some(removed)
    }

    /// Goes to where `key` is, or would be: from where it is now, up only
    /// as far as the keys agree.
    fn seek(&mut self, key: &[u8]) -> Sought {
        if let Some(met) = self.leaf.and_then(|leaf| self.tree.key(leaf)) {
            let Some(at) = split(key, met) else {
                return self.leaf.map_or(Sought::Empty, Sought::Held);
            };
            // Without a branch where the keys part, `key` is nowhere.
            let Ok(parting) = self.path.binary_search_by(|step| step.at.cmp(&at)) else {
                return Sought::Apart(at);
            };
            self.leave(parting.saturating_add(1));
            if let Some(step) = self.path.last_mut() {
                step.went = step.went.other();
            }
        }
        let Some(leaf) = self.fall(key) else {
            return Sought::Empty;
        };
        let met = self.tree.key(leaf).and_then(|met| split(key, met));
        met.map_or(Sought::Held(leaf), Sought::Apart)
    }

    /// Goes down from where the path ends to the leaf `key` leads to.
    fn fall(&mut self, key: &[u8]) -> Option<At> {
        let (mut place, _) = self.tree.hung(self.path.last())?;
        self.leaf = loop {
            match place {
                Place::Leaf(leaf) => break Some(leaf),
                Place::Fork(node) => {
                    let fork = self.tree.forks.get(node)?;
                    let (at, went) = (fork.at, side(key, fork.at));
                    self.path.push(Step { node, at, went });
                    place = fork.child(went).node.place();
                }
            }
        };
        self.leaf
    }

    /// Goes up past every branch on the path that splits a later bit than
    /// `at`.
    fn rise(&mut self, at: Position) {
        self.leave(self.path.partition_point(|step| step.at <= at));
    }

    /// Goes up until `depth` branches are left on the path, and hashes
    /// each it leaves that a write changed.
    fn leave(&mut self, depth: usize) {
        while self.changed > depth {
            self.path.truncate(self.changed);
            let Some(left) = self.path.pop() else {
                break;
            };
            self.changed = self.path.len();
            if let Some(hash) = self.tree.forks.get(left.node).map(Fork::hash) {
                let left = Place::Fork(left.node);
                self.tree.hang(self.path.last(), (left, hash));
            }
        }
        self.path.truncate(depth);
    }
}

impl Drop for Batch<'_> {
    fn drop(&mut self) {
        self.leave(0);
    }
}

/// The keys a witness shows: those between the nearest keys outside the
/// range on either side, or without end where there is none.
struct Shown<'a> {
    below: Option<&'a [u8]>,
    above: Option<&'a [u8]>,
}

impl Shown<'_> {
    /// Whether a subtree whose keys run from `first` to `last` holds a key
    /// it shows.
    fn meets(&self, first: &[u8], last: &[u8]) -> bool {
        self.below
            .is_none_or(|below| last.cmp(below) != Ordering::Less)
            && self
                .above
                .is_none_or(|above| first.cmp(above) != Ordering::Greater)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::ops::Bound;

    use proptest::prelude::*;

    use super::{Fork, Place, Tree};
    use crate::merkle::Digest;

    /// Writes to a tree: a key and its new digest, or none to remove it.
    fn writes() -> impl Strategy<Value = Vec<(Vec<u8>, Option<u8>)>> {
        proptest::collection::vec(
            (
                proptest::collection::vec(0u8..3, 0..4),
                proptest::option::of(any::<u8>()),
            ),
            0..40,
        )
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
        for key in [b"aa", b"ab", b"ba", b"bb"] {
            assert_eq!(tree.insert(key, digest(0)), None, "new");
        }
        // The branch over the keys that start with `b`, which a write to
        // `aa` leaves as it was: marked, so a hash of it would show.
        let marked = digest(9);
        let Some((Place::Fork(root), _)) = tree.root else {
            panic!("the root is a branch");
        };
        tree.forks.change(root, 0).unwrap().right.hash = marked;
        let _old = tree.batch().insert(b"aa", digest(1));
        let kept: &Fork = tree.forks.get(root).unwrap();
        assert_eq!(kept.right.hash, marked, "left as it was");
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
        assert_eq!(tree.leaves.places(), (2, 0), "leaves");
        assert_eq!(tree.forks.places(), (1, 0), "branches");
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
        assert_eq!(tree.leaves.places(), (2, 1), "only `a` left");
        assert_eq!(tree.forks.places(), (1, 0), "no branch");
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
            prop_assert_eq!(tree.leaves.places().1, model.len());
            prop_assert_eq!(tree.forks.places().1, model.len().saturating_sub(1));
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
