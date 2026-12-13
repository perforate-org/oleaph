//! A B+ tree map from byte keys whose clones share its nodes: a clone
//! costs one reference count, and a write copies only the nodes on its
//! path that a clone still shares. So a state in memory is imaged from a
//! clone taken in an instant, while it goes on taking writes.
//!
//! A node copied for such a write costs a few allocations, not one for
//! each key and value: a node keeps its keys packed in one buffer, and a
//! leaf its values each behind a reference count, so the copy shares the
//! values the write leaves alone.

use std::cmp::Ordering;
use std::fmt;
use std::mem;
use std::ops::Bound;
use std::sync::Arc;

use self::packed::Packed;

mod packed;

/// The most entries of a leaf, and the most children of a branch.
const MOST: usize = 16;
/// The fewest a node keeps, after a removal, before it merges with a
/// neighbour: a quarter of the most.
const FEWEST: usize = MOST >> 2;
/// How full a node built from sorted entries, three quarters of the
/// most: room to grow before it splits, and to shrink before it merges.
const FILL: usize = MOST - (MOST >> 2);

// A node split in two keeps more than the fewest in each half, and one
// built from sorted entries is fuller than the fewest, so it does not
// merge at once, yet has room to grow before it splits.
const _: () = assert!(
    2 <= FEWEST && FEWEST < MOST >> 1 && FEWEST < FILL && FILL < MOST,
    "the bounds of a node leave room between merging and splitting"
);

/// What a value, under its key, adds to the tallies of a [`CowMap`]:
/// each branch keeps the sum of what its keys weigh, so the weight of the
/// keys before any key is summed down one path.
pub(super) trait Weigh {
    /// Its weight under `key`.
    fn weight(&self, key: &[u8]) -> Weight;
}

/// What keys weigh together: how many there are, how many of them
/// count, and how many bytes they take.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Weight {
    keys: u64,
    counted: u64,
    bytes: u64,
}

/// Which part of a [`Weight`] to go by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Part {
    Counted,
    Bytes,
}

impl Weight {
    const ZERO: Self = Self {
        keys: 0,
        counted: 0,
        bytes: 0,
    };

    /// One key, that counts as `counted` and takes `bytes`.
    pub(super) const fn new(counted: u64, bytes: u64) -> Self {
        Self {
            keys: 1,
            counted,
            bytes,
        }
    }

    const fn plus(self, other: Self) -> Self {
        Self {
            keys: self.keys.saturating_add(other.keys),
            counted: self.counted.saturating_add(other.counted),
            bytes: self.bytes.saturating_add(other.bytes),
        }
    }

    const fn minus(self, other: Self) -> Self {
        Self {
            keys: self.keys.saturating_sub(other.keys),
            counted: self.counted.saturating_sub(other.counted),
            bytes: self.bytes.saturating_sub(other.bytes),
        }
    }
}

impl Part {
    /// This part of `weight`.
    const fn of(self, weight: Weight) -> u64 {
        match self {
            Self::Counted => weight.counted,
            Self::Bytes => weight.bytes,
        }
    }
}

/// Byte keys in order, each with a value.
#[derive(Clone)]
pub(super) struct CowMap<V> {
    root: Arc<Node<V>>,
    len: usize,
}

#[derive(Clone)]
enum Node<V> {
    Leaf(Leaf<V>),
    Branch(Branch<V>),
}

/// Entries in key order: the keys packed in one buffer, and their values
/// beside them in the same order, each shared with the copies of the leaf
/// until a write changes it there.
#[derive(Clone)]
struct Leaf<V> {
    keys: Packed,
    values: Vec<Arc<V>>,
}

/// Children in key order, each but the first after the key before it:
/// the keys of child `i + 1` are at or past `lows[i]`, and those of
/// child `i` before it.
#[derive(Clone)]
struct Branch<V> {
    lows: Packed,
    children: Vec<Arc<Node<V>>>,
    /// What its keys weigh together.
    weight: Weight,
}

/// Whether a write added a key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Added {
    Key,
    Nothing,
}

/// A node split off the right of one that grew too large, and its
/// lowest key.
type Split<V> = (Vec<u8>, Arc<Node<V>>);

/// What the key a write changed weighed before it and after.
#[derive(Debug, Clone, Copy)]
struct Shift {
    was: Weight,
    now: Weight,
}

