//! The tree: finding, adding and removing keys.

use std::borrow::Cow;
use std::mem;
use std::ops::Bound;

use oleaph_codec::{DecodeError, Order};
use oleaph_pages::{PageId, Pages, PagesError};

use crate::node::{
    Added, Branch, Child, DEPTH, Entry, Fit, Keep, Kept, Node, Room, Step, find, leads, leaf_tally,
    load_branch, split_entries,
};
use crate::nodes::Nodes;
use crate::payload::{Cut, Payload};
use crate::space::{Checkpoints, Held, Space};
use crate::tally::{Count, Tally};
use crate::value::{Change, Value};
use crate::view::{lookup, reaching, tally_between};
use crate::{Range, TreeError};

/// What [`Tree::insert`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Stored {
    /// The key was not in the tree.
    Added,
    /// The key was there; its value is replaced.
    Replaced,
}

/// What [`Tree::remove`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Removed {
    /// The key and its value are gone.
    Removed,
    /// The key was not in the tree.
    Absent,
}

/// A tree as a checkpoint of its store holds it: see
/// [`Tree::checkpointed_tree`]. Its pages stay readable while it is held,
/// whatever the tree and its store do meanwhile.
#[derive(Debug, Clone)]
pub struct Checkpointed {
    space: Held,
}

impl Checkpointed {
    /// The owner's bytes of the checkpoint.
    #[must_use]
    pub fn meta(&self) -> &[u8] {
        self.space.meta()
    }

    /// How many entries it holds.
    #[must_use]
    pub const fn len(&self) -> u64 {
        self.space.tally().count()
    }

    /// How many entries it holds, and how many bytes their keys and
    /// values hold together.
    #[must_use]
    pub const fn tally(&self) -> Tally {
        self.space.tally()
    }

    /// Whether it holds no entry.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The value of `key`.
    ///
    /// # Errors
    ///
    /// When a page cannot be read or does not decode.
    pub fn get(&self, key: &[u8]) -> Result<Option<Vec<u8>>, TreeError> {
        self.value(key)?.map(Value::into_bytes).transpose()
    }

    /// The value of `key`, to read as far as it is asked for.
    ///
    /// # Errors
    ///
    /// When a page cannot be read or does not decode.
    pub fn value(&self, key: &[u8]) -> Result<Option<Value<'_>>, TreeError> {
        let found = lookup(&self.space, key)?;
        Ok(found.map(|chain| Value::new(&self.space, chain)))
    }

    /// The entries from `from` up to `to`, in key order.
    pub fn range(&self, from: Bound<&[u8]>, to: Bound<&[u8]>) -> Range<'_> {
        self.walk(Order::Ascending, from, to)
    }

    /// The entries from `from` up to `to`, in `order`.
    pub fn walk(&self, order: Order, from: Bound<&[u8]>, to: Bound<&[u8]>) -> Range<'_> {
        Range::new(&self.space, order, (from, to))
    }

    /// The key of the first entry at which the entries up to it, in key
    /// order and itself included, weigh at least `target`, as `weight`
    /// weighs their tally; `None` when all of them together weigh less.
    /// It reads one way down: `weight` must weigh two tallies together as
    /// the sum of their weights.
    ///
    /// # Errors
    ///
    /// When a page cannot be read or does not decode.
    pub fn reaching(
        &self,
        weight: impl Fn(Tally) -> u64,
        target: u64,
    ) -> Result<Option<Vec<u8>>, TreeError> {
        reaching(&self.space, weight, target)
    }
}

/// A B+tree of byte keys and values, kept in a page store.
///
/// Empty leaves go, and branches left with one child give way to it, but
/// nodes are not merged when they run low: a tree that shrank keeps some
/// half-empty pages.
///
/// The nodes it last changed stay decoded, so that changing it a key at a
/// time does not decode the same ones again for every key.
#[derive(Debug)]
pub struct Tree {
    space: Space,
    /// Boxed, so that a tree moves as cheaply as its pages do.
    nodes: Box<Nodes>,
}

impl Tree {
    /// The tree kept in `pages`: a new, empty one when the store is empty.
    ///
    /// # Errors
    ///
    /// When the store fails, or its first page is not a tree's.
    pub fn open(pages: Pages) -> Result<Self, TreeError> {
        Ok(Self {
            space: Space::open(pages, &Node::empty().encode(), leads)?,
            nodes: Box::default(),
        })
    }

