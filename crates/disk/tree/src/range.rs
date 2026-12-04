//! Walking the tree's entries in key order.

use std::collections::VecDeque;
use std::ops::Bound;

use oleaph_codec::DecodeError;
use oleaph_pages::PageId;

use crate::TreeError;
use crate::node::{Branch, DEPTH, Entry, Node, descend, find, load_branch};
use crate::space::Source;

/// The entries of a [`Tree`](crate::Tree) between two bounds, in key order; from
/// [`Tree::range`](crate::Tree::range).
///
/// Each item is a key and its value. After an error it ends.
#[derive(Debug)]
#[must_use = "a range reads nothing until it is iterated"]
pub struct Range<'t> {
    space: &'t dyn Source,
    /// The branches above the current leaf, each with the child to visit
    /// next.
    stack: Vec<(Branch, usize)>,
    /// The current leaf's entries not yielded yet.
    entries: VecDeque<Entry>,
    /// Where to stop.
    to: Bound<Vec<u8>>,
    state: State,
}

/// How far a [`Range`] got.
#[derive(Debug, Clone, PartialEq, Eq)]
enum State {
    /// It has not looked for its first entry yet, which is at or after
    /// this bound.
    Start(Bound<Vec<u8>>),
    Going,
    Done,
}

impl<'t> Range<'t> {
    pub(crate) fn new(space: &'t dyn Source, from: Bound<&[u8]>, to: Bound<&[u8]>) -> Self {
        Self {
            space,
            stack: Vec::new(),
            entries: VecDeque::new(),
            to: to.map(<[u8]>::to_vec),
            state: State::Start(from.map(<[u8]>::to_vec)),
        }
    }

    /// Goes down to the first leaf at or after `from`, and drops its
    /// entries before `from`.
    fn start(&mut self, from: &Bound<Vec<u8>>) -> Result<(), TreeError> {
        let (Bound::Included(key) | Bound::Excluded(key)) = from else {
            return self.leftmost(self.space.top());
        };
        let mut path = Vec::new();
        let (_, entries) = descend(self.space, key, &mut path)?;
        self.stack = path
            .into_iter()
            .map(|(id, slot)| Ok((load_branch(self.space, id)?, slot.saturating_add(1))))
            .collect::<Result<_, TreeError>>()?;
        let skip = match find(self.space, &entries, key)? {
            Ok(index) if matches!(from, Bound::Excluded(_)) => index.saturating_add(1),
            Ok(index) | Err(index) => index,
        };
        self.entries = entries.into_iter().skip(skip).collect();
        Ok(())
    }

    /// Goes down the first children from `id` to a leaf.
    fn leftmost(&mut self, mut id: PageId) -> Result<(), TreeError> {
        for _ in 0..=DEPTH {
            match Node::load(self.space, id)? {
                Node::Leaf(entries) => {
                    self.entries = entries.into();
                    return Ok(());
                }
                Node::Branch(branch) => {
                    let child = branch
                        .child(0)
                        .ok_or_else(|| TreeError::damaged(id)(DecodeError::Invalid))?;
                    self.stack.push((branch, 1));
                    id = child;
                }
            }
        }
        Err(TreeError::damaged(id)(DecodeError::Invalid))
    }

    /// The next entry, from this leaf or the ones after it.
    fn entry(&mut self) -> Result<Option<Entry>, TreeError> {
        loop {
            if let Some(entry) = self.entries.pop_front() {
                return Ok(Some(entry));
            }
            let Some((branch, next)) = self.stack.pop() else {
                return Ok(None);
            };
            if let Some(child) = branch.child(next) {
                self.stack.push((branch, next.saturating_add(1)));
                self.leftmost(child)?;
            }
        }
    }

    /// The next key and value, if any is left before the end bound.
    fn step(&mut self) -> Result<Option<Pair>, TreeError> {
        if let State::Start(from) = std::mem::replace(&mut self.state, State::Going) {
            self.start(&from)?;
        }
        let Some(entry) = self.entry()? else {
            return Ok(None);
        };
        let space = self.space;
        let key = entry.key().load(space)?.into_owned();
        let past = match &self.to {
            Bound::Included(to) => key > *to,
            Bound::Excluded(to) => key >= *to,
            Bound::Unbounded => false,
        };
        if past {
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