/// What a write did below a node.
struct Wrote<V> {
    added: Added,
    shift: Shift,
    split: Option<Split<V>>,
}

/// Whether a key stays after [`CowMap::prune`] changed it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Keep {
    Kept,
    Dropped,
}

/// What pruning a key did below a node.
#[derive(Debug, Clone, Copy)]
enum Pruned {
    /// It stayed, changed by this shift.
    Kept(Shift),
    /// It went, and weighed this much.
    Dropped(Weight),
}

impl Shift {
    /// `weight` with the key's weight changed.
    const fn applied(self, weight: Weight) -> Weight {
        weight.minus(self.was).plus(self.now)
    }
}

impl<V> Default for CowMap<V> {
    fn default() -> Self {
        Self {
            root: empty(),
            len: 0,
        }
    }
}

impl<V: Clone + Weigh> CowMap<V> {
    /// How many keys it holds.
    pub(super) const fn len(&self) -> usize {
        self.len
    }

    /// The value of `key`, if it holds it.
    pub(super) fn get(&self, key: &[u8]) -> Option<&V> {
        let mut node = &*self.root;
        loop {
            match node {
                Node::Leaf(leaf) => {
                    return leaf.values.get(leaf.find(key).ok()?).map(|value| &**value);
                }
                Node::Branch(branch) => node = branch.children.get(branch.child_for(key))?,
            }
        }
    }

    /// Changes the value of `key` by `change`, starting from the default
    /// value if it holds none.
    pub(super) fn update(&mut self, key: &[u8], change: impl FnOnce(&mut V))
    where
        V: Default,
    {
        let Wrote { added, split, .. } = Arc::make_mut(&mut self.root).update(key, change);
        if added == Added::Key {
            self.len = self.len.saturating_add(1);
        }
        if let Some((low, right)) = split {
            let left = mem::replace(&mut self.root, empty());
            let lows = std::iter::once(low.as_slice()).collect();
            self.root = Arc::new(Node::Branch(Branch::new(lows, vec![left, right])));
        }
    }

    /// Changes the value of `key` by `prune`, if it holds it and `due`
    /// holds for the value, and takes it out if `prune` says so: one walk
    /// down the map, where a read, a change and then a removal would take
    /// three. Where a clone shares a node on the path, it reads first, so
    /// that a value not due costs no copy, and changes it in a second
    /// walk.
    pub(super) fn prune(
        &mut self,
        key: &[u8],
        due: impl Fn(&V) -> bool,
        prune: impl FnOnce(&mut V) -> Keep,
    ) {
        let pruned = match Node::prune_owned(&mut self.root, key, &due, prune) {
            Ok(pruned) => pruned,
            Err(prune) => {
                if !self.get(key).is_some_and(&due) {
                    return;
                }
                Arc::make_mut(&mut self.root).prune(key, prune)
            }
        };
        if let Some(Pruned::Dropped(_)) = pruned {
            self.len = self.len.saturating_sub(1);
            self.lower();
        }
    }

    /// Takes `key` and its value out, if it holds it.
    pub(super) fn remove(&mut self, key: &[u8]) -> Option<V> {
        let removed = Arc::make_mut(&mut self.root).remove(key)?;
        self.len = self.len.saturating_sub(1);
        self.lower();
        Some(removed)
    }

    /// Keeps only the keys `keep` says to, which may change their values.
    pub(super) fn retain(&mut self, mut keep: impl FnMut(&[u8], &mut V) -> bool) {
        self.len = Arc::make_mut(&mut self.root).retain(&mut keep);
        self.lower();
    }

    /// Moves every key at or after `at` into a map of its own: the
    /// nodes on the path to `at` are cut in two, and those on either side
    /// of it are shared, not copied.
    pub(super) fn split_off(&mut self, at: &[u8]) -> Self {
        let (left, right) = Node::cut(mem::replace(&mut self.root, empty()), at);
        *self = Self::rooted(left);
        Self::rooted(right)
    }

    /// The map whose root is `root`.
    fn rooted(root: Arc<Node<V>>) -> Self {
        let len = usize::try_from(root.weight().keys).unwrap_or(usize::MAX);
        let mut map = Self { root, len };
        map.lower();
        map
    }