    /// A copy that holds what this one holds now and goes on apart from it,
    /// in memory alone: it costs the same however large the tree is, and
    /// takes no checkpoint; see [`Pages::share`].
    #[must_use]
    pub fn share(&self) -> Self {
        Self {
            space: self.space.share(),
            nodes: Box::default(),
        }
    }

    /// Holds what `copy` does, a [copy](Self::share) of it taken since it
    /// last changed: what the copy went on to in memory is then the
    /// tree's own, to be checkpointed. A copy as the tree was comes back;
    /// see [`Pages::take_over`].
    ///
    /// # Errors
    ///
    /// [`PagesError::Stale`](oleaph_pages::PagesError::Stale) when a
    /// checkpoint was frozen, installed or merged since: it then stays as it
    /// is.
    pub fn take_over(&mut self, copy: Self) -> Result<Self, TreeError> {
        Ok(Self {
            space: self.space.take_over(copy.space)?,
            nodes: mem::take(&mut self.nodes),
        })
    }

    /// How many bytes of pages read from the store's files it keeps in
    /// memory, to read them again: see [`Pages::cached`].
    #[must_use]
    pub fn cached(&self) -> u64 {
        self.space.cached()
    }

    /// Keeps no more than `most` bytes of such pages from now on, and no
    /// node decoded until it changes again.
    pub fn cache_at_most(&mut self, most: u64) {
        self.space.cache_at_most(most);
        *self.nodes = Nodes::default();
    }

    /// The store the tree is kept in, its head written, to checkpoint
    /// it.
    ///
    /// # Errors
    ///
    /// When the head cannot be written.
    pub fn into_pages(self) -> Result<Pages, PagesError> {
        self.space.into_pages()
    }

