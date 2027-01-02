//! Nodes read in place: a page as it is, and where each of its cells
//! starts. Reading the tree goes through these, and copies no key or value
//! but those it hands out.

use std::borrow::Cow;
use std::cmp::Ordering;
use std::ops::Bound;

use oleaph_codec::{DecodeError, Reader};
use oleaph_pages::{Page, PageId};

use crate::TreeError;
use crate::node::{Child, DEPTH, child, first, header};
use crate::payload::{Chain, Cut, Held};
use crate::space::{Kind, Source};
use crate::tally::{Standing, Tally};

/// A node's page, and where on it each cell starts.
#[derive(Debug)]
struct Cells<'t> {
    id: PageId,
    page: Page<'t>,
    starts: Vec<u16>,
}

impl Cells<'_> {
    /// How many there are.
    const fn len(&self) -> usize {
        self.starts.len()
    }

    /// What `read` makes of the cell at `index`: `None` past the last.
    fn at<'c, T>(
        &'c self,
        index: usize,
        read: impl FnOnce(&mut Reader<'c>) -> Result<T, DecodeError>,
    ) -> Result<Option<T>, TreeError> {
        let Some(&start) = self.starts.get(index) else {
            return Ok(None);
        };
        let cell = self.page.get(usize::from(start)..).unwrap_or_default();
        read(&mut Reader::new(cell))
            .map(Some)
            .map_err(TreeError::damaged(self.id))
    }
}

/// An entry of a leaf, on its page.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Entry<'c> {
    standing: Standing,
    key: Held<'c>,
    value: Held<'c>,
}

impl<'c> Entry<'c> {
    fn read(reader: &mut Reader<'c>) -> Result<Self, DecodeError> {
        Ok(Self {
            standing: Standing::read(reader)?,
            key: Held::decode(reader, Cut::Key)?,
            value: Held::decode(reader, Cut::Value)?,
        })
    }

    pub(crate) const fn key(&self) -> Held<'c> {
        self.key
    }

    pub(crate) const fn value(&self) -> Held<'c> {
        self.value
    }

    /// The tally of the entry alone.
    pub(crate) fn tally(&self) -> Tally {
        Tally::one(
            self.key.len().saturating_add(self.value.len()),
            self.standing,
        )
    }
}

/// A leaf, read in place.
#[derive(Debug)]
pub(crate) struct Leaf<'t> {
    cells: Cells<'t>,
    /// How many of its values have overflow pages.
    spilled: usize,
}

impl Leaf<'_> {
    /// How many entries it has.
    pub(crate) const fn len(&self) -> usize {
        self.cells.len()
    }

    /// The entry at `index`, if it has as many.
    pub(crate) fn entry(&self, index: usize) -> Result<Option<Entry<'_>>, TreeError> {
        self.cells.at(index, Entry::read)
    }

    /// Whether any of its values has overflow pages.
    pub(crate) const fn spills(&self) -> bool {
        self.spilled > 0
    }

    /// Where `key` is among its entries, or where it would go.
    pub(crate) fn find(
        &self,
        space: &(impl Source + ?Sized),
        key: &[u8],
    ) -> Result<Result<usize, usize>, TreeError> {
        let order = |index| -> Result<_, TreeError> {
            let entry = self.entry(index)?;
            entry.map(|entry| entry.key().cmp(space, key)).transpose()
        };
        let index = first(self.len(), |index| {
            Ok(order(index)?.is_none_or(Ordering::is_ge))
        })?;
        let is_there = order(index)?.is_some_and(Ordering::is_eq);
        Ok(is_there.then_some(index).ok_or(index))
    }

    /// The tallies of its entries, the first ones first.
    fn tallies(&self) -> impl Iterator<Item = Result<Tally, TreeError>> {
        (0..self.len()).filter_map(|index| {
            let entry = self.entry(index).transpose()?;
            Some(entry.map(|entry| entry.tally()))
        })
    }
}