    /// Its keys and values in key order, taken out where no clone shares
    /// them, else copied.
    pub(super) fn into_entries(self) -> Vec<(Vec<u8>, V)> {
        let mut entries = Vec::with_capacity(self.len);
        Node::drain(self.root, &mut entries);
        entries
    }

    /// Its keys from `start` to `end`, in key order. An empty or reversed
    /// range yields nothing.
    pub(super) fn range(&self, start: Bound<&[u8]>, end: Bound<&[u8]>) -> Range<'_, V> {
        let mut range = Range {
            stack: Vec::new(),
            leaf: None,
            end: end.map(<[u8]>::to_vec),
        };
        range.seek(&self.root, start);
        range
    }

    /// The map of `entries`, which are in key order, each key once.
    #[cfg(test)]
    fn build(entries: Vec<(Vec<u8>, V)>) -> Self {
        let len = entries.len();
        let mut level: Vec<(Vec<u8>, Arc<Node<V>>)> = Vec::new();
        let mut entries = entries.into_iter().peekable();
        while let Some((low, _)) = entries.peek() {
            let low = low.clone();
            let leaf = Leaf::of(entries.by_ref().take(FILL));
            level.push((low, Arc::new(Node::Leaf(leaf))));
        }
        // Up a level while there is more than one node to hold.
        while let [_, _, ..] = level.as_slice() {
            let mut nodes = level.into_iter().peekable();
            let mut above = Vec::new();
            while let Some((low, _)) = nodes.peek() {
                let low = low.clone();
                let (lows, children): (Vec<_>, Vec<_>) = nodes.by_ref().take(FILL).unzip();
                // A branch keeps no low for its first child.
                let lows = lows.iter().skip(1).map(Vec::as_slice).collect();
                above.push((low, Arc::new(Node::Branch(Branch::new(lows, children)))));
            }
            level = above;
        }
        level
            .pop()
            .map_or_else(Self::default, |(_, root)| Self { root, len })
    }

    /// What its keys from `start` to `end` weigh together, summed down
    /// two paths.
    pub(super) fn weigh(&self, start: Bound<&[u8]>, end: Bound<&[u8]>) -> u64 {
        let through = Part::Counted.of(match end {
            // The keys before the end, or at it if it is included.
            Bound::Included(end) => self.root.before(Bound::Excluded(end)),
            Bound::Excluded(end) => self.root.before(Bound::Included(end)),
            Bound::Unbounded => self.root.weight(),
        });
        through.saturating_sub(Part::Counted.of(self.root.before(start)))
    }

    /// The bytes its keys take together, as their values weigh them.
    pub(super) fn bytes(&self) -> u64 {
        Part::Bytes.of(self.root.weight())
    }

    /// The first key at which the bytes of the keys up to it, itself
    /// included, pass `bytes`. Found down one path.
    pub(super) fn reaching(&self, bytes: u64) -> Option<&[u8]> {
        self.find(Part::Bytes, bytes)
    }

    /// The key from `start` on before which the keys from `start` weigh
    /// `index`, and which weighs something itself: with keys that weigh
    /// one or nothing, the key of rank `index` among those that weigh
    /// one. Found down one path.
    pub(super) fn nth(&self, start: Bound<&[u8]>, index: u64) -> Option<&[u8]> {
        let skipped = Part::Counted.of(self.root.before(start));
        self.find(Part::Counted, skipped.saturating_add(index))
    }

    /// The key before which the keys weigh `index` or less by `part`, and
    /// with which they weigh more. Found down one path.
    fn find(&self, part: Part, index: u64) -> Option<&[u8]> {
        let mut next = Some((&*self.root, index));
        while let Some((node, left)) = next {
            match node {
                Node::Leaf(leaf) => {
                    return pick(leaf.iter(), |(key, value)| part.of(value.weight(key)), left)
                        .map(|((key, _), _)| key);
                }
                Node::Branch(branch) => {
                    next = pick(
                        branch.children.iter().map(|child| &**child),
                        |child| part.of(child.weight()),
                        left,
                    );
                }
            }
        }
        None
    }

    /// Puts the only child of a root branch in its place, until the root
    /// is a leaf or has two children or more.
    fn lower(&mut self) {
        while let Node::Branch(branch) = &*self.root {
            let only = match branch.children.as_slice() {
                [] => empty(),
                [only] => Arc::clone(only),
                _ => return,
            };
            self.root = only;
        }
    }
}

