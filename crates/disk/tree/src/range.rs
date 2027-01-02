//! Walking the tree's entries in key order, or back.

use std::ops::Bound;

use oleaph_codec::{Cursor, DecodeError, Order};
use oleaph_pages::PageId;

use crate::TreeError;
use crate::node::DEPTH;
use crate::space::Source;
use crate::tally::Tally;
use crate::value::Value;
use crate::view::{Branch, Leaf, View, down};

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
    stack: Vec<(Branch<'t>, Cursor)>,
    /// The current leaf, and the walk's place among its entries.
    leaf: Option<(Leaf<'t>, Cursor)>,
    /// Where to stop.
    last: Bound<Vec<u8>>,
    passed: Passed,
    ahead: Ahead,
    state: State,
}

/// The most pages of values a walk has read ahead at a time: 1 MiB.
const AHEAD: usize = 256;

/// How far ahead of a [`Range`] the values are read: twice as many the further
/// it goes, so that one that stops soon reads little in vain.
#[derive(Debug, Clone, Copy)]
struct Ahead {
    /// How many of the entries to come were foretold.
    left: usize,
    /// How many are the next time.
    span: usize,
}

impl Ahead {
    /// The walk comes to an entry: how many are to be foretold from there on, if
    /// any are.
    fn step(&mut self) -> Option<usize> {
        let span = (self.left == 0).then_some(self.span);
        if span.is_some() {
            self.left = self.span;
            self.span = self.span.saturating_mul(2).min(AHEAD);
        }
        self.left = self.left.saturating_sub(1);
        // One is read at once.
        span.filter(|span| *span > 1)
    }
}

/// The entries a [`Range`] does not stop at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Passed {
    None,
    Dead,
    /// Those that are not due.
    Kept,
}

impl Passed {
    /// Whether it stops at any of the entries of `tally`.
    const fn stops_at(self, tally: Tally) -> bool {
        match self {
            Self::None => true,
            Self::Dead => tally.live() > 0,
            Self::Kept => tally.due() > 0,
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
            leaf: None,
            last: last.map(<[u8]>::to_vec),
            passed: Passed::None,
            ahead: Ahead { left: 0, span: 1 },
            state: State::Start(first.map(<[u8]>::to_vec)),
        }
    }

    /// Goes down to the leaf where the walk starts, at `first`, and to its
    /// place there.
    fn start(&mut self, first: &Bound<Vec<u8>>) -> Result<(), TreeError> {
        let (Bound::Included(key) | Bound::Excluded(key)) = first else {
            return self.enter(self.space.top());
        };
        let (order, space) = (self.order, self.space);
        let stack = &mut self.stack;
        let leaf = down(space, key, |branch, slot| {
            stack.push((branch, Cursor::past(order, slot)));
        })?;
        // How many of its entries lie before the first the walk comes to,
        // or up to it when it walks back.
        let found = leaf.find(space, key)?;
        let before = match (found, first, order) {
            (Ok(index), Bound::Excluded(_), Order::Ascending)
            | (Ok(index), Bound::Included(_), Order::Descending) => index.saturating_add(1),
            (Ok(index) | Err(index), ..) => index,
        };
        self.leaf = Some((leaf, Cursor::at(order, before)));
        Ok(())
    }

    /// Goes into the node on page `id`: the walk comes to its children, or
    /// its entries, next.
    fn enter(&mut self, id: PageId) -> Result<(), TreeError> {
        if !(0..=DEPTH).contains(&self.stack.len()) {
            return Err(TreeError::damaged(id)(DecodeError::Invalid));
        }
        match View::read(self.space, id)? {
            View::Leaf(leaf) => {
                let cursor = Cursor::start(self.order, leaf.len());
                // What was foretold was of the leaf before.
                self.ahead.left = 0;
                self.leaf = Some((leaf, cursor));
            }
            View::Branch(branch) => {
                let cursor = Cursor::start(self.order, branch.children());
                self.stack.push((branch, cursor));
            }
        }
        Ok(())
    }

