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
//! A tree can [`Tree::seal`] what it holds: the arenas keep what its nodes
//! held then, until [`Tree::release`] lets every seal that could ask go.
//!
//! A [`Batch`] keeps its place between its writes: the path to the last
//! key it met. The next key starts where it leaves that path, and a bunch
//! or a branch is hashed as the path leaves it, once for all the writes
//! below it when they come in the order of their keys.

use std::cmp::Ordering;
use std::ops::Bound;

use crate::merkle::arena::{Arena, At, Generation};
use crate::merkle::bits::{Position, Side, side, split};
use crate::merkle::bunch::{Bunch, Cut};
use crate::merkle::witness::{Item, Witness};
use crate::merkle::{Digest, empty, fork};

/// A branch: the keys below it agree up to `at`, and go left or right by
/// their bit there.
#[derive(Debug, Clone, Copy)]
struct Fork {
    at: Position,
    left: Child,
    right: Child,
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
    Bunch(At),
    /// Another branch, with the bunch that has its outermost key on this
    /// side: the smallest on the left, the largest on the right.
    Fork {
        node: At,
        edge: At,
    },
}

impl Below {
    /// The bunch with the outermost key.
    const fn edge(self) -> At {
        match self {
            Self::Bunch(edge) | Self::Fork { edge, .. } => edge,
        }
    }

    const fn place(self) -> Place {
        match self {
            Self::Bunch(bunch) => Place::Bunch(bunch),
            Self::Fork { node, .. } => Place::Fork(node),
        }
    }
}

/// Where a node is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Place {
    Bunch(At),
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

/// What a write replaced in a bunch: the digest of one of its leaves. A
/// write that changes which keys it holds makes another bunch.
#[derive(Debug, Clone, Copy)]
struct Replaced {
    leaf: usize,
    digest: Digest,
}

/// An ordered Merkle tree: keys, each with the [`Digest`] of its content,
/// named all together by [`Tree::root`].
#[derive(Debug, Clone, Default)]
pub struct Tree {
    bunches: Arena<Bunch, Replaced>,
    forks: Arena<Fork, Fork>,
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
            bunches: Arena::new(),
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
        self.bunches.release(self.kept);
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
                Place::Bunch(at) => {
                    let bunch = self.bunches.get(at)?;
                    return bunch.digest(bunch.find(key).ok()?);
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

    /// Changes to make together: a bunch or a branch that many of them
    /// pass is hashed once rather than once for each, when they come in the
    /// order of their keys.
    pub const fn batch(&mut self) -> Batch<'_> {
        Batch {
            tree: self,
            path: Vec::new(),
            changed: 0,
            bunch: None,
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
            let at = match place {
                Place::Bunch(at) => {
                    items.extend(self.shown(at, then, &shown));
                    continue;
                }
                Place::Fork(at) => at,
            };
            let Some(fork) = self.forks.held(at, then) else {
                continue;
            };
            let ends = self.ends(fork);
            if ends.is_some_and(|(first, last)| !shown.meets(first, last)) {
                items.push(Item::Pruned(hash));
                continue;
            }
            items.push(Item::Fork(fork.at));
            pending.push((fork.right.node.place(), fork.right.hash));
            pending.push((fork.left.node.place(), fork.left.hash));
        }
        Witness::new(items)
    }

    /// The part of a witness that shows what is `shown` of the bunch at
    /// `at`, as it was at a generation.
    fn shown(&self, at: At, then: Generation, shown: &Shown<'_>) -> Vec<Item> {
        self.bunch(at, then)
            .and_then(|bunch| bunch.witness(|key| shown.meets(key, key)))
            .unwrap_or_default()
    }