impl<V: Clone + Weigh> Node<V> {
    /// What its keys weigh together.
    fn weight(&self) -> Weight {
        match self {
            Self::Leaf(leaf) => leaf.iter().fold(Weight::ZERO, |sum, (key, value)| {
                sum.plus(value.weight(key))
            }),
            Self::Branch(branch) => branch.weight,
        }
    }

    /// What its keys before `bound` weigh together.
    fn before(&self, bound: Bound<&[u8]>) -> Weight {
        let mut sum = Weight::ZERO;
        let mut next = Some(self);
        while let Some(node) = next {
            next = match node {
                Self::Leaf(leaf) => {
                    let passed = leaf.iter().take_while(|(key, _)| before(key, bound));
                    sum = passed.fold(sum, |sum, (key, value)| sum.plus(value.weight(key)));
                    None
                }
                Self::Branch(branch) => {
                    let (passed, child) = branch.before(bound);
                    sum = sum.plus(passed);
                    child
                }
            };
        }
        sum
    }

    /// How many entries or children it has.
    const fn size(&self) -> usize {
        match self {
            Self::Leaf(leaf) => leaf.len(),
            Self::Branch(branch) => branch.children.len(),
        }
    }

    fn update(&mut self, key: &[u8], change: impl FnOnce(&mut V)) -> Wrote<V>
    where
        V: Default,
    {
        match self {
            Self::Leaf(leaf) => leaf.update(key, change),
            Self::Branch(branch) => {
                let at = branch.child_for(key);
                let Some(child) = branch.children.get_mut(at) else {
                    return Wrote {
                        added: Added::Nothing,
                        shift: Shift {
                            was: Weight::ZERO,
                            now: Weight::ZERO,
                        },
                        split: None,
                    };
                };
                let Wrote {
                    added,
                    shift,
                    split,
                } = Arc::make_mut(child).update(key, change);
                // A split moves keys between children, not out of this one.
                if let Some((low, right)) = split {
                    branch.lows.insert(at, &low);
                    branch.children.insert(at.saturating_add(1), right);
                }
                branch.weight = shift.applied(branch.weight);
                Wrote {
                    added,
                    shift,
                    split: branch.split(),
                }
            }
        }
    }

    fn prune(&mut self, key: &[u8], prune: impl FnOnce(&mut V) -> Keep) -> Option<Pruned> {
        match self {
            Self::Leaf(leaf) => {
                let at = leaf.find(key).ok()?;
                let pruned = pruned(Arc::make_mut(leaf.values.get_mut(at)?), key, prune);
                if let Pruned::Dropped(_) = pruned {
                    drop(leaf.remove(at));
                }
                Some(pruned)
            }
            Self::Branch(branch) => {
                let at = branch.child_for(key);
                let pruned = Arc::make_mut(branch.children.get_mut(at)?).prune(key, prune)?;
                branch.pruned(at, pruned);
                Some(pruned)
            }
        }
    }

    /// As [`Node::prune`] if `due` holds for the value of `key`, down a
    /// path that no clone shares, so that nothing is copied: `prune` back,
    /// unused, where a clone shares a node on it or the value.
    fn prune_owned<F: FnOnce(&mut V) -> Keep>(
        node: &mut Arc<Self>,
        key: &[u8],
        due: &impl Fn(&V) -> bool,
        prune: F,
    ) -> Result<Option<Pruned>, F> {
        let Some(node) = Arc::get_mut(node) else {
            return Err(prune);
        };
        match node {
            Self::Leaf(leaf) => {
                let Some(at) = leaf.find(key).ok() else {
                    return Ok(None);
                };
                let Some(value) = leaf.values.get_mut(at) else {
                    return Ok(None);
                };
                if !due(value) {
                    return Ok(None);
                }
                let Some(value) = Arc::get_mut(value) else {
                    return Err(prune);
                };
                let pruned = pruned(value, key, prune);
                if let Pruned::Dropped(_) = pruned {
                    drop(leaf.remove(at));
                }
                Ok(Some(pruned))
            }
            Self::Branch(branch) => {
                let at = branch.child_for(key);
                let Some(child) = branch.children.get_mut(at) else {
                    return Ok(None);
                };
                let pruned = Self::prune_owned(child, key, due, prune)?;
                if let Some(pruned) = pruned {
                    branch.pruned(at, pruned);
                }
                Ok(pruned)
            }
        }
    }