    /// Whether this leaf has another entry that the walk stops at, and its
    /// index.
    fn next_of_leaf(&mut self) -> Result<Option<usize>, TreeError> {
        let Some((leaf, cursor)) = &mut self.leaf else {
            return Ok(None);
        };
        while let Some(index) = cursor.next(leaf.len()) {
            let entry = leaf.entry(index)?;
            if entry.is_some_and(|entry| self.passed.stops_at(entry.tally())) {
                return Ok(Some(index));
            }
        }
        Ok(None)
    }

    /// Has the values from that of the entry at `index` on read ahead, as far as
    /// it is time to.
    fn foretell(&mut self, index: usize) -> Result<(), TreeError> {
        let Some((leaf, cursor)) = self.leaf.as_ref().filter(|(leaf, _)| leaf.spills()) else {
            return Ok(());
        };
        let Some(span) = self.ahead.step() else {
            return Ok(());
        };
        let mut cursor = *cursor;
        let mut pages = Vec::new();
        let rest = std::iter::from_fn(|| cursor.next(leaf.len()));
        for at in std::iter::once(index).chain(rest).take(span) {
            let entry = leaf.entry(at)?;
            let entry = entry.filter(|entry| self.passed.stops_at(entry.tally()));
            pages.extend(entry.into_iter().flat_map(|entry| entry.value().likely()));
        }
        pages.truncate(AHEAD);
        self.space.foretell(&pages);
        Ok(())
    }