    /// The checkpoints of the store the tree is kept in, taken while the
    /// tree goes on.
    pub const fn checkpoints(&mut self) -> Checkpoints<'_> {
        self.space.checkpoints()
    }

    /// The owner's bytes of the store's newest checkpoint, as of which
    /// the tree opened: `None` when it has none.
    #[must_use]
    pub fn checkpointed(&self) -> Option<&[u8]> {
        self.space.checkpointed()
    }

    /// How many keys the tree holds.
    #[must_use]
    pub const fn len(&self) -> u64 {
        self.space.tally().count()
    }

    /// How many entries it holds, and how many bytes their keys and
    /// values hold together.
    #[must_use]
    pub const fn tally(&self) -> Tally {
        self.space.tally()
    }

    /// Whether the tree holds no keys.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The tree as the store's newest checkpoint holds it, to read as it
    /// is while this one goes on changing: `None` before the first
    /// checkpoint.
    ///
    /// # Errors
    ///
    /// When the checkpoint's head page cannot be read or does not decode.
    pub fn checkpointed_tree(&self) -> Result<Option<Checkpointed>, TreeError> {
        Ok(self.space.held()?.map(|space| Checkpointed { space }))
    }

    /// The entries from `from` up to `to`, in key order.
    pub fn range(&self, from: Bound<&[u8]>, to: Bound<&[u8]>) -> Range<'_> {
        self.walk(Order::Ascending, from, to)
    }

    /// The entries from `from` up to `to`, in `order`.
    pub fn walk(&self, order: Order, from: Bound<&[u8]>, to: Bound<&[u8]>) -> Range<'_> {
        Range::new(&self.space, order, (from, to))
    }

    /// The key of the first entry at which the entries up to it, in key
    /// order and itself included, weigh at least `target`, as `weight`
    /// weighs their tally; `None` when all of them together weigh less.
    /// It reads one way down: `weight` must weigh two tallies together as
    /// the sum of their weights.
    ///
    /// # Errors
    ///
    /// When a page cannot be read or does not decode.
    pub fn reaching(
        &self,
        weight: impl Fn(Tally) -> u64,
        target: u64,
    ) -> Result<Option<Vec<u8>>, TreeError> {
        reaching(&self.space, weight, target)
    }

    /// The tally of the entries from `from` up to `to`: nothing's when
    /// there is none between them. It reads two ways down at most.
    ///
    /// # Errors
    ///
    /// When a page cannot be read or does not decode.
    pub fn tally_between(&self, from: Bound<&[u8]>, to: Bound<&[u8]>) -> Result<Tally, TreeError> {
        tally_between(&self.space, self.tally(), (from, to))
    }

    /// The value of `key`.
    ///
    /// # Errors
    ///
    /// When the store fails or a page does not decode.
    pub fn get(&self, key: &[u8]) -> Result<Option<Vec<u8>>, TreeError> {
        self.value(key)?.map(Value::into_bytes).transpose()
    }

    /// The value of `key`, to read as far as it is asked for.
    ///
    /// # Errors
    ///
    /// When the store fails or a page does not decode.
    pub fn value(&self, key: &[u8]) -> Result<Option<Value<'_>>, TreeError> {
        let found = lookup(&self.space, key)?;
        Ok(found.map(|chain| Value::new(&self.space, chain)))
    }

    /// Sets `key` to `value`, a live entry.
    ///
    /// # Errors
    ///
    /// When the store fails, a page does not decode, or `key` or `value`
    /// is longer than `u32::MAX` bytes.
    pub fn insert(&mut self, key: &[u8], value: &[u8]) -> Result<Stored, TreeError> {
        self.update(key, |_| Ok::<_, TreeError>(Change::whole(value.to_vec())))
    }

    /// Sets `key` to what `change` makes of its value, `None` when it has
    /// none: one way down the tree to read and write it. When `change`
    /// fails, the tree stays as it was.
    ///
    /// # Errors
    ///
    /// As [`Tree::insert`], or what `change` fails with.
    pub fn update<E: From<TreeError>>(
        &mut self,
        key: &[u8],
        change: impl FnOnce(Option<&mut Value<'_>>) -> Result<Change, E>,
    ) -> Result<Stored, E> {
        let mut path = Vec::new();
        let (leaf, mut entries) = self.descend(key, &mut path)?;
        match find(&self.space, &entries, key)? {
            Ok(index) => {
                let entry = entries
                    .get_mut(index)
                    .ok_or_else(|| TreeError::damaged(leaf)(DecodeError::Invalid))?;
                let mut value = Value::new(&self.space, entry.value().open());
                let (front, standing) = change(Some(&mut value))?.into_parts();
                let (stored, gone) = entry.value().splice(&mut self.space, front, Cut::Value)?;
                let was = entry.tally();
                entry.replace(stored, standing);
                let now = entry.tally();
                self.recount(&path, Count::Replaced { was, now })?;
                for page in gone {
                    self.space.release(page)?;
                }
                // A longer value may not fit where the old one did.
                self.place_leaf(leaf, entries, Added::Among, path)?;
                Ok(Stored::Replaced)
            }
            Err(index) => {
                let entry = self.entry(key, change(None)?)?;
                self.recount(&path, Count::Added(entry.tally()))?;
                let added = if index >= entries.len() {
                    Added::Last
                } else {
                    Added::Among
                };
                entries.insert(index.min(entries.len()), entry);
                self.place_leaf(leaf, entries, added, path)?;
                Ok(Stored::Added)
            }
        }
    }

    /// Sets each key of `run` to what its change makes of its value, or of
    /// none. The keys may come in any order, but where they come in their
    /// own, and the tree holds none between them, those of a leaf are written
    /// at once.
    ///
    /// # Errors
    ///
    /// As [`Tree::insert`], or what `run` fails with: the keys before are
    /// set.
    pub fn update_all<E: From<TreeError>>(
        &mut self,
        run: impl IntoIterator<Item = Result<(Vec<u8>, Change), E>>,
    ) -> Result<(), E> {
        let mut run = run.into_iter();
        let mut next = run.next().transpose()?;
        while let Some(first) = next {
            next = self.fill(first, &mut run)?;
        }
        Ok(())
    }

    /// Sets the key of `first`, and those after it in `run` that belong in
    /// the same gap between two keys of the same leaf, until that is full.
    /// Hands back the first that is left.
    fn fill<E: From<TreeError>>(
        &mut self,
        (key, change): (Vec<u8>, Change),
        run: &mut impl Iterator<Item = Result<(Vec<u8>, Change), E>>,
    ) -> Result<Option<(Vec<u8>, Change)>, E> {
        let mut path = Vec::new();
        let (leaf, mut entries) = self.descend(&key, &mut path)?;
        let Err(index) = find(&self.space, &entries, &key)? else {
            self.nodes.keep(leaf, Node::Leaf(entries));
            let _replaced = self.update(&key, |_| Ok::<_, E>(change))?;
            return run.next().transpose();
        };
        let above = entries.split_off(index.min(entries.len()));
        let end = match above.first() {
            Some(entry) => Some(entry.key().load(&self.space)?.into_owned()),
            None => self.end(&path)?,
        };
        let mut room = Room::beside([&entries, &above]);
        let mut came = Tally::ZERO;
        let (mut last, mut change) = (key, change);
        let left = loop {
            let entry = self.entry(&last, change)?;
            came = came.plus(entry.tally());
            let fits = room.take(&entry);
            entries.push(entry);
            match run.next() {
                Some(Ok((after, next)))
                    if fits == Fit::Stored
                        && after > last
                        && end.as_ref().is_none_or(|end| after < *end) =>
                {
                    (last, change) = (after, next);
                }
                left => break left,
            }
        };
        let added = if above.is_empty() {
            Added::Last
        } else {
            Added::Among
        };
        entries.extend(above);
        self.recount(&path, Count::Added(came))?;
        self.place_leaf(leaf, entries, added, path)?;
        left.transpose()
    }

    /// The entry that sets `key`, which had no value, to what `change` makes.
    fn entry(&mut self, key: &[u8], change: Change) -> Result<Entry, TreeError> {
        let ((_, value), standing) = change.into_parts();
        let stored = Payload::store(&mut self.space, &value, Cut::Value)?;
        let key = Payload::store(&mut self.space, key, Cut::Key)?;
        Ok(Entry::new(key, stored, standing))
    }

    /// The key that every key of the leaf that `path` leads to is below, if
    /// it is not the last leaf.
    fn end(&mut self, path: &[Step]) -> Result<Option<Vec<u8>>, TreeError> {
        for &(id, slot) in path.iter().rev() {
            let branch = self.branch(id)?;
            let end = branch.end(slot);
            let end = end.map(|key| key.load(&self.space).map(Cow::into_owned));
            self.nodes.keep(id, Node::Branch(branch));
            if let Some(end) = end {
                return end.map(Some);
            }
        }
        Ok(None)
    }

    /// Removes `key` and its value.
    ///
    /// # Errors
    ///
    /// When the store fails or a page does not decode.
    pub fn remove(&mut self, key: &[u8]) -> Result<Removed, TreeError> {
        let mut path = Vec::new();
        let (leaf, mut entries) = self.descend(key, &mut path)?;
        let Ok(index) = find(&self.space, &entries, key)? else {
            return Ok(Removed::Absent);
        };
        if index >= entries.len() {
            return Ok(Removed::Absent);
        }
        let old = entries.remove(index);
        self.recount(&path, Count::Removed(old.tally()))?;
        let (old_key, old_value) = old.into_parts();
        old_key.release(&mut self.space)?;
        old_value.release(&mut self.space)?;
        match path.pop() {
            Some((parent, slot)) if entries.is_empty() => {
                let mut branch = self.branch(parent)?;
                self.free(leaf)?;
                if let Some(gone) = branch.remove_child(slot) {
                    gone.release(&mut self.space)?;
                }
                self.place_parent(parent, branch, path.pop())?;
            }
            _ => self.put(leaf, Node::Leaf(entries))?,
        }
        Ok(Removed::Removed)
    }

    /// Moves every entry at or after `at` into a tree in `into`'s store,
    /// and hands that tree back, without copying them: the store is forked
    /// as [`Pages::fork`] says, and each tree then lets go of the other's
    /// half. Letting go reads and writes the nodes on the way down to
    /// `at`, a few pages; the pages of the half let go of are used again
    /// as the tree grows. `into` is a tree in a store never checkpointed:
    /// what it holds is dropped.
    ///
    /// # Errors
    ///
    /// When the store fails, a page does not decode, or `into`'s store
    /// was checkpointed.
    pub fn split_off(&mut self, at: &[u8], into: Self) -> Result<Self, TreeError> {
        let mut right = Self {
            space: self.space.fork(into.into_pages()?)?,
            nodes: Box::default(),
        };
        self.cut(at, Keep::Below)?;
        right.cut(at, Keep::From)?;
        Ok(right)
    }

    /// Lets go of the entries on the side of `at` that `keep` does not
    /// keep.
    fn cut(&mut self, at: &[u8], keep: Keep) -> Result<(), TreeError> {
        let mut path = Vec::new();
        let (leaf, mut entries) = self.descend(at, &mut path)?;
        let index = find(&self.space, &entries, at)?.unwrap_or_else(|index| index);
        let high = entries.split_off(index.min(entries.len()));
        let (kept, gone) = match keep {
            Keep::Below => (entries, high),
            Keep::From => (high, entries),
        };
        for entry in gone {
            let (key, value) = entry.into_parts();
            key.release(&mut self.space)?;
            value.release(&mut self.space)?;
        }
        let mut cut = if kept.is_empty() {
            self.free(leaf)?;
            None
        } else {
            let tally = leaf_tally(&kept);
            self.put(leaf, Node::Leaf(kept))?;
            Some(Child::new(leaf, tally))
        };
        while let Some((id, slot)) = path.pop() {
            let branch = self.branch(id)?;
            let (left, dropped, keys) = branch.cut(slot, cut, keep);
            for child in dropped {
                self.space.drop_whole(child)?;
            }
            for key in keys {
                key.release(&mut self.space)?;
            }
            cut = match left {
                Kept::Nothing => {
                    self.free(id)?;
                    None
                }
                Kept::Only(child) => {
                    self.free(id)?;
                    Some(child)
                }
                Kept::Branch(left_branch) => {
                    let tally = left_branch.tally();
                    self.put(id, Node::Branch(left_branch))?;
                    Some(Child::new(id, tally))
                }
            };
        }
        let (root, tally) = if let Some(child) = cut {
            (child.id(), child.tally())
        } else {
            let root = self.space.allocate()?;
            self.put(root, Node::empty())?;
            (root, Tally::ZERO)
        };
        self.space.set_root(root);
        self.space.set_tally(tally);
        // The nodes let go of may be kept, and their pages used again.
        *self.nodes = Nodes::default();
        Ok(())
    }

    /// Counts `change` in the head and in each branch on `path`, the
    /// way down to the entry it changed.
    fn recount(&mut self, path: &[Step], change: Count) -> Result<(), TreeError> {
        self.space.recount(change);
        // Only the child's tally changes on each branch: those bytes are
        // written in place, and the branch kept as it is now.
        for &(id, slot) in path {
            let mut branch = self.branch(id)?;
            let (at, tally) = branch.recount(slot, change);
            self.nodes.keep(id, Node::Branch(branch));
            self.space.patch(id, at, &tally)?;
        }
        Ok(())
    }

    /// The leaf where `key` belongs, taken out of the nodes kept to be
    /// changed, with the branches on the way down to it, the root first.
    fn descend(
        &mut self,
        key: &[u8],
        path: &mut Vec<Step>,
    ) -> Result<(PageId, Vec<Entry>), TreeError> {
        let mut id = self.space.root();
        for _ in 0..=DEPTH {
            let node = match self.nodes.take(id) {
                Some(node) => node,
                None => Node::load(&self.space, id)?,
            };
            let branch = match node {
                Node::Leaf(entries) => return Ok((id, entries)),
                Node::Branch(branch) => branch,
            };
            let slot = branch.slot(&self.space, key);
            let child = slot
                .as_ref()
                .ok()
                .and_then(|&slot| branch.child(slot))
                .map(Child::id);
            self.nodes.keep(id, Node::Branch(branch));
            path.push((id, slot?));
            id = child.ok_or_else(|| TreeError::damaged(id)(DecodeError::Invalid))?;
        }
        Err(TreeError::damaged(id)(DecodeError::Invalid))
    }

    /// The branch on page `id`, taken out of the nodes kept to be changed.
    fn branch(&mut self, id: PageId) -> Result<Branch, TreeError> {
        match self.nodes.take(id) {
            Some(Node::Branch(branch)) => Ok(branch),
            Some(leaf @ Node::Leaf(_)) => {
                self.nodes.keep(id, leaf);
                Err(TreeError::damaged(id)(DecodeError::Invalid))
            }
            None => load_branch(&self.space, id),
        }
    }

    /// Writes `node` to page `id`, the caller having made sure it fits,
    /// and keeps it.
    fn put(&mut self, id: PageId, node: Node) -> Result<(), TreeError> {
        node.store(&mut self.space, id)?;
        self.nodes.keep(id, node);
        Ok(())
    }

    /// Writes `node` to page `id` and keeps it when it fits a page; hands
    /// it back when it does not.
    fn put_if_fits(&mut self, id: PageId, node: Node) -> Result<Option<Node>, TreeError> {
        if node.store_if_fits(&mut self.space, id)? == Fit::Overfull {
            return Ok(Some(node));
        }
        self.nodes.keep(id, node);
        Ok(None)
    }

    /// Gives page `id`, which held a node, back.
    fn free(&mut self, id: PageId) -> Result<(), TreeError> {
        self.nodes.forget(id);
        self.space.release(id)
    }

    /// Writes leaf `id`, split in two when it does not fit, as the entry
    /// `added` last went in, and the branches above it that the split
    /// changes.
    fn place_leaf(
        &mut self,
        id: PageId,
        entries: Vec<Entry>,
        added: Added,
        mut path: Vec<Step>,
    ) -> Result<(), TreeError> {
        let Some(Node::Leaf(full)) = self.put_if_fits(id, Node::Leaf(entries))? else {
            return Ok(());
        };
        let (left, right) = split_entries(full, added);
        let separator = self.separator(&left, &right)?;
        let right_id = self.space.allocate()?;
        let (left_tally, right_tally) = (leaf_tally(&left), leaf_tally(&right));
        self.put(id, Node::Leaf(left))?;
        self.put(right_id, Node::Leaf(right))?;
        self.raise(
            Child::new(id, left_tally),
            separator,
            Child::new(right_id, right_tally),
            &mut path,
        )
    }

    /// The shortest key above every key of `left` and at or below the
    /// first of `right`.
    fn separator(&mut self, left: &[Entry], right: &[Entry]) -> Result<Payload, TreeError> {
        let below = match left.last() {
            Some(entry) => entry.key().load(&self.space)?.into_owned(),
            None => Vec::new(),
        };
        let first = match right.first() {
            Some(entry) => entry.key().load(&self.space)?.into_owned(),
            None => Vec::new(),
        };
        let shared = below.iter().zip(&first).take_while(|(a, b)| a == b).count();
        let short = first.get(..shared.saturating_add(1)).unwrap_or(&first);
        Payload::store(&mut self.space, short, Cut::Key)
    }

    /// Adds `right`, split off `left` at `key`, to the branch above, and
    /// splits that in turn when it does not fit.
    fn raise(
        &mut self,
        mut left: Child,
        mut key: Payload,
        mut right: Child,
        path: &mut Vec<Step>,
    ) -> Result<(), TreeError> {
        loop {
            let Some((id, slot)) = path.pop() else {
                let root = self.space.allocate()?;
                self.put(root, Node::Branch(Branch::root(left, key, right)))?;
                self.space.set_root(root);
                return Ok(());
            };
            let mut branch = self.branch(id)?;
            branch.split_child(slot, left.tally(), key, right);
            let Some(Node::Branch(full)) = self.put_if_fits(id, Node::Branch(branch))? else {
                return Ok(());
            };
            let (low, up, high) = full
                .split()
                .ok_or_else(|| TreeError::damaged(id)(DecodeError::Invalid))?;
            let high_id = self.space.allocate()?;
            let (low_tally, high_tally) = (low.tally(), high.tally());
            self.put(id, Node::Branch(low))?;
            self.put(high_id, Node::Branch(high))?;
            (left, key, right) = (
                Child::new(id, low_tally),
                up,
                Child::new(high_id, high_tally),
            );
        }
    }

    /// Writes branch `id`, which lost a child; when one child is all it
    /// has left, that child takes its place.
    fn place_parent(
        &mut self,
        id: PageId,
        branch: Branch,
        above: Option<Step>,
    ) -> Result<(), TreeError> {
        let Some(only) = branch.only() else {
            return self.put(id, Node::Branch(branch));
        };
        self.free(id)?;
        let Some((above_id, slot)) = above else {
            self.space.set_root(only);
            return Ok(());
        };
        let mut above_branch = self.branch(above_id)?;
        above_branch.set_child(slot, only);
        self.put(above_id, Node::Branch(above_branch))
    }
}