    fn remove(&mut self, key: &[u8]) -> Option<V> {
        match self {
            Self::Leaf(leaf) => {
                let at = leaf.find(key).ok()?;
                leaf.remove(at)
                    .map(|(_, value)| Arc::unwrap_or_clone(value))
            }
            Self::Branch(branch) => {
                let at = branch.child_for(key);
                let removed = Arc::make_mut(branch.children.get_mut(at)?).remove(key)?;
                // Merging children moves keys, but keeps what they weigh.
                branch.mend(at);
                branch.weight = branch.weight.minus(removed.weight(key));
                Some(removed)
            }
        }
    }

    /// Keeps what `keep` says to, and tells how many entries are left.
    fn retain(&mut self, keep: &mut impl FnMut(&[u8], &mut V) -> bool) -> usize {
        match self {
            Self::Leaf(leaf) => {
                leaf.retain(keep);
                leaf.len()
            }
            Self::Branch(branch) => {
                let mut left = 0_usize;
                for child in &mut branch.children {
                    left = left.saturating_add(Arc::make_mut(child).retain(keep));
                }
                branch.drop_empty();
                branch.reweigh();
                left
            }
        }
    }

    /// Its keys before `at`, and those at or after it: the nodes on the
    /// path to `at` are cut, the others shared. Each half keeps its depth,
    /// and leaves out the nodes the cut left empty.
    fn cut(node: Arc<Self>, at: &[u8]) -> (Arc<Self>, Arc<Self>) {
        match Arc::unwrap_or_clone(node) {
            Self::Leaf(mut leaf) => {
                let right = leaf.split_off(leaf.keys.count_while(|key| key < at));
                (Arc::new(Self::Leaf(leaf)), Arc::new(Self::Leaf(right)))
            }
            Self::Branch(branch) => {
                let at_child = branch.child_for(at);
                let Branch {
                    mut lows,
                    mut children,
                    ..
                } = branch;
                let mut after = children.split_off(at_child.min(children.len())).into_iter();
                let lows_after = lows.split_off(at_child.min(lows.len()));
                let Some(path) = after.next() else {
                    return (
                        Arc::new(Self::Branch(Branch::trimmed(lows, children))),
                        empty(),
                    );
                };
                let (left, right) = Self::cut(path, at);
                children.push(left);
                let after = std::iter::once(right).chain(after).collect();
                (
                    Arc::new(Self::Branch(Branch::trimmed(lows, children))),
                    Arc::new(Self::Branch(Branch::trimmed(lows_after, after))),
                )
            }
        }
    }

    /// Takes the entries or children of `right`, the node after it,
    /// whose lowest key is `low`.
    fn absorb(&mut self, low: &[u8], right: Self) {
        match (self, right) {
            (Self::Leaf(leaf), Self::Leaf(more)) => leaf.append(more),
            (Self::Branch(branch), Self::Branch(more)) => {
                branch.lows.push(low);
                branch.lows.append(&more.lows);
                branch.children.extend(more.children);
                branch.weight = branch.weight.plus(more.weight);
            }
            // Neighbours are at the same depth, so of the same kind.
            (Self::Leaf(_) | Self::Branch(_), _) => {}
        }
    }

    /// Moves the entries of `node` to the end of `into`, in key order.
    fn drain(node: Arc<Self>, into: &mut Vec<(Vec<u8>, V)>) {
        match Arc::unwrap_or_clone(node) {
            Self::Leaf(leaf) => {
                let keys = leaf.keys.iter().map(<[u8]>::to_vec);
                into.extend(keys.zip(leaf.values.into_iter().map(Arc::unwrap_or_clone)));
            }
            Self::Branch(branch) => {
                for child in branch.children {
                    Self::drain(child, into);
                }
            }
        }
    }
}

impl<V> Leaf<V> {
    /// A leaf that holds nothing.
    const fn new() -> Self {
        Self {
            keys: Packed::new(),
            values: Vec::new(),
        }
    }
}

impl<V: Clone> Leaf<V> {
    /// The leaf of `entries`, which are in key order, each key once.
    #[cfg(test)]
    fn of(entries: impl IntoIterator<Item = (Vec<u8>, V)>) -> Self {
        let mut leaf = Self::new();
        for (key, value) in entries {
            leaf.keys.push(&key);
            leaf.values.push(Arc::new(value));
        }
        leaf
    }