    /// Goes to the next leaf with an entry that the walk stops at, unless
    /// this one has more: the index of the next there. A child with none of
    /// them below it is not read.
    fn advance(&mut self) -> Result<Option<usize>, TreeError> {
        loop {
            if let Some(index) = self.next_of_leaf()? {
                return Ok(Some(index));
            }
            let Some((branch, cursor)) = self.stack.last_mut() else {
                return Ok(None);
            };
            let next = cursor.next(branch.children());
            let child = next.map(|index| branch.child(index)).transpose()?.flatten();
            match child {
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

    /// Of the entries left, the due ones alone, at the same cost as [the live
    /// ones](Self::live).
    pub fn due(self) -> Self {
        Self {
            passed: Passed::Kept,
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
        let next = self.advance()?;
        if let Some(index) = next {
            self.foretell(index)?;
        }
        let leaf = self.leaf.as_ref().map(|(leaf, _)| leaf);
        let Some(entry) = next
            .zip(leaf)
            .map(|(index, leaf)| leaf.entry(index))
            .transpose()?
            .flatten()
        else {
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

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::collections::BTreeSet;
    use std::ops::Bound;

    use oleaph_codec::Order;
    use oleaph_pages::{Install, Page, PageId, Pages};

    use super::Range;
    use crate::space::{Held, Source};
    use crate::value::Value;
    use crate::view::lookup;
    use crate::{Tree, TreeError};

    /// A tree as its checkpoint holds it, and what was asked of its pages.
    #[derive(Debug)]
    struct Noting {
        held: Held,
        /// The pages foretold, each time some were.
        told: RefCell<Vec<Vec<PageId>>>,
        /// Those read.
        read: RefCell<BTreeSet<PageId>>,
        /// How many were read that had not been foretold.
        waits: Cell<usize>,
    }

    impl Noting {
        fn of(tree: Tree) -> Self {
            let mut pages = tree.into_pages().unwrap();
            let written = pages.freeze(Vec::new()).unwrap().write().unwrap();
            let listing = pages.installing(Install::Checkpoint(written)).unwrap();
            pages.adopt(listing).unwrap();
            Self {
                held: Held::open(pages.pinned()).unwrap().unwrap(),
                told: RefCell::default(),
                read: RefCell::default(),
                waits: Cell::default(),
            }
        }

        /// How many pages were foretold each time.
        fn told(&self) -> Vec<usize> {
            self.told.borrow().iter().map(Vec::len).collect()
        }

        /// How many were that were not read.
        fn vain(&self) -> usize {
            let (told, read) = (self.told.borrow(), self.read.borrow());
            told.iter()
                .flatten()
                .filter(|id| !read.contains(id))
                .count()
        }
    }

    impl Source for Noting {
        fn page(&self, id: PageId) -> Result<Page<'_>, TreeError> {
            if !self.told.borrow().iter().flatten().any(|told| *told == id) {
                self.waits.set(self.waits.get().saturating_add(1));
            }
            let _again = self.read.borrow_mut().insert(id);
            self.held.page(id)
        }

        fn foretell(&self, ids: &[PageId]) {
            self.told.borrow_mut().push(ids.to_vec());
        }

        fn top(&self) -> PageId {
            self.held.top()
        }
    }

    fn open(dir: &tempfile::TempDir) -> Tree {
        Tree::open(Pages::open(dir.path()).unwrap()).unwrap()
    }

    /// 600 keys, each with a value in an overflow page of its own.
    fn long_ones() -> Noting {
        let dir = tempfile::tempdir().unwrap();
        let mut tree = open(&dir);
        for key in 0..600_u32 {
            let _stored = tree.insert(&key.to_be_bytes(), &[7; 4_000]).unwrap();
        }
        Noting::of(tree)
    }

    fn walk(space: &Noting, order: Order) -> Range<'_> {
        Range::new(space, order, (Bound::Unbounded, Bound::Unbounded))
    }

    /// A walk of many waits for a few pages, and reads none in vain.
    #[test]
    fn a_walk_has_the_values_to_come_read_ahead() {
        for order in [Order::Ascending, Order::Descending] {
            let space = long_ones();
            assert_eq!(walk(&space, order).map(Result::unwrap).count(), 600);
            let waits = space.waits.get();
            assert!(waits < 30, "{waits} waits");
            assert!(space.told().len() < 30, "{:?}", space.told());
            assert_eq!(space.vain(), 0);
        }
    }

    #[test]
    fn a_walk_that_stops_soon_reads_little_in_vain() {
        let space = long_ones();
        let mut all = walk(&space, Order::Ascending);
        let mut told = |steps: usize| {
            assert!(all.by_ref().take(steps).all(|read| read.is_ok()));
            space.told()
        };
        assert_eq!(told(1), [0_usize; 0]);
        assert_eq!(told(1), [2]);
        assert_eq!(told(1), [2]);
        assert_eq!(told(1), [2, 4]);
        assert_eq!(told(4), [2, 4, 8]);
    }

    /// Short values lie with their keys.
    #[test]
    fn a_walk_of_short_values_foretells_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let mut tree = open(&dir);
        for key in 0..100_u32 {
            let _stored = tree.insert(&key.to_be_bytes(), &[7; 900]).unwrap();
        }
        let space = Noting::of(tree);
        assert_eq!(walk(&space, Order::Ascending).count(), 100);
        assert_eq!(space.told(), [0_usize; 0]);
    }

    fn value(space: &Noting) -> Value<'_> {
        Value::new(space, lookup(space, b"long").unwrap().unwrap())
    }

    #[test]
    fn a_long_value_is_read_ahead_as_far_as_it_is_asked_for() {
        let dir = tempfile::tempdir().unwrap();
        let mut tree = open(&dir);
        let _stored = tree.insert(b"long", &vec![7; 400_000]).unwrap();
        let space = Noting::of(tree);
        assert_eq!(value(&space).front(4_000).unwrap(), [7; 4_000]);
        assert_eq!(space.told(), [0_usize; 0]);
        assert_eq!(value(&space).front(20_000).unwrap(), vec![7; 20_000]);
        assert_eq!(space.told(), [5]);
        assert_eq!(value(&space).into_bytes().unwrap(), vec![7; 400_000]);
        assert_eq!(space.told(), [5, 32, 32, 32, 2]);
        assert_eq!(space.vain(), 0);
    }

    /// The pages of one that took the place of another lie in two places.
    #[test]
    fn a_value_whose_pages_lie_elsewhere_is_read_ahead_no_more() {
        let dir = tempfile::tempdir().unwrap();
        let mut tree = open(&dir);
        let _first = tree.insert(b"gone", &vec![1; 240_000]).unwrap();
        let _after = tree.insert(b"stays", &[2; 4_000]).unwrap();
        let _removed = tree.remove(b"gone").unwrap();
        let _stored = tree.insert(b"long", &vec![7; 280_000]).unwrap();
        let space = Noting::of(tree);
        assert_eq!(value(&space).into_bytes().unwrap(), vec![7; 280_000]);
        assert_eq!(space.told(), [32]);
        assert!(space.vain() > 0, "what it likely was");
    }
}