/// A branch, read in place.
#[derive(Debug)]
pub(crate) struct Branch<'t> {
    cells: Cells<'t>,
    last: Child,
}

impl Branch<'_> {
    /// How many children it has: one for each cell, and the last.
    pub(crate) const fn children(&self) -> usize {
        self.cells.len().saturating_add(1)
    }

    /// The child at `index`: a cell's, or the last one past them.
    pub(crate) fn child(&self, index: usize) -> Result<Option<Child>, TreeError> {
        let child = self.cells.at(index, Child::read)?;
        Ok(child.or_else(|| (index == self.cells.len()).then_some(self.last)))
    }

    /// Which child holds `key`: the first whose cell's key is above it, or
    /// the last. The child comes with its index.
    pub(crate) fn slot(
        &self,
        space: &(impl Source + ?Sized),
        key: &[u8],
    ) -> Result<(usize, Child), TreeError> {
        let slot = first(self.cells.len(), |index| {
            let above = self.cells.at(index, |reader| {
                let _child = Child::read(reader)?;
                Held::decode(reader, Cut::Key)
            })?;
            let order = above.map(|above| above.cmp(space, key)).transpose()?;
            Ok(order.is_none_or(Ordering::is_gt))
        })?;
        Ok((slot, self.child(slot)?.unwrap_or(self.last)))
    }

    /// Its children, the first ones first.
    fn iter(&self) -> impl Iterator<Item = Result<Child, TreeError>> {
        (0..self.children()).filter_map(|index| self.child(index).transpose())
    }
}

/// A node, read in place.
#[derive(Debug)]
pub(crate) enum View<'t> {
    Leaf(Leaf<'t>),
    Branch(Branch<'t>),
}

impl<'t> View<'t> {
    /// The node on page `id`.
    pub(crate) fn read(space: &'t (impl Source + ?Sized), id: PageId) -> Result<Self, TreeError> {
        Self::over(id, space.page(id)?).map_err(TreeError::damaged(id))
    }

    fn over(id: PageId, page: Page<'t>) -> Result<Self, DecodeError> {
        let mut reader = Reader::new(&page[..]);
        let (kind, count, link) = header(&mut reader)?;
        // Every cell is read once here, so that a damaged one is found
        // whichever of them the reader is after.
        let mut starts = Vec::with_capacity(usize::from(count));
        let mut starts_with = |left: usize| {
            let start = page.len().saturating_sub(left);
            starts.push(u16::try_from(start).map_err(|_| DecodeError::Invalid)?);
            Ok::<_, DecodeError>(())
        };
        match kind {
            Kind::Leaf => {
                let mut spilled = 0_usize;
                for _ in 0..count {
                    starts_with(reader.remaining())?;
                    let value = Entry::read(&mut reader)?.value();
                    spilled = spilled.saturating_add(usize::from(value.spills()));
                }
                let cells = Cells { id, page, starts };
                Ok(Self::Leaf(Leaf { cells, spilled }))
            }
            Kind::Branch => {
                let last = Child::new(child(link)?, Tally::read(&mut reader)?);
                for _ in 0..count {
                    starts_with(reader.remaining())?;
                    let _child = Child::read(&mut reader)?;
                    let _key = Held::decode(&mut reader, Cut::Key)?;
                }
                let cells = Cells { id, page, starts };
                Ok(Self::Branch(Branch { cells, last }))
            }
            Kind::Overflow | Kind::Free | Kind::Dropped => Err(DecodeError::Tag(kind.tag())),
        }
    }
}

/// The value of `key`.
pub(crate) fn lookup(
    space: &(impl Source + ?Sized),
    key: &[u8],
) -> Result<Option<Chain>, TreeError> {
    let leaf = down(space, key, |_, _| {})?;
    let Ok(index) = leaf.find(space, key)? else {
        return Ok(None);
    };
    Ok(leaf.entry(index)?.map(|entry| entry.value().open()))
}

/// The leaf where `key` belongs, telling `took` each branch on the way
/// down to it, the root first, and which of its children the way takes.
pub(crate) fn down<'t>(
    space: &'t (impl Source + ?Sized),
    key: &[u8],
    mut took: impl FnMut(Branch<'t>, usize),
) -> Result<Leaf<'t>, TreeError> {
    let mut id = space.top();
    for _ in 0..=DEPTH {
        match View::read(space, id)? {
            View::Leaf(leaf) => return Ok(leaf),
            View::Branch(branch) => {
                let (slot, child) = branch.slot(space, key)?;
                took(branch, slot);
                id = child.id();
            }
        }
    }
    Err(TreeError::damaged(id)(DecodeError::Invalid))
}