    /// How many entries it holds.
    const fn len(&self) -> usize {
        self.values.len()
    }

    /// Its entries, in key order.
    fn iter(&self) -> impl Iterator<Item = (&[u8], &V)> {
        self.keys
            .iter()
            .zip(self.values.iter().map(|value| &**value))
    }

    /// Where `key` is among its keys, or where it would go: a scan from
    /// the first, whose reads of the keys do not wait on each other as a
    /// binary search's do, through keys that lie in order in memory.
    fn find(&self, key: &[u8]) -> Result<usize, usize> {
        let at = self.keys.count_while(|kept| kept < key);
        match self.keys.get(at) {
            Some(kept) if kept == key => Ok(at),
            _ => Err(at),
        }
    }

    /// Takes the entry at `at` out.
    fn remove(&mut self, at: usize) -> Option<(Vec<u8>, Arc<V>)> {
        let _held = self.values.get(at)?;
        let value = self.values.remove(at);
        Some((self.keys.remove(at)?, value))
    }

    /// Splits off its entries from `at` on.
    fn split_off(&mut self, at: usize) -> Self {
        let at = at.min(self.len());
        Self {
            keys: self.keys.split_off(at),
            values: self.values.split_off(at),
        }
    }

    /// Takes the entries of `more`, whose keys all come after its own.
    fn append(&mut self, mut more: Self) {
        self.keys.append(&more.keys);
        self.values.append(&mut more.values);
    }

    /// Keeps the entries `keep` says to, which may change their values.
    fn retain(&mut self, keep: &mut impl FnMut(&[u8], &mut V) -> bool) {
        let values = mem::take(&mut self.values);
        let mut keys = Packed::new();
        for (key, mut value) in self.keys.iter().zip(values) {
            if keep(key, Arc::make_mut(&mut value)) {
                keys.push(key);
                self.values.push(value);
            }
        }
        self.keys = keys;
    }
}

impl<V: Clone + Default + Weigh> Leaf<V> {
    /// Changes the value of `key`, as [`CowMap::update`] does, and splits
    /// off its right half if it grew too large.
    fn update(&mut self, key: &[u8], change: impl FnOnce(&mut V)) -> Wrote<V> {
        let now = match self.find(key) {
            Ok(at) => {
                let mut shift = Shift {
                    was: Weight::ZERO,
                    now: Weight::ZERO,
                };
                if let Some(value) = self.values.get_mut(at).map(Arc::make_mut) {
                    shift.was = value.weight(key);
                    change(value);
                    shift.now = value.weight(key);
                }
                return Wrote {
                    added: Added::Nothing,
                    shift,
                    split: None,
                };
            }
            Err(at) => {
                let mut value = V::default();
                change(&mut value);
                let now = value.weight(key);
                self.keys.insert(at, key);
                self.values
                    .insert(at.min(self.values.len()), Arc::new(value));
                now
            }
        };
        let shift = Shift {
            was: Weight::ZERO,
            now,
        };
        if self.len() <= MOST {
            return Wrote {
                added: Added::Key,
                shift,
                split: None,
            };
        }
        // The right half.
        let right = self.split_off(self.len() >> 1);
        let low = right.keys.get(0).map(<[u8]>::to_vec);
        Wrote {
            added: Added::Key,
            shift,
            split: low.map(|low| (low, Arc::new(Node::Leaf(right)))),
        }
    }
}

impl<V> Branch<V> {
    /// The child whose keys `key` would be among.
    fn child_for(&self, key: &[u8]) -> usize {
        self.lows.count_while(|low| low <= key)
    }
}

impl<V: Clone + Weigh> Branch<V> {
    /// The branch of `children`, after the keys `lows`.
    fn new(lows: Packed, children: Vec<Arc<Node<V>>>) -> Self {
        let mut branch = Self {
            lows,
            children,
            weight: Weight::ZERO,
        };
        branch.reweigh();
        branch
    }

    /// The branch of `children`, after the keys `lows`, less the children
    /// that hold nothing.
    fn trimmed(lows: Packed, children: Vec<Arc<Node<V>>>) -> Self {
        let mut branch = Self {
            lows,
            children,
            weight: Weight::ZERO,
        };
        branch.drop_empty();
        branch.reweigh();
        branch
    }