#[cfg(test)]
mod tests {
    use std::ops::Bound;

    use oleaph_codec::Order;
    use oleaph_pages::Pages;

    use super::Tree;
    use crate::TreeError;
    use crate::node::{Branch, Child, Node};
    use crate::payload::{Cut, Payload};
    use crate::tally::{Life, Tally, Upkeep};
    use crate::value::{Change, Value};

    /// Keys that share a long start, so that the separators above them are
    /// long and the branches split too.
    fn keys(count: u32) -> Vec<Vec<u8>> {
        (0..count)
            .map(|n| [vec![9; 300], n.to_be_bytes().to_vec()].concat())
            .collect()
    }

    #[test]
    fn a_branch_that_leads_back_to_itself_is_damaged() {
        let dir = tempfile::tempdir().unwrap();
        let mut tree = Tree::open(Pages::open(dir.path()).unwrap()).unwrap();
        let root = tree.space.root();
        let key = Payload::store(&mut tree.space, b"m", Cut::Key).unwrap();
        Node::Branch(Branch::root(
            Child::new(root, Tally::ZERO),
            key,
            Child::new(root, Tally::ZERO),
        ))
        .store(&mut tree.space, root)
        .unwrap();
        assert!(
            matches!(tree.get(b"a"), Err(TreeError::Damaged { .. })),
            "a lookup goes round"
        );
        let mut all = tree.range(Bound::Unbounded, Bound::Unbounded);
        assert!(
            matches!(all.next(), Some(Err(TreeError::Damaged { .. }))),
            "so does a range"
        );
        assert!(all.next().is_none(), "which ends after its error");
    }

