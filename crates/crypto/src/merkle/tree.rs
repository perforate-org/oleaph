//! The tree: a crit-bit tree whose nodes carry their hashes.
//!
//! Each branch splits its keys at the first bit where they differ, so the
//! shape follows from the keys alone. Keys may make the tree as deep as
//! it holds keys (`a`, `aa`, `aaa`, ...), and anyone allowed to write
//! chooses the keys, so nothing here recurses: nodes live in one arena
//! and every walk keeps its own path.
//!
//! A tree can [`Tree::seal`] what it holds: the nodes the seal names are
//! never changed again, and a write copies the ones on its path instead.
//! Nodes a write replaced stay until [`Tree::release`] lets every seal
//! that could name them go.

use std::cmp::Ordering;
use std::collections::VecDeque;
use std::ops::Bound;

use crate::merkle::bits::{Position, Side, side, split};
use crate::merkle::witness::{Item, Witness};
use crate::merkle::{Digest, empty, fork, leaf};

/// Where a node is in the arena.
type Index = usize;

/// The count of seals before a node was made, or a write replaced it.
type Generation = u64;

#[derive(Debug, Clone)]
enum Node {
    Leaf {
        key: Vec<u8>,
        digest: Digest,
        hash: Digest,
    },
    Fork {
        at: Position,
        left: Index,
        right: Index,
        hash: Digest,
        /// The leaf with the subtree's smallest key.
        first: Index,
        /// The leaf with the subtree's largest key.
        last: Index,
        /// Whether `hash`, `first` and `last` hold for the children now.
        state: State,
    },
}

/// Whether a branch's hash and ends are up to date with its children: a
/// [`Batch`] marks the branches its changes pass, and brings them up to
/// date together as it drops.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Settled,
    Stale,
}

impl Node {
    const fn hash(&self) -> Digest {
        match self {
            Self::Leaf { hash, .. } | Self::Fork { hash, .. } => *hash,
        }
    }
}

/// An ordered Merkle tree: keys, each with the [`Digest`] of its content,
/// named all together by [`Tree::root`].
#[derive(Debug, Clone, Default)]
pub struct Tree {
    /// Each node, with the generation that made it.
    nodes: Vec<Option<(Generation, Node)>>,
    vacant: Vec<Index>,
    root: Option<Index>,
    len: usize,
    /// The generation writes make nodes in now: as many as there were
    /// seals.
    generation: Generation,
    /// The first generation whose seal may still be read.
    kept: Generation,
    /// Nodes a seal names that writes replaced since, with the
    /// generation that replaced each: the seals before it name them.
    retired: VecDeque<(Generation, Index)>,
}