    /// What its children wholly before `bound` weigh, and the child
    /// that holds the first key at or past it, if any.
    fn before(&self, bound: Bound<&[u8]>) -> (Weight, Option<&Node<V>>) {
        let at = match bound {
            Bound::Included(key) | Bound::Excluded(key) => self.child_for(key),
            Bound::Unbounded => 0,
        };
        let passed = self
            .children
            .iter()
            .take(at)
            .fold(Weight::ZERO, |sum, child| sum.plus(child.weight()));
        (passed, self.children.get(at).map(|child| &**child))
    }

    /// Sums again what its children weigh.
    fn reweigh(&mut self) {
        self.weight = self
            .children
            .iter()
            .fold(Weight::ZERO, |sum, child| sum.plus(child.weight()));
    }

    /// Takes in what pruning a key below child `at` did.
    fn pruned(&mut self, at: usize, pruned: Pruned) {
        match pruned {
            Pruned::Kept(shift) => self.weight = shift.applied(self.weight),
            Pruned::Dropped(was) => {
                // Merging children moves keys, but keeps what they weigh.
                self.mend(at);
                self.weight = self.weight.minus(was);
            }
        }
    }

    /// Splits off its right half if it has too many children.
    fn split(&mut self) -> Option<Split<V>> {
        if self.children.len() <= MOST {
            return None;
        }
        let half = self.children.len() >> 1;
        let children = self.children.split_off(half);
        // The low of the right half's first child goes up.
        let mut lows = self.lows.split_off(half.checked_sub(1)?);
        let low = lows.remove(0)?;
        let right = Self::new(lows, children);
        self.weight = self.weight.minus(right.weight);
        Some((low, Arc::new(Node::Branch(right))))
    }

    /// Merges child `at`, after a removal, with a neighbour, if it is
    /// left with too few and the two fit in one.
    fn mend(&mut self, at: usize) {
        let small = self
            .children
            .get(at)
            .is_some_and(|child| child.size() < FEWEST);
        if !small {
            return;
        }
        // Merge with the right neighbour, or the left one for the last.
        let left = if at.saturating_add(1) < self.children.len() {
            at
        } else {
            match at.checked_sub(1) {
                Some(left) => left,
                None => return,
            }
        };
        let right = left.saturating_add(1);
        let fits = match (self.children.get(left), self.children.get(right)) {
            (Some(one), Some(other)) => one.size().saturating_add(other.size()) <= MOST,
            _ => false,
        };
        if !fits {
            return;
        }
        let taken = self.children.remove(right);
        let Some(low) = self.lows.remove(left) else {
            return;
        };
        if let Some(into) = self.children.get_mut(left) {
            Arc::make_mut(into).absorb(&low, Arc::unwrap_or_clone(taken));
        }
    }

    /// Leaves out its children that hold nothing.
    fn drop_empty(&mut self) {
        let children = mem::take(&mut self.children);
        let all = mem::take(&mut self.lows);
        let mut lows = all.iter();
        for (index, child) in children.into_iter().enumerate() {
            // Every child but the first has a low.
            let low = if index == 0 { None } else { lows.next() };
            if child.size() == 0 {
                continue;
            }
            // The first child kept needs no low; the others keep theirs.
            if let (false, Some(low)) = (self.children.is_empty(), low) {
                self.lows.push(low);
            }
            self.children.push(child);
        }
    }
}

/// What `prune` does to `value`, the value of `key`.
fn pruned<V: Weigh>(value: &mut V, key: &[u8], prune: impl FnOnce(&mut V) -> Keep) -> Pruned {
    let was = value.weight(key);
    match prune(value) {
        Keep::Kept => Pruned::Kept(Shift {
            was,
            now: value.weight(key),
        }),
        Keep::Dropped => Pruned::Dropped(was),
    }
}

/// A node that holds nothing.
fn empty<V>() -> Arc<Node<V>> {
    Arc::new(Node::Leaf(Leaf::new()))
}

/// The first of `items` that `left` falls within, as their weights
/// add up, and what is left of `left` past the ones before it.
fn pick<T>(
    items: impl IntoIterator<Item = T>,
    weight: impl Fn(&T) -> u64,
    left: u64,
) -> Option<(T, u64)> {
    let mut left = left;
    for item in items {
        let heft = weight(&item);
        if left < heft {
            return Some((item, left));
        }
        left = left.saturating_sub(heft);
    }
    None
}