    /// However many entries that are neither live nor due lie together, a walk
    /// of those that are passes them without a read of the pages that hold
    /// them.
    #[test]
    fn pages_without_an_entry_to_stop_at_are_not_read() {
        let dir = tempfile::tempdir().unwrap();
        let mut tree = Tree::open(Pages::open(dir.path()).unwrap()).unwrap();
        let keys = keys(400);
        for key in &keys {
            let _stored = tree.insert(key, &[1; 800]).unwrap();
        }
        let (first, last) = (&keys[0], &keys[399]);
        for key in [first, last] {
            let due = |_: Option<&mut Value<'_>>| {
                Ok::<_, TreeError>(Change::whole(vec![1; 800]).needing(Upkeep::Due))
            };
            let _stored = tree.update(key, due).unwrap();
        }
        for key in &keys[1..399] {
            let dead = |_: Option<&mut Value<'_>>| {
                Ok::<_, TreeError>(Change::whole(vec![1; 800]).being(Life::Dead))
            };
            let _stored = tree.update(key, dead).unwrap();
        }
        let middle = tree.descend(&keys[200], &mut Vec::new());
        let (page, _) = middle.unwrap();
        tree.space.overwrite(page, &[0xff]).unwrap();
        for (order, ends) in [
            (Order::Ascending, [first, last]),
            (Order::Descending, [last, first]),
        ] {
            let walk = || tree.walk(order, Bound::Unbounded, Bound::Unbounded);
            for sifted in [walk().live(), walk().due()] {
                let read: Result<Vec<_>, _> = sifted.map(|read| read.map(|(key, _)| key)).collect();
                assert!(read.is_ok_and(|read| read.iter().eq(ends)), "{order:?}");
            }
            assert!(walk().any(|read| read.is_err()), "it is one of theirs");
        }
    }

    #[test]
    fn a_tree_emptied_is_a_lone_leaf_again() {
        let dir = tempfile::tempdir().unwrap();
        let mut tree = Tree::open(Pages::open(dir.path()).unwrap()).unwrap();
        let keys = keys(400);
        for key in &keys {
            let _stored = tree.insert(key, &[1; 800]).unwrap();
        }
        assert!(
            matches!(
                Node::load(&tree.space, tree.space.root()).unwrap(),
                Node::Branch(_)
            ),
            "it grew branches"
        );
        for key in keys.iter().rev() {
            let _removed = tree.remove(key).unwrap();
        }
        assert_eq!(
            Node::load(&tree.space, tree.space.root()).unwrap(),
            Node::empty(),
            "the empty leaves and the branches above them are gone"
        );
    }
}
