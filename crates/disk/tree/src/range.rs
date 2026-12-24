//! Walking the tree's entries in key order, or back.

use std::collections::VecDeque;
use std::ops::Bound;

use oleaph_codec::{Cursor, DecodeError, Order};
use oleaph_pages::PageId;

use crate::TreeError;
use crate::node::{Branch, DEPTH, Entry, Node, descend, find, load_branch};
use crate::space::Source;

/// The entries of a [`Tree`](crate::Tree) between two bounds, in key order from
/// [`Tree::range`](crate::Tree::range), or either way from
/// [`Tree::walk`](crate::Tree::walk).
///
/// Each item is a key and its value. After an error it ends.
#[derive(Debug)]
#[must_use = "a range reads nothing until it is iterated"]
pub struct Range<'t> {
    space: &'t dyn Source,
    order: Order,
    /// The branches above the current leaf, each with the walk's place
    /// among its children.
    stack: Vec<(Branch, Cursor)>,
    /// The current leaf's entries not yielded yet.
    entries: VecDeque<Entry>,
    /// Where to stop.
    last: Bound<Vec<u8>>,
    state: State,
}

/// How far a [`Range`] got.
#[derive(Debug, Clone, PartialEq, Eq)]
enum State {
    /// It has not looked for its first entry yet, which is the first
    /// within this bound.
    Start(Bound<Vec<u8>>),
    Going,
    Done,
}

impl<'t> Range<'t> {
    /// The entries from `from` up to `to`, in `order`.
    pub(crate) fn new(
        space: &'t dyn Source,
        order: Order,
        (from, to): (Bound<&[u8]>, Bound<&[u8]>),
    ) -> Self {
        let (first, last) = order.ends(from, to);
        Self {
            space,
            order,
            stack: Vec::new(),
            entries: VecDeque::new(),
            last: last.map(<[u8]>::to_vec),
            state: State::Start(first.map(<[u8]>::to_vec)),
        }
    }

    /// Goes down to the leaf where the walk starts, at `first`, and drops
    /// its entries ahead of that.
    fn start(&mut self, first: &Bound<Vec<u8>>) -> Result<(), TreeError> {
        let (Bound::Included(key) | Bound::Excluded(key)) = first else {
            return self.outermost(self.space.top());
        };
        let mut path = Vec::new();
        let (_, entries) = descend(self.space, key, &mut path)?;
        self.stack = path
            .into_iter()
            .map(|(id, slot)| {
                let branch = load_branch(self.space, id)?;
                Ok((branch, Cursor::past(self.order, slot)))
            })
            .collect::<Result<_, TreeError>>()?;
        self.entries = entries.into();
        // How many of its entries lie before the first the walk comes to,
        // or up to it when it walks back.
        let found = find(self.space, self.entries.make_contiguous(), key)?;
        let before = match (found, first, self.order) {
            (Ok(index), Bound::Excluded(_), Order::Ascending)
            | (Ok(index), Bound::Included(_), Order::Descending) => index.saturating_add(1),
            (Ok(index) | Err(index), ..) => index,
        };
        let after = self.entries.split_off(before);
        if self.order == Order::Ascending {
            self.entries = after;
        }
        Ok(())
    }

    /// Goes down from `id` to a leaf, by the children the walk comes to
    /// first.
    fn outermost(&mut self, mut id: PageId) -> Result<(), TreeError> {
        for _ in 0..=DEPTH {
            match Node::load(self.space, id)? {
                Node::Leaf(entries) => {
                    self.entries = entries.into();
                    return Ok(());
                }
                Node::Branch(branch) => {
                    let mut cursor = Cursor::start(self.order, branch.children());
                    let child = cursor
                        .next(branch.children())
                        .and_then(|index| branch.child(index))
                        .ok_or_else(|| TreeError::damaged(id)(DecodeError::Invalid))?;
                    self.stack.push((branch, cursor));
                    id = child;
                }
            }
        }
        Err(TreeError::damaged(id)(DecodeError::Invalid))
    }

    /// The next entry, from this leaf or the ones the walk comes to next.
    fn entry(&mut self) -> Result<Option<Entry>, TreeError> {
        loop {
            let entry = match self.order {
                Order::Ascending => self.entries.pop_front(),
                Order::Descending => self.entries.pop_back(),
            };
            if entry.is_some() {
                return Ok(entry);
            }
            let Some((branch, cursor)) = self.stack.last_mut() else {
                return Ok(None);
            };
            let next = cursor.next(branch.children());
            if let Some(child) = next.and_then(|index| branch.child(index)) {
                self.outermost(child)?;
            } else {
                let _done = self.stack.pop();
            }
        }
    }

    /// The next key and value, if any is left before the last bound.
    fn step(&mut self) -> Result<Option<Pair>, TreeError> {
        if let State::Start(first) = std::mem::replace(&mut self.state, State::Going) {
            self.start(&first)?;
        }
        let Some(entry) = self.entry()? else {
            return Ok(None);
        };
        let space = self.space;
        let key = entry.key().load(space)?.into_owned();
        if self
            .order
            .is_past(&key, self.last.as_ref().map(Vec::as_slice))
        {
            return Ok(None);
        }
        Ok(Some((key, entry.value().load(space)?.into_owned())))
    }
}

/// A key and its value.
type Pair = (Vec<u8>, Vec<u8>);

impl Iterator for Range<'_> {
    type Item = Result<Pair, TreeError>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.state == State::Done {
            return None;
        }
        let step = self.step().transpose();
        if !matches!(step, Some(Ok(_))) {
            self.state = State::Done;
        }
        step
    }
}