/// The key of the first entry at which the entries up to it, itself
/// included, weigh at least `target`, as `weight` weighs a tally; `None`
/// when all of them together weigh less. `weight` must weigh two tallies
/// together as their sum: it goes down one way, by the tallies of the
/// branches.
pub(crate) fn reaching(
    space: &(impl Source + ?Sized),
    weight: impl Fn(Tally) -> u64,
    target: u64,
) -> Result<Option<Vec<u8>>, TreeError> {
    let mut id = space.top();
    let mut before = 0_u64;
    for _ in 0..=DEPTH {
        let mut reaches = |tally| {
            let after = before.saturating_add(weight(tally));
            if after < target {
                before = after;
            }
            after >= target
        };
        match View::read(space, id)? {
            View::Branch(branch) => {
                let mut found = branch.iter();
                let found =
                    found.find(|child| child.as_ref().map_or(true, |child| reaches(child.tally())));
                let Some(child) = found.transpose()? else {
                    return Ok(None);
                };
                id = child.id();
            }
            View::Leaf(leaf) => {
                let mut tallies = leaf.tallies();
                let found = tallies.position(|tally| tally.map_or(true, &mut reaches));
                let entry = found.map(|index| leaf.entry(index)).transpose()?.flatten();
                let key = entry.map(|entry| entry.key().load(space).map(Cow::into_owned));
                return key.transpose();
            }
        }
    }
    Err(TreeError::damaged(id)(DecodeError::Invalid))
}

/// The tally of the entries between `from` and `to`, `whole` being that of
/// all: nothing's when they are reversed. It goes down two ways at most, by the tallies of the
/// branches.
pub(crate) fn tally_between(
    space: &(impl Source + ?Sized),
    whole: Tally,
    (from, to): (Bound<&[u8]>, Bound<&[u8]>),
) -> Result<Tally, TreeError> {
    // Those before an end leave the key it excludes out; those before a
    // start leave the key it includes out.
    let upto = match to {
        Bound::Unbounded => whole,
        Bound::Included(key) => tally_before(space, key, Tie::Counted)?,
        Bound::Excluded(key) => tally_before(space, key, Tie::Left)?,
    };
    let before = match from {
        Bound::Unbounded => Tally::ZERO,
        Bound::Included(key) => tally_before(space, key, Tie::Left)?,
        Bound::Excluded(key) => tally_before(space, key, Tie::Counted)?,
    };
    Ok(upto.minus(before))
}

/// Whether the entry of a key itself is counted with those before it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tie {
    Counted,
    Left,
}

/// The tally of the entries before `key`, and with [`Tie::Counted`] its
/// own.
fn tally_before(space: &(impl Source + ?Sized), key: &[u8], tie: Tie) -> Result<Tally, TreeError> {
    let mut above = Vec::new();
    let leaf = down(space, key, |branch, slot| above.push((branch, slot)))?;
    let mut before = Tally::ZERO;
    for (branch, slot) in &above {
        for child in branch.iter().take(*slot) {
            before = before.plus(child?.tally());
        }
    }
    let upto = match (leaf.find(space, key)?, tie) {
        (Ok(index), Tie::Counted) => index.saturating_add(1),
        (Ok(index), Tie::Left) | (Err(index), _) => index,
    };
    leaf.tallies()
        .take(upto)
        .try_fold(before, |before, tally| Ok(before.plus(tally?)))
}