    /// The key under `from`, as it was at a generation, that is nearest to
    /// the range among those that are `outside` it: the largest such key
    /// when `toward` is [`Side::Right`], the smallest when it is
    /// [`Side::Left`].
    fn nearest(
        &self,
        (from, then): (Place, Generation),
        outside: impl Fn(&[u8]) -> bool,
        toward: Side,
    ) -> Option<&[u8]> {
        let mut at = from;
        loop {
            match at {
                Place::Bunch(at) => return self.bunches.get(at)?.furthest(outside, toward),
                Place::Fork(node) => {
                    let fork = self.forks.held(node, then)?;
                    at = self.nearer((fork, then), &outside, toward)?;
                }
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
        let edge = match near {
            Place::Bunch(at) => at,
            Place::Fork(at) => {
                let below = self.forks.held(at, then)?;
                below.child(toward.other()).node.edge()
            }
        };
        Some(if self.key(edge, toward.other()).is_some_and(outside) {
            near
        } else {
            fork.child(toward.other()).node.place()
        })
    }

    /// The outermost key on one side of a bunch: the same at every seal
    /// that names the bunch.
    fn key(&self, bunch: At, on: Side) -> Option<&[u8]> {
        self.bunches.get(bunch)?.outermost(on)
    }

    /// The smallest and the largest key below `fork`.
    fn ends(&self, fork: &Fork) -> Option<(&[u8], &[u8])> {
        let first = self.key(fork.left.node.edge(), Side::Left)?;
        Some((first, self.key(fork.right.node.edge(), Side::Right)?))
    }

    /// The bunch at `at` as the seal of generation `then` names it.
    fn bunch(&self, at: At, then: Generation) -> Option<Bunch> {
        let mut bunch = self.bunches.get(at)?.clone();
        for was in self.bunches.since(at, then) {
            bunch.set(was.leaf, was.digest);
        }
        Some(bunch)
    }

    /// What a branch knows of the node at `place`, whose hash is `hash`,
    /// on its side `went`.
    fn child(&self, went: Side, (place, hash): (Place, Digest)) -> Option<Child> {
        let node = match place {
            Place::Bunch(bunch) => Below::Bunch(bunch),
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
    /// In the bunch its path leads to, or in none.
    Within(At),
    /// Nowhere: it differs first here from the keys its path leads to,
    /// which a branch on the path parts from others further on.
    Apart(Position),
    /// Nowhere, as the tree is empty.
    Empty,
}

/// Changes to a [`Tree`] whose hashes are up to date once it drops: until
/// then the nodes on its path are not hashed again yet.
#[derive(Debug)]
pub struct Batch<'tree> {
    tree: &'tree mut Tree,
    /// The branches from the root to `bunch`.
    path: Vec<Step>,
    /// How many nodes from the root, those of `path` and then `bunch`, a
    /// write changed, or what is below them: those to hash as the path
    /// leaves them.
    changed: usize,
    /// The bunch the path leads to, once it met a key.
    bunch: Option<At>,
}

impl Batch<'_> {
    /// Sets `key`'s digest to `digest`, and gives the one it replaced.
    pub fn insert(&mut self, key: &[u8], digest: Digest) -> Option<Digest> {
        match self.seek(key) {
            Sought::Within(at) => {
                let held = self.tree.bunches.get(at)?;
                match held.find(key) {
                    Ok(leaf) => return self.replace(at, leaf, digest),
                    Err(place) => {
                        let (bunch, cut) = held.with(place, key, digest);
                        self.tree.bunches.free(at, self.tree.generation);
                        self.hold(bunch)?;
                        self.part(cut)?;
                    }
                }
            }
            Sought::Apart(at) => {
                // The new branch goes above the first one on the path that
                // splits a later bit: every key under it shares the bits
                // before that.
                self.rise(at);
                let below = self.tree.hung(self.path.last())?;
                self.hold(Bunch::one(key, digest))?;
                self.branch(at, side(key, at), below)?;
            }
            Sought::Empty => self.hold(Bunch::one(key, digest))?,
        }
        self.tree.len = self.tree.len.saturating_add(1);
        self.touch();
        None
    }

    /// Sets the digest of a leaf of the bunch the path leads to, and gives
    /// the one it replaced.
    fn replace(&mut self, at: At, leaf: usize, digest: Digest) -> Option<Digest> {
        let was = Replaced {
            leaf,
            digest: self.tree.bunches.get(at)?.digest(leaf)?,
        };
        let bunch = self.tree.bunches.replace(at, self.tree.generation, was)?;
        bunch.set(leaf, digest);
        self.touch();
        Some(was.digest)
    }

    /// Puts `bunch` in the tree, where the path leads.
    fn hold(&mut self, bunch: Bunch) -> Option<()> {
        self.bunch = Some(self.tree.bunches.put(bunch, self.tree.generation)?);
        Some(())
    }

    /// Hangs the bunches cut from beside the one the path leads to.
    fn part(&mut self, cut: Vec<Cut>) -> Option<()> {
        for (at, went, bunch) in cut {
            let hash = bunch.hash()?;
            let other = self.tree.bunches.put(bunch, self.tree.generation)?;
            self.branch(at, went, (Place::Bunch(other), hash))?;
        }
        Some(())
    }

    /// Makes a branch at `at` just above the bunch the path leads to, which
    /// is on its side `went`, with `other` on the other side. The bunch is
    /// hashed as the path leaves it.
    fn branch(&mut self, at: Position, went: Side, other: (Place, Digest)) -> Option<()> {
        let mine = Child {
            node: Below::Bunch(self.bunch?),
            hash: empty(),
        };
        let other = self.tree.child(went.other(), other)?;
        let (left, right) = match went {
            Side::Left => (mine, other),
            Side::Right => (other, mine),
        };
        let fork = Fork { at, left, right };
        let node = self.tree.forks.put(fork, self.tree.generation)?;
        self.path.push(Step { node, at, went });
        Some(())
    }

    /// Every node on the path is to be hashed again.
    const fn touch(&mut self) {
        self.changed = self.path.len().saturating_add(1);
    }

    /// Takes `key` out, and gives its digest, if it held `key`.
    pub fn remove(&mut self, key: &[u8]) -> Option<Digest> {
        let Sought::Within(at) = self.seek(key) else {
            return None;
        };
        let held = self.tree.bunches.get(at)?;
        let leaf = held.find(key).ok()?;
        let (removed, left) = (held.digest(leaf)?, held.without(leaf));
        self.tree.bunches.free(at, self.tree.generation);
        self.tree.len = self.tree.len.saturating_sub(1);
        self.bunch = None;
        if let Some(left) = left {
            self.hold(left)?;
            self.touch();
        } else {
            self.lift(key);
        }
        self.join();
        Some(removed)
    }

    /// Hangs what is beside the path's end, now that nothing is there, in
    /// place of the branch above both, and goes down there.
    fn lift(&mut self, key: &[u8]) {
        let Some((sibling, _)) = self.beside() else {
            self.tree.root = None;
            self.changed = 0;
            return;
        };
        self.close(sibling);
        let _any = self.fall(key);
    }

    /// The node on the other side of the last branch on the path, with its
    /// hash, and the side it is on.
    fn beside(&self) -> Option<((Place, Digest), Side)> {
        let parent = self.path.last()?;
        let other = parent.went.other();
        let child = self.tree.forks.get(parent.node)?.child(other);
        Some(((child.node.place(), child.hash), other))
    }

    /// Hangs `node`, with its hash, in place of the last branch on the
    /// path.
    fn close(&mut self, node: (Place, Digest)) {
        if let Some(parent) = self.path.pop() {
            self.tree.forks.free(parent.node, self.tree.generation);
            self.tree.hang(self.path.last(), node);
            self.changed = self.path.len();
        }
    }

    /// Joins the bunch the path leads to with those beside it, as far as
    /// they are small.
    fn join(&mut self) {
        while let Some(joined) = self.joined() {
            let now = self.tree.generation;
            let Some(((Place::Bunch(sibling), hash), _)) = self.beside() else {
                return;
            };
            if let Some(mine) = self.bunch.take() {
                self.tree.bunches.free(mine, now);
            }
            self.close((Place::Bunch(sibling), hash));
            self.tree.bunches.free(sibling, now);
            if self.hold(joined).is_none() {
                return;
            }
            self.touch();
        }
    }

    /// The bunch the path leads to and the one beside it as one, if they
    /// are small.
    fn joined(&self) -> Option<Bunch> {
        let ((Place::Bunch(sibling), _), on) = self.beside()? else {
            return None;
        };
        let mine = self.tree.bunches.get(self.bunch?)?;
        let sibling = self.tree.bunches.get(sibling)?;
        match on {
            Side::Left => sibling.joined(mine),
            Side::Right => mine.joined(sibling),
        }
    }

    /// Goes to where `key` is, or would be: from where it is now, up only
    /// as far as the keys agree.
    fn seek(&mut self, key: &[u8]) -> Sought {
        if let Some(sought) = self.bunch.and_then(|bunch| self.compare(key, bunch)) {
            let Sought::Apart(at) = sought else {
                return sought;
            };
            // Without a branch where the keys part, `key` is nowhere.
            let Ok(parting) = self.path.binary_search_by(|step| step.at.cmp(&at)) else {
                return sought;
            };
            self.leave(parting.saturating_add(1));
            if let Some(step) = self.path.last_mut() {
                step.went = step.went.other();
            }
        }
        self.fall(key)
            .and_then(|bunch| self.compare(key, bunch))
            .unwrap_or(Sought::Empty)
    }

    /// Where `key` is, as the keys of `bunch`, which the path leads to,
    /// tell: a key that parts from them only after the last branch on the
    /// path is with them.
    fn compare(&self, key: &[u8], bunch: At) -> Option<Sought> {
        let met = self.tree.key(bunch, Side::Left)?;
        let last = self.path.last().map(|step| step.at);
        Some(match split(key, met) {
            Some(at) if last.is_some_and(|last| at <= last) => Sought::Apart(at),
            Some(_) | None => Sought::Within(bunch),
        })
    }

    /// Goes down from where the path ends to the bunch `key` leads to.
    fn fall(&mut self, key: &[u8]) -> Option<At> {
        let (mut place, _) = self.tree.hung(self.path.last())?;
        self.bunch = loop {
            match place {
                Place::Bunch(bunch) => break Some(bunch),
                Place::Fork(node) => {
                    let fork = self.tree.forks.get(node)?;
                    let (at, went) = (fork.at, side(key, fork.at));
                    self.path.push(Step { node, at, went });
                    place = fork.child(went).node.place();
                }
            }
        };
        self.bunch
    }

    /// Goes up past every branch on the path that splits a later bit than
    /// `at`.
    fn rise(&mut self, at: Position) {
        self.leave(self.path.partition_point(|step| step.at <= at));
    }

    /// Leaves the bunch, and goes up until `depth` branches are left on
    /// the path: each node it leaves that a write changed is hashed.
    fn leave(&mut self, depth: usize) {
        if let Some(left) = self.bunch.take()
            && self.changed > self.path.len()
        {
            self.changed = self.path.len();
            if let Some(hash) = self.tree.bunches.get(left).and_then(Bunch::hash) {
                self.tree.hang(self.path.last(), (Place::Bunch(left), hash));
            }
        }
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

    use super::{Below, Fork, Place, Tree};
    use crate::merkle::Digest;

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
        tree.forks.change(root, 0).unwrap().right.hash = marked;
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
        tree.forks.change(left, 0).unwrap().right.hash = marked;
        assert_eq!(tree.remove(&[0]), Some(digest(0)), "removed");
        let kept = tree.forks.get(root).unwrap().left;
        assert!(matches!(kept.node, Below::Bunch(_)), "moved up");
        assert_eq!(kept.hash, marked, "as it was");
    }

    #[test]
    fn leaves_are_bunched() {
        let mut tree = Tree::new();
        for key in 0..64_u8 {
            assert_eq!(tree.insert(&[key], digest(0)), None, "new");
        }
        assert_eq!(tree.bunches.places().1, 8, "as many as each may hold");
        assert_eq!(tree.forks.places().1, 7, "branches between them");
        for key in (0..64_u8).filter(|key| key % 8 != 0) {
            assert_eq!(tree.remove(&[key]), Some(digest(0)), "removed");
        }
        assert_eq!(tree.len(), 8, "one of each");
        assert_eq!(tree.bunches.places().1, 2, "joined, four in each");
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
        assert_eq!(tree.bunches.places(), (1, 0), "bunches");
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
        assert_eq!(tree.bunches.places(), (2, 1), "only that of `a` left");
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
            let (bunches, forks) = (tree.bunches.places().1, tree.forks.places().1);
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
