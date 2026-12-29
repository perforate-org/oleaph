//! Walking the tree's entries in key order, or back.

use std::collections::VecDeque;
use std::ops::Bound;

use oleaph_codec::{Cursor, DecodeError, Order};
use oleaph_pages::PageId;

use crate::TreeError;
use crate::node::{Branch, DEPTH, Entry, Node, descend, find, load_branch};
use crate::space::Source;
use crate::tally::Tally;
use crate::value::Value;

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
    passed: Passed,
    state: State,
}

/// The entries a [`Range`] does not stop at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Passed {
    None,
    Dead,
}

impl Passed {
    /// Whether it stops at any of the entries of `tally`.
    const fn stops_at(self, tally: Tally) -> bool {
        match self {
            Self::None => true,
            Self::Dead => tally.live() > 0,
        }
    }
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
            passed: Passed::None,
            state: State::Start(first.map(<[u8]>::to_vec)),
        }
    }

    /// Goes down to the leaf where the walk starts, at `first`, and drops
    /// its entries ahead of that.
    fn start(&mut self, first: &Bound<Vec<u8>>) -> Result<(), TreeError> {
        let (Bound::Included(key) | Bound::Excluded(key)) = first else {
            return self.enter(self.space.top());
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

    /// Goes into the node on page `id`: the walk comes to its children, or
    /// its entries, next.
    fn enter(&mut self, id: PageId) -> Result<(), TreeError> {
        if !(0..=DEPTH).contains(&self.stack.len()) {
            return Err(TreeError::damaged(id)(DecodeError::Invalid));
        }
        match Node::load(self.space, id)? {
            Node::Leaf(entries) => self.entries = entries.into(),
            Node::Branch(branch) => {
                let cursor = Cursor::start(self.order, branch.children());
                self.stack.push((branch, cursor));
            }
        }
        Ok(())
    }

    /// The next of this leaf's entries that it stops at.
    fn next_of_leaf(&mut self) -> Option<Entry> {
        let Self {
            order,
            entries,
            passed,
            ..
        } = self;
        std::iter::from_fn(|| match order {
            Order::Ascending => entries.pop_front(),
            Order::Descending => entries.pop_back(),
        })
        .find(|entry| passed.stops_at(entry.tally()))
    }

    /// The next entry of those it comes to, from this leaf or the ones after
    /// it. A child with none of them below it is not read.
    fn entry(&mut self) -> Result<Option<Entry>, TreeError> {
        loop {
            if let Some(entry) = self.next_of_leaf() {
                return Ok(Some(entry));
            }
            let Some((branch, cursor)) = self.stack.last_mut() else {
                return Ok(None);
            };
            let next = cursor.next(branch.children());
            match next.and_then(|index| branch.child(index)) {
                Some(child) if self.passed.stops_at(child.tally()) => self.enter(child.id())?,
                Some(_) => {}
                None => {
                    let _done = self.stack.pop();
                }
            }
        }
    }

    /// Of the entries left, the live ones alone: those between them cost no
    /// more to pass than a way down the tree, however many lie together.
    pub fn live(self) -> Self {
        Self {
            passed: Passed::Dead,
            ..self
        }
    }

    /// The entries left, their values to be read as far as they are asked
    /// for.
    pub const fn values(self) -> Values<'t> {
        Values(self)
    }

    /// The next key and value, if any is left before the last bound. After
    /// an error, or the last, there is none.
    fn step(&mut self) -> Option<Result<(Vec<u8>, Value<'t>), TreeError>> {
        if self.state == State::Done {
            return None;
        }
        let step = self.go_on().transpose();
        if !matches!(step, Some(Ok(_))) {
            self.state = State::Done;
        }
        step
    }

    fn go_on(&mut self) -> Result<Option<(Vec<u8>, Value<'t>)>, TreeError> {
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
        Ok(Some((key, Value::new(space, entry.value().open()))))
    }
}

impl Iterator for Range<'_> {
    type Item = Result<(Vec<u8>, Vec<u8>), TreeError>;

    fn next(&mut self) -> Option<Self::Item> {
        let read = self
            .step()?
            .and_then(|(key, value)| Ok((key, value.into_bytes()?)));
        if read.is_err() {
            self.state = State::Done;
        }
        Some(read)
    }
}

/// The entries of a [`Range`], each a key and its value, of which no more
/// is read than is asked for: see [`Range::values`].
#[derive(Debug)]
#[must_use = "a range reads nothing until it is iterated"]
pub struct Values<'t>(Range<'t>);

impl<'t> Iterator for Values<'t> {
    type Item = Result<(Vec<u8>, Value<'t>), TreeError>;

    fn next(&mut self) -> Option<Self::Item> {
        self.0.step()
    }
}