/// What a tree held when it was sealed: read it with [`Tree::witness_at`]
/// until [`Tree::release`] lets it go.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sealed {
    generation: Generation,
    root: Option<Index>,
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
            nodes: Vec::new(),
            vacant: Vec::new(),
            root: None,
            len: 0,
            generation: 0,
            kept: 0,
            retired: VecDeque::new(),
        }
    }

    /// Keeps what it holds now readable, however it changes after: until
    /// [`Tree::release`] lets this seal go.
    pub fn seal(&mut self) -> Sealed {
        let sealed = Sealed {
            generation: self.generation,
            root: self.root,
            hash: self.root(),
        };
        self.generation = self.generation.saturating_add(1);
        sealed
    }

    /// Lets every seal before `sealed` go: the nodes only they named are
    /// made again.
    pub fn release(&mut self, sealed: &Sealed) {
        self.kept = self.kept.max(sealed.generation);
        // Nodes retire in the order of the generations that replace them.
        while let Some(&(replaced, index)) = self.retired.front()
            && replaced <= self.kept
        {
            let _freed = self.retired.pop_front();
            self.vacate(index);
        }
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
            .then(|| self.witness_from(sealed.root, sealed.hash, range))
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
        self.root
            .and_then(|root| self.node(root))
            .map_or_else(empty, Node::hash)
    }

    /// The digest of `key`'s content, if it holds `key`.
    #[must_use]
    pub fn get(&self, key: &[u8]) -> Option<Digest> {
        let (found, _path) = self.descend(key)?;
        match self.node(found)? {
            Node::Leaf {
                key: held, digest, ..
            } if held == key => Some(*digest),
            Node::Leaf { .. } | Node::Fork { .. } => None,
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

    /// Changes to make together: the hashes they touch are brought up to
    /// date once, as the [`Batch`] drops, so that a branch many of them
    /// pass is hashed once rather than once for each.
    pub const fn batch(&mut self) -> Batch<'_> {
        Batch { tree: self }
    }

    /// The tree cut down to what shows every key it holds in `range` and
    /// that it holds no other there: the keys in it, the nearest key on
    /// either side, and the hashes of everything else.
    #[must_use]
    pub fn witness(&self, range: (Bound<&[u8]>, Bound<&[u8]>)) -> Witness {
        self.witness_from(self.root, self.root(), range)
    }

    /// [`Tree::witness`] of the tree under `root`, whose hash is `hash`.
    fn witness_from(
        &self,
        root: Option<Index>,
        hash: Digest,
        range: (Bound<&[u8]>, Bound<&[u8]>),
    ) -> Witness {
        let Some(root) = root else {
            return Witness::new(vec![Item::Empty]);
        };
        let span = crate::merkle::witness::Span::new(range);
        if span.is_empty() {
            return Witness::new(vec![Item::Pruned(hash)]);
        }
        let shown = Shown {
            below: self.nearest(root, |key| span.is_below(key), Side::Right),
            above: self.nearest(root, |key| span.is_above(key), Side::Left),
        };
        let mut items = Vec::new();
        let mut pending = vec![root];
        while let Some(index) = pending.pop() {
            let Some(node) = self.node(index) else {
                continue;
            };
            let first = self.first(index).and_then(|first| self.key(first));
            let last = self.last(index).and_then(|last| self.key(last));
            let item = match (node, first.zip(last)) {
                (_, Some((first, last))) if !shown.meets(first, last) => Item::Pruned(node.hash()),
                (Node::Leaf { key, digest, .. }, _) => Item::Leaf(key.clone(), *digest),
                (
                    Node::Fork {
                        at, left, right, ..
                    },
                    _,
                ) => {
                    pending.push(*right);
                    pending.push(*left);
                    Item::Fork(*at)
                }
            };
            items.push(item);
        }
        Witness::new(items)
    }

    /// The leaf under `from` with the key nearest to the range among
    /// those that are `outside` it: the largest such key when `toward` is
    /// [`Side::Right`], the smallest when it is [`Side::Left`].
    fn nearest(&self, from: Index, outside: impl Fn(&[u8]) -> bool, toward: Side) -> Option<&[u8]> {
        let mut at = from;
        loop {
            match self.node(at)? {
                Node::Leaf { key, .. } => return outside(key).then_some(key.as_slice()),
                Node::Fork { left, right, .. } => {
                    at = self.toward(*left, *right, &outside, toward);
                }
            }
        }
    }

    /// Which child of a branch over `left` and `right` holds the key
    /// [`Tree::nearest`] looks for. Keys on the left all come before those
    /// on the right: it is on the nearer side when that side's key nearest
    /// the other side is still outside.
    fn toward(
        &self,
        left: Index,
        right: Index,
        outside: impl Fn(&[u8]) -> bool,
        toward: Side,
    ) -> Index {
        let (near, far, edge) = match toward {
            Side::Right => (right, left, self.first(right)),
            Side::Left => (left, right, self.last(left)),
        };
        let edge_outside = edge.and_then(|edge| self.key(edge)).is_some_and(outside);
        if edge_outside { near } else { far }
    }

    /// The leaf `key` leads to, and the branches on the way with the side
    /// taken at each: unless the tree is empty.
    fn descend(&self, key: &[u8]) -> Option<(Index, Vec<(Index, Side)>)> {
        let mut at = self.root?;
        let mut path = Vec::new();
        loop {
            match self.node(at)? {
                Node::Leaf { .. } => return Some((at, path)),
                Node::Fork {
                    at: position,
                    left,
                    right,
                    ..
                } => {
                    let went = side(key, *position);
                    path.push((at, went));
                    at = match went {
                        Side::Left => *left,
                        Side::Right => *right,
                    };
                }
            }
        }
    }

    fn node(&self, index: Index) -> Option<&Node> {
        self.nodes.get(index)?.as_ref().map(|(_, node)| node)
    }

    /// The node at `index`, to change: only one no seal names.
    fn slot(&mut self, index: Index) -> Option<&mut Node> {
        let generation = self.generation;
        self.nodes
            .get_mut(index)?
            .as_mut()
            .filter(|(made, _)| *made == generation)
            .map(|(_, node)| node)
    }

    /// The node at `index` as one a write may change: itself, or a copy
    /// where a seal names it, which replaces it from now on.
    fn owned(&mut self, index: Index) -> Option<Index> {
        let (made, node) = self.nodes.get(index)?.as_ref()?;
        if *made == self.generation {
            return Some(index);
        }
        let copy = node.clone();
        self.retired.push_back((self.generation, index));
        Some(self.put(copy))
    }

    /// Makes the branches on `path`, from the root down, nodes a write
    /// may change: copies where a seal names them, each hung where the one
    /// it copies was.
    fn own(&mut self, path: &mut [(Index, Side)]) -> Option<()> {
        let mut above: Option<(Index, Side)> = None;
        for step in path.iter_mut() {
            let (index, went) = *step;
            *step = (self.own_below(above, index)?, went);
            above = Some(*step);
        }
        Some(())
    }

    /// Makes `node`, which hangs on `above`'s side or is the root, a node a
    /// write may change, as [`Tree::own`] does: gives where it is then.
    fn own_below(&mut self, above: Option<(Index, Side)>, node: Index) -> Option<Index> {
        let mine = self.owned(node)?;
        if mine != node {
            self.link(above, mine);
        }
        Some(mine)
    }

    fn key(&self, index: Index) -> Option<&[u8]> {
        match self.node(index)? {
            Node::Leaf { key, .. } => Some(key),
            Node::Fork { .. } => None,
        }
    }

    fn first(&self, index: Index) -> Option<Index> {
        match self.node(index)? {
            Node::Leaf { .. } => Some(index),
            Node::Fork { first, .. } => Some(*first),
        }
    }

    fn last(&self, index: Index) -> Option<Index> {
        match self.node(index)? {
            Node::Leaf { .. } => Some(index),
            Node::Fork { last, .. } => Some(*last),
        }
    }

    fn child(&self, index: Index, went: Side) -> Option<Index> {
        match self.node(index)? {
            Node::Fork { left, right, .. } => Some(match went {
                Side::Left => *left,
                Side::Right => *right,
            }),
            Node::Leaf { .. } => None,
        }
    }

    /// Hangs `node` where the path ends: on `parent`'s side, or as the
    /// root.
    fn link(&mut self, parent: Option<(Index, Side)>, node: Index) {
        let Some((parent, went)) = parent else {
            self.root = Some(node);
            return;
        };
        if let Some(Node::Fork { left, right, .. }) = self.slot(parent) {
            match went {
                Side::Left => *left = node,
                Side::Right => *right = node,
            }
        }
    }

    /// Brings the stale branches up to date, each after those below it.
    /// Every branch above a stale one is stale too, so a walk from the
    /// root that goes only into stale branches meets them all.
    fn settle(&mut self) {
        let mut walk: Vec<(Index, Visit)> = self
            .root
            .map(|root| (root, Visit::Enter))
            .into_iter()
            .collect();
        while let Some((index, visit)) = walk.pop() {
            match visit {
                Visit::Leave => self.refresh(index),
                Visit::Enter if self.is_stale(index) => {
                    walk.push((index, Visit::Leave));
                    let below = self
                        .child(index, Side::Left)
                        .into_iter()
                        .chain(self.child(index, Side::Right));
                    walk.extend(below.map(|child| (child, Visit::Enter)));
                }
                Visit::Enter => {}
            }
        }
    }

    fn is_stale(&self, index: Index) -> bool {
        matches!(
            self.node(index),
            Some(Node::Fork {
                state: State::Stale,
                ..
            })
        )
    }

    /// Marks the branch at `index` out of date: one no seal names, as
    /// every branch on a write's path is once the write owns it.
    fn spoil(&mut self, index: Index) {
        if let Some(Node::Fork { state, .. }) = self.slot(index) {
            *state = State::Stale;
        }
    }

    /// Brings a branch's hash and ends up to date with its children.
    fn refresh(&mut self, index: Index) {
        let Some(Node::Fork { left, right, .. }) = self.node(index) else {
            return;
        };
        let (left, right) = (*left, *right);
        let hashes = self
            .node(left)
            .map(Node::hash)
            .zip(self.node(right).map(Node::hash));
        let ends = self.first(left).zip(self.last(right));
        if let (
            Some(Node::Fork {
                at,
                hash,
                first,
                last,
                state,
                ..
            }),
            Some((left_hash, right_hash)),
            Some((low, high)),
        ) = (self.slot(index), hashes, ends)
        {
            *hash = fork(*at, left_hash, right_hash);
            *first = low;
            *last = high;
            *state = State::Settled;
        }
    }

    fn put(&mut self, node: Node) -> Index {
        let made = Some((self.generation, node));
        if let Some(index) = self.vacant.pop()
            && let Some(slot) = self.nodes.get_mut(index)
        {
            *slot = made;
            return index;
        }
        self.nodes.push(made);
        self.nodes.len().saturating_sub(1)
    }

    /// Takes a node out: at once, unless a seal names it.
    fn free(&mut self, index: Index) {
        let sealed = self
            .nodes
            .get(index)
            .and_then(Option::as_ref)
            .is_some_and(|(made, _)| *made != self.generation);
        if sealed {
            self.retired.push_back((self.generation, index));
        } else {
            self.vacate(index);
        }
    }

    fn vacate(&mut self, index: Index) {
        if let Some(slot) = self.nodes.get_mut(index)
            && slot.take().is_some()
        {
            self.vacant.push(index);
        }
    }
}

