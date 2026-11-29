//! The tree: a crit-bit tree whose nodes carry their hashes.
//!
//! Each branch splits its keys at the first bit where they differ, so the
//! shape follows from the keys alone. Keys may make the tree as deep as
//! it holds keys (`a`, `aa`, `aaa`, ...), and anyone allowed to write
//! chooses the keys, so nothing here recurses: nodes live in one arena
//! and every walk keeps its own path.

use std::cmp::Ordering;
use std::ops::Bound;

use crate::merkle::bits::{Position, Side, side, split};
use crate::merkle::witness::{Item, Witness};
use crate::merkle::{Digest, empty, fork, leaf};

/// Where a node is in the arena.
type Index = usize;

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
    },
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
    nodes: Vec<Option<Node>>,
    vacant: Vec<Index>,
    root: Option<Index>,
    len: usize,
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
        }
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
        let Some((found, mut path)) = self.descend(key) else {
            let added = self.put(Node::Leaf {
                key: key.to_vec(),
                digest,
                hash: leaf(key, digest),
            });
            self.root = Some(added);
            self.len = 1;
            return None;
        };
        let Node::Leaf {
            key: held,
            digest: old,
            hash,
        } = self.slot(found)?
        else {
            return None;
        };
        let Some(at) = split(key, held) else {
            let replaced = *old;
            *old = digest;
            *hash = leaf(key, digest);
            self.refresh_all(&path);
            return Some(replaced);
        };
        // The new branch goes above the first one on the path that splits
        // a later bit: every key under it shares the bits before that.
        let depth = path
            .iter()
            .position(|(index, _)| {
                matches!(self.node(*index), Some(Node::Fork { at: later, .. }) if *later > at)
            })
            .unwrap_or(path.len());
        let below = path.get(depth).map_or(found, |(index, _)| *index);
        path.truncate(depth);
        let added = self.put(Node::Leaf {
            key: key.to_vec(),
            digest,
            hash: leaf(key, digest),
        });
        let (left, right) = match side(key, at) {
            Side::Left => (added, below),
            Side::Right => (below, added),
        };
        let branch = self.put(Node::Fork {
            at,
            left,
            right,
            hash: digest,
            first: left,
            last: right,
        });
        self.refresh(branch);
        self.link(path.last().copied(), branch);
        self.refresh_all(&path);
        self.len = self.len.saturating_add(1);
        None
    }

    /// Takes `key` out, and gives its digest, if it held `key`.
    pub fn remove(&mut self, key: &[u8]) -> Option<Digest> {
        let (found, mut path) = self.descend(key)?;
        let removed = match self.node(found)? {
            Node::Leaf {
                key: held, digest, ..
            } if held == key => *digest,
            Node::Leaf { .. } | Node::Fork { .. } => return None,
        };
        self.free(found);
        match path.pop() {
            None => self.root = None,
            Some((parent, went)) => {
                let sibling = self.child(parent, went.other())?;
                self.free(parent);
                self.link(path.last().copied(), sibling);
                self.refresh_all(&path);
            }
        }
        self.len = self.len.saturating_sub(1);
        Some(removed)
    }

    /// The tree cut down to what shows every key it holds in `range` and
    /// that it holds no other there: the keys in it, the nearest key on
    /// either side, and the hashes of everything else.
    #[must_use]
    pub fn witness(&self, range: (Bound<&[u8]>, Bound<&[u8]>)) -> Witness {
        let Some(root) = self.root else {
            return Witness::new(vec![Item::Empty]);
        };
        let span = crate::merkle::witness::Span::new(range);
        if span.is_empty() {
            return Witness::new(vec![Item::Pruned(self.root())]);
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
        self.nodes.get(index)?.as_ref()
    }

    fn slot(&mut self, index: Index) -> Option<&mut Node> {
        self.nodes.get_mut(index)?.as_mut()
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

    /// Brings the branches on `path` up to date, the deepest first.
    fn refresh_all(&mut self, path: &[(Index, Side)]) {
        for (index, _) in path.iter().rev() {
            self.refresh(*index);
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
                ..
            }),
            Some((left_hash, right_hash)),
            Some((low, high)),
        ) = (self.slot(index), hashes, ends)
        {
            *hash = fork(*at, left_hash, right_hash);
            *first = low;
            *last = high;
        }
    }

    fn put(&mut self, node: Node) -> Index {
        if let Some(index) = self.vacant.pop()
            && let Some(slot) = self.nodes.get_mut(index)
        {
            *slot = Some(node);
            return index;
        }
        self.nodes.push(Some(node));
        self.nodes.len().saturating_sub(1)
    }

    fn free(&mut self, index: Index) {
        if let Some(slot) = self.nodes.get_mut(index)
            && slot.take().is_some()
        {
            self.vacant.push(index);
        }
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

    use proptest::prelude::*;

    use super::Tree;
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

    proptest! {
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
