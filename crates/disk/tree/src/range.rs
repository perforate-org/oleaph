//! Walking the tree's entries in key order, either way.

use std::collections::VecDeque;
use std::ops::Bound;

use oleaph_codec::{DecodeError, Way};
use oleaph_pages::PageId;

use crate::TreeError;
use crate::node::{Branch, DEPTH, Entry, Node, descend, find, load_branch};
use crate::space::Source;

/// The entries of a [`Tree`](crate::Tree) between two bounds, in key order; from
/// [`Tree::range`](crate::Tree::range), or the other way round, from
/// [`Tree::walk`](crate::Tree::walk).
///
/// Each item is a key and its value. After an error it ends.
#[derive(Debug)]
#[must_use = "a range reads nothing until it is iterated"]
pub struct Range<'t> {
    space: &'t dyn Source,
    way: Way,
    /// The branches above the current leaf, each with the child to visit
    /// next.
    stack: Vec<(Branch, Option<usize>)>,
    /// The current leaf's entries not yielded yet.
    entries: VecDeque<Entry>,
    /// Where to stop.
    end: Bound<Vec<u8>>,
    state: State,
}

/// How far a [`Range`] got.
#[derive(Debug, Clone, PartialEq, Eq)]
enum State {
    /// It has not looked for its first entry yet, which is the first
    /// from this bound on.
    Start(Bound<Vec<u8>>),
    Going,
    Done,
}

impl<'t> Range<'t> {
    /// Those of `space` from `from` up to `to`, or `way` down.
    pub(crate) fn new(
        space: &'t dyn Source,
        way: Way,
        from: Bound<&[u8]>,
        to: Bound<&[u8]>,
    ) -> Self {
        let (start, end) = way.ends(from, to);
        Self {
            space,
            way,
            stack: Vec::new(),
            entries: VecDeque::new(),
            end: end.map(<[u8]>::to_vec),
            state: State::Start(start.map(<[u8]>::to_vec)),
        }
    }

    /// Goes down to the leaf of `start`, and drops its entries that come
    /// before.
    fn start(&mut self, start: &Bound<Vec<u8>>) -> Result<(), TreeError> {
        let (Bound::Included(key) | Bound::Excluded(key)) = start else {
            return self.foremost(self.space.top());
        };
        let mut path = Vec::new();
        let (_, entries) = descend(self.space, key, &mut path)?;
        self.stack = path
            .into_iter()
            .map(|(id, slot)| Ok((load_branch(self.space, id)?, self.way.after(slot))))
            .collect::<Result<_, TreeError>>()?;
        // The entry of the key is on the side of those below it, unless
        // they are the ones to drop and it is not.
        let below = match (self.way, start) {
            (Way::Up, Bound::Excluded(_)) | (Way::Down, Bound::Included(_)) => 1,
            _ => 0,
        };
        let below = match find(self.space, &entries, key)? {
            Ok(index) => index.saturating_add(below),
            Err(index) => index,
        };
        let mut entries: VecDeque<_> = entries.into();
        let above = entries.split_off(below);
        self.entries = self.way.ends(above, entries).0;
        Ok(())
    }

    /// Goes down from `id` to a leaf, to the child each time that comes
    /// before the others.
    fn foremost(&mut self, mut id: PageId) -> Result<(), TreeError> {
        for _ in 0..=DEPTH {
            match Node::load(self.space, id)? {
                Node::Leaf(entries) => {
                    self.entries = entries.into();
                    return Ok(());
                }
                Node::Branch(branch) => {
                    let first = self.way.first(branch.children());
                    let child = first
                        .and_then(|first| branch.child(first))
                        .ok_or_else(|| TreeError::damaged(id)(DecodeError::Invalid))?;
                    let next = first.and_then(|first| self.way.after(first));
                    self.stack.push((branch, next));
                    id = child;
                }
            }
        }
        Err(TreeError::damaged(id)(DecodeError::Invalid))
    }

    /// The next entry, from this leaf or the ones after it.
    fn entry(&mut self) -> Result<Option<Entry>, TreeError> {
        loop {
            let entry = match self.way {
                Way::Up => self.entries.pop_front(),
                Way::Down => self.entries.pop_back(),
            };
            if entry.is_some() {
                return Ok(entry);
            }
            let Some((branch, next)) = self.stack.pop() else {
                return Ok(None);
            };
            if let Some(next) = next
                && let Some(child) = branch.child(next)
            {
                self.stack.push((branch, self.way.after(next)));
                self.foremost(child)?;
            }
        }
    }

    /// The next key and value, if any is left before the end bound.
    fn step(&mut self) -> Result<Option<Pair>, TreeError> {
        if let State::Start(start) = std::mem::replace(&mut self.state, State::Going) {
            self.start(&start)?;
        }
        let Some(entry) = self.entry()? else {
            return Ok(None);
        };
        let space = self.space;
        let key = entry.key().load(space)?.into_owned();
        if self.way.is_past(&key, self.end.as_ref().map(Vec::as_slice)) {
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