/// Changes to a [`Tree`] whose hashes are brought up to date when it
/// drops: until then the tree holds the keys, but not yet their hashes.
#[derive(Debug)]
pub struct Batch<'tree> {
    tree: &'tree mut Tree,
}

impl Batch<'_> {
    /// Sets `key`'s digest to `digest`, and gives the one it replaced.
    pub fn insert(&mut self, key: &[u8], digest: Digest) -> Option<Digest> {
        let Some((found, mut path)) = self.tree.descend(key) else {
            let added = self.tree.put(Node::Leaf {
                key: key.to_vec(),
                digest,
                hash: leaf(key, digest),
            });
            self.tree.root = Some(added);
            self.tree.len = 1;
            return None;
        };
        let Node::Leaf { key: held, .. } = self.tree.node(found)? else {
            return None;
        };
        let Some(at) = split(key, held) else {
            self.tree.own(&mut path)?;
            let found = self.tree.own_below(path.last().copied(), found)?;
            let Some(Node::Leaf {
                digest: old, hash, ..
            }) = self.tree.slot(found)
            else {
                return None;
            };
            let replaced = *old;
            *old = digest;
            *hash = leaf(key, digest);
            self.mark(&path);
            return Some(replaced);
        };
        // The new branch goes above the first one on the path that splits
        // a later bit: every key under it shares the bits before that.
        let depth = path
            .iter()
            .position(|(index, _)| {
                matches!(self.tree.node(*index), Some(Node::Fork { at: later, .. }) if *later > at)
            })
            .unwrap_or(path.len());
        let below = path.get(depth).map_or(found, |(index, _)| *index);
        path.truncate(depth);
        self.tree.own(&mut path)?;
        let added = self.tree.put(Node::Leaf {
            key: key.to_vec(),
            digest,
            hash: leaf(key, digest),
        });
        let (left, right) = match side(key, at) {
            Side::Left => (added, below),
            Side::Right => (below, added),
        };
        let branch = self.tree.put(Node::Fork {
            at,
            left,
            right,
            hash: digest,
            first: left,
            last: right,
            state: State::Stale,
        });
        self.tree.link(path.last().copied(), branch);
        self.mark(&path);
        self.tree.len = self.tree.len.saturating_add(1);
        None
    }

    /// Takes `key` out, and gives its digest, if it held `key`.
    pub fn remove(&mut self, key: &[u8]) -> Option<Digest> {
        let (found, mut path) = self.tree.descend(key)?;
        let removed = match self.tree.node(found)? {
            Node::Leaf {
                key: held, digest, ..
            } if held == key => *digest,
            Node::Leaf { .. } | Node::Fork { .. } => return None,
        };
        self.tree.free(found);
        match path.pop() {
            None => self.tree.root = None,
            Some((parent, went)) => {
                let sibling = self.tree.child(parent, went.other())?;
                self.tree.free(parent);
                self.tree.own(&mut path)?;
                self.tree.link(path.last().copied(), sibling);
                self.mark(&path);
            }
        }
        self.tree.len = self.tree.len.saturating_sub(1);
        Some(removed)
    }

    /// Marks the branches on `path` out of date.
    fn mark(&mut self, path: &[(Index, Side)]) {
        for (index, _) in path {
            self.tree.spoil(*index);
        }
    }
}

impl Drop for Batch<'_> {
    fn drop(&mut self) {
        self.tree.settle();
    }
}

/// Whether a walk comes to a branch, or leaves it once below it is done.
#[derive(Debug, Clone, Copy)]
enum Visit {
    Enter,
    Leave,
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

    use super::{Node, Tree};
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
        let (_, path) = tree.descend(b"ba").unwrap();
        let (branch, _) = path[1];
        let marked = digest(9);
        if let Some(Node::Fork { hash, .. }) = tree.slot(branch) {
            *hash = marked;
        }
        let _old = tree.batch().insert(b"aa", digest(1));
        assert_eq!(
            tree.node(branch).map(Node::hash),
            Some(marked),
            "left as it was"
        );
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
        assert!(tree.nodes.len() <= 3, "{} nodes", tree.nodes.len());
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
        assert_eq!(tree.nodes.iter().flatten().count(), 1, "only `a` left");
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
            let live = tree.nodes.iter().flatten().count();
            prop_assert_eq!(live, model.len().saturating_mul(2).saturating_sub(1));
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