/// Whether `key` comes before `start`.
fn before(key: &[u8], start: Bound<&[u8]>) -> bool {
    match start {
        Bound::Included(start) => key < start,
        Bound::Excluded(start) => key <= start,
        Bound::Unbounded => false,
    }
}

/// The keys of a [`CowMap`] between two bounds.
pub(super) struct Range<'a, V> {
    /// The branches above the leaf it reads, each with the next child to
    /// read after it.
    stack: Vec<(&'a Branch<V>, usize)>,
    /// The leaf it reads, and where in it it is.
    leaf: Option<(&'a Leaf<V>, usize)>,
    end: Bound<Vec<u8>>,
}

impl<'a, V> Range<'a, V> {
    /// Goes down from `node` to the first key at or after `start`.
    fn seek(&mut self, from: &'a Node<V>, start: Bound<&[u8]>) {
        let mut next = Some(from);
        while let Some(node) = next {
            next = self.down(node, start);
        }
    }

    /// Takes a step down from `node` towards the first key at or after
    /// `start`: the child to go on to, or `None` at the leaf.
    fn down(&mut self, node: &'a Node<V>, start: Bound<&[u8]>) -> Option<&'a Node<V>> {
        match node {
            Node::Leaf(leaf) => {
                let at = leaf.keys.count_while(|key| before(key, start));
                self.leaf = Some((leaf, at));
                None
            }
            Node::Branch(branch) => {
                let at = match start {
                    Bound::Included(start) | Bound::Excluded(start) => branch.child_for(start),
                    Bound::Unbounded => 0,
                };
                self.stack.push((branch, at.saturating_add(1)));
                branch.children.get(at).map(|child| &**child)
            }
        }
    }

    /// The next child to read, from the lowest branch that has one left.
    fn next_child(&mut self) -> Option<&'a Node<V>> {
        loop {
            let (branch, next) = self.stack.last_mut()?;
            let branch: &'a Branch<V> = branch;
            if let Some(child) = branch.children.get(*next) {
                *next = next.saturating_add(1);
                return Some(child);
            }
            let _done = self.stack.pop();
        }
    }

    /// The next entry of the leaf it reads, if it has one left, and a
    /// step past it.
    fn step(&mut self) -> Option<(&'a [u8], &'a V)> {
        let (leaf, at) = self.leaf?;
        let key = leaf.keys.get(at)?;
        let value = leaf.values.get(at)?;
        self.leaf = Some((leaf, at.saturating_add(1)));
        Some((key, value))
    }

    /// Whether `key` is past its end.
    fn past(&self, key: &[u8]) -> bool {
        match &self.end {
            Bound::Included(end) => key.cmp(end) == Ordering::Greater,
            Bound::Excluded(end) => key >= end.as_slice(),
            Bound::Unbounded => false,
        }
    }
}

impl<'a, V> Iterator for Range<'a, V> {
    type Item = (&'a [u8], &'a V);

    fn next(&mut self) -> Option<Self::Item> {
        let (key, value) = loop {
            if let Some(entry) = self.step() {
                break entry;
            }
            let child = self.next_child()?;
            self.seek(child, Bound::Unbounded);
        };
        if self.past(key) {
            self.leaf = None;
            self.stack.clear();
            return None;
        }
        Some((key, value))
    }
}

impl<V> fmt::Debug for Range<'_, V> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Range")
            .field("end", &self.end)
            .finish_non_exhaustive()
    }
}

impl<V: fmt::Debug + Clone + Weigh> fmt::Debug for CowMap<V> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_map()
            .entries(self.range(Bound::Unbounded, Bound::Unbounded))
            .finish()
    }
}

impl<V: PartialEq + Clone + Weigh> PartialEq for CowMap<V> {
    fn eq(&self, other: &Self) -> bool {
        self.len == other.len
            && self
                .range(Bound::Unbounded, Bound::Unbounded)
                .eq(other.range(Bound::Unbounded, Bound::Unbounded))
    }
}

impl<V: Eq + Clone + Weigh> Eq for CowMap<V> {}

#[cfg(test)]
mod tests;
