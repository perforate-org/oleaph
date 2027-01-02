//! Nodes as a page holds them.
//!
//! A node page is `kind u8 | count u16 | link u64 | cells`, then zeros.
//! A leaf's cells are entries, `standing u8 | key | value`, and its link is 0.
//! A branch's link is its last child, and before its cells comes the tally
//! of that child, `entries u64 | live u64 | due u64 | bytes u64`; its cells are
//! `child u64 | tally | key`, each child with the tally of the entries
//! below it. A branch's `child` holds the keys below the
//! cell's key and at or above the key before it; its last child holds the
//! keys at or above its last key. Keys and values are [`Payload`]s.

use oleaph_codec::{DecodeError, Reader};
use oleaph_pages::{PAGE, PageId};

use crate::TreeError;
use crate::payload::{Cut, MOST_ENTRY, Payload, next_overflow};
use crate::space::{Bytes, Kind, Source, Space};
use crate::tally::{Count, Standing, Tally};

/// A key and its value, in a leaf.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Entry {
    standing: Standing,
    key: Payload,
    value: Payload,
}

impl Entry {
    pub(crate) const fn new(key: Payload, value: Payload, standing: Standing) -> Self {
        Self {
            standing,
            key,
            value,
        }
    }

    pub(crate) const fn key(&self) -> &Payload {
        &self.key
    }

    pub(crate) const fn value(&self) -> &Payload {
        &self.value
    }

    /// Puts `value` in place of its own, whose pages the caller has let go
    /// of or kept.
    pub(crate) fn replace(&mut self, value: Payload, standing: Standing) {
        (self.value, self.standing) = (value, standing);
    }

    /// Its key and value.
    pub(crate) fn into_parts(self) -> (Payload, Payload) {
        (self.key, self.value)
    }

    /// The tally of the entry alone.
    pub(crate) fn tally(&self) -> Tally {
        Tally::one(
            self.key.len().saturating_add(self.value.len()),
            self.standing,
        )
    }

    fn encode(&self, out: &mut Vec<u8>) {
        out.push(self.standing.tag());
        self.key.encode(out);
        self.value.encode(out);
    }

    const fn encoded_len(&self) -> usize {
        Standing::SIZE
            .saturating_add(self.key.encoded_len())
            .saturating_add(self.value.encoded_len())
    }
}

/// A child of a branch, the tally of the entries below it, and the key
/// its range ends below.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Cell {
    child: PageId,
    tally: Tally,
    key: Payload,
}

impl Cell {
    pub(crate) const fn new(child: PageId, tally: Tally, key: Payload) -> Self {
        Self { child, tally, key }
    }

    fn encode(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.child.get().to_le_bytes());
        out.extend_from_slice(&self.tally.to_bytes());
        self.key.encode(out);
    }

    const fn encoded_len(&self) -> usize {
        size_of::<u64>()
            .saturating_add(Tally::SIZE)
            .saturating_add(self.key.encoded_len())
    }
}

/// A child of a branch and the tally of the entries below it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Child {
    id: PageId,
    tally: Tally,
}

impl Child {
    pub(crate) const fn new(id: PageId, tally: Tally) -> Self {
        Self { id, tally }
    }

    pub(crate) const fn id(self) -> PageId {
        self.id
    }

    pub(crate) const fn tally(self) -> Tally {
        self.tally
    }

    /// Reads one as a branch's cell starts with it.
    pub(crate) fn read(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self::new(child(reader.read()?)?, Tally::read(reader)?))
    }
}

/// A branch: its cells and its last child.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Branch {
    cells: Vec<Cell>,
    last: Child,
}

impl Branch {
    /// A branch over `left` and `right`, split at `key`.
    pub(crate) fn root(left: Child, key: Payload, right: Child) -> Self {
        Self {
            cells: vec![Cell::new(left.id, left.tally, key)],
            last: right,
        }
    }

    /// The tally of every entry below it.
    pub(crate) fn tally(&self) -> Tally {
        self.cells
            .iter()
            .map(|cell| cell.tally)
            .fold(self.last.tally, Tally::plus)
    }

    /// Counts `change` below the child at `index`, and hands back where
    /// on the branch's page the child's tally is and its new bytes.
    pub(crate) fn recount(&mut self, index: usize, change: Count) -> (usize, [u8; Tally::SIZE]) {
        let before: usize = self
            .cells
            .iter()
            .take(index)
            .map(Cell::encoded_len)
            .fold(0, usize::saturating_add);
        let (at, tally) = match self.cells.get_mut(index) {
            Some(cell) => (
                HEADER
                    .saturating_add(Tally::SIZE)
                    .saturating_add(before)
                    .saturating_add(size_of::<u64>()),
                &mut cell.tally,
            ),
            None => (HEADER, &mut self.last.tally),
        };
        *tally = tally.recount(change);
        (at, tally.to_bytes())
    }

    /// Which child holds `key`: the first whose cell's key is above it,
    /// or the last.
    pub(crate) fn slot(
        &self,
        space: &(impl Source + ?Sized),
        key: &[u8],
    ) -> Result<usize, TreeError> {
        first(self.cells.len(), |index| {
            let Some(cell) = self.cells.get(index) else {
                return Ok(true);
            };
            Ok(cell.key.cmp(space, key)?.is_gt())
        })
    }

    /// The child at `index`: a cell's, or the last one past them.
    pub(crate) fn child(&self, index: usize) -> Option<Child> {
        self.cells.get(index).map_or_else(
            || (index == self.cells.len()).then_some(self.last),
            |cell| Some(Child::new(cell.child, cell.tally)),
        )
    }

    /// The key that every key below the child at `index` is below, unless it
    /// is the last.
    pub(crate) fn end(&self, index: usize) -> Option<&Payload> {
        self.cells.get(index).map(|cell| &cell.key)
    }

    /// Splits the child at `index` into `left`, which keeps its page,
    /// below `key`, and `right`.
    pub(crate) fn split_child(&mut self, index: usize, left: Tally, key: Payload, right: Child) {
        let Some(Child { id, .. }) = self.child(index) else {
            return;
        };
        match self.cells.get_mut(index) {
            Some(cell) => {
                cell.child = right.id;
                cell.tally = right.tally;
            }
            None => self.last = right,
        }
        self.cells
            .insert(index.min(self.cells.len()), Cell::new(id, left, key));
    }

    /// Drops the child at `index`, which is empty, and hands back the key
    /// that went with it.
    pub(crate) fn remove_child(&mut self, index: usize) -> Option<Payload> {
        if index < self.cells.len() {
            return Some(self.cells.remove(index).key);
        }
        let cell = self.cells.pop()?;
        self.last = Child {
            id: cell.child,
            tally: cell.tally,
        };
        Some(cell.key)
    }

    /// Points the child at `index` to `child` instead, which holds the
    /// same entries.
    pub(crate) fn set_child(&mut self, index: usize, child: PageId) {
        match self.cells.get_mut(index) {
            Some(cell) => cell.child = child,
            None => self.last.id = child,
        }
    }

    /// Its only child, when it has no cells left.
    pub(crate) fn only(&self) -> Option<PageId> {
        self.cells.is_empty().then_some(self.last.id)
    }

    /// Cuts it on the side `keep` says of the child at `slot`, which is
    /// `cut` now: `None` when nothing of it is left. Hands back what is
    /// left, the children let go of whole, and the keys no cell holds any
    /// more.
    pub(crate) fn cut(
        self,
        slot: usize,
        cut: Option<Child>,
        keep: Keep,
    ) -> (Kept, Vec<PageId>, Vec<Payload>) {
        let mut items: Vec<(Child, Option<Payload>)> = self
            .cells
            .into_iter()
            .map(|cell| (Child::new(cell.child, cell.tally), Some(cell.key)))
            .chain([(self.last, None)])
            .collect();
        let rest = items.split_off(slot.saturating_add(1).min(items.len()));
        let at = items.pop();
        let (gone, mut kept): (Vec<_>, Vec<_>) = match keep {
            Keep::Below => (rest, items),
            Keep::From => (items, rest),
        };
        let mut keys: Vec<Payload> = Vec::new();
        let mut dropped = Vec::new();
        for (child, key) in gone {
            dropped.push(child.id);
            keys.extend(key);
        }
        let bound = at.and_then(|(_, key)| key);
        match (keep, cut) {
            (Keep::Below, Some(child)) => kept.push((child, bound)),
            (Keep::From, Some(child)) => kept.insert(0, (child, bound)),
            (Keep::Below | Keep::From, None) => keys.extend(bound),
        }
        let Some((last, unbound)) = kept.pop() else {
            return (Kept::Nothing, dropped, keys);
        };
        keys.extend(unbound);
        if kept.is_empty() {
            return (Kept::Only(last), dropped, keys);
        }
        let cells = kept
            .into_iter()
            .filter_map(|(child, above)| above.map(|key| Cell::new(child.id, child.tally, key)))
            .collect();
        (Kept::Branch(Self { cells, last }), dropped, keys)
    }

    /// Splits it in two around its middle cell, whose key goes up; `None`
    /// when it has fewer than two cells.
    pub(crate) fn split(mut self) -> Option<(Self, Payload, Self)> {
        let most = self.cells.len().checked_sub(2)?;
        let middle = middle(self.cells.iter().map(Cell::encoded_len)).clamp(1, most.max(1));
        let mut right = self.cells.split_off(middle).into_iter();
        let up = right.next()?;
        Some((
            Self {
                cells: self.cells,
                last: Child {
                    id: up.child,
                    tally: up.tally,
                },
            },
            up.key,
            Self {
                cells: right.collect(),
                last: self.last,
            },
        ))
    }
}

/// Which side of a key a cut keeps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Keep {
    /// The keys below it.
    Below,
    /// The keys at or above it.
    From,
}

/// What is left of a branch after a cut.
#[derive(Debug)]
pub(crate) enum Kept {
    /// Nothing: every child it kept was empty.
    Nothing,
    /// One child, which takes its place.
    Only(Child),
    /// A branch of two children or more.
    Branch(Branch),
}

/// Whether a node fitted its page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Fit {
    /// It fitted and is written.
    Stored,
    /// It did not; nothing is written.
    Overfull,
}

/// The room left on the page of a leaf, before its entries are written.
#[derive(Debug)]
pub(crate) struct Room(usize);

impl Room {
    /// Beside these entries of it.
    pub(crate) fn beside(entries: [&[Entry]; 2]) -> Self {
        let taken = entries.into_iter().flatten().map(Entry::encoded_len);
        let taken = taken.fold(HEADER, usize::saturating_add);
        Self(PAGE.saturating_sub(taken))
    }

    /// Takes what `entry` does, if that fits.
    pub(crate) const fn take(&mut self, entry: &Entry) -> Fit {
        match self.0.checked_sub(entry.encoded_len()) {
            Some(left) => {
                self.0 = left;
                Fit::Stored
            }
            None => Fit::Overfull,
        }
    }
}

/// A node of the tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Node {
    Leaf(Vec<Entry>),
    Branch(Branch),
}

impl Node {
    /// A leaf with no entries.
    pub(crate) const fn empty() -> Self {
        Self::Leaf(Vec::new())
    }

    /// The node on page `id`.
    pub(crate) fn load(space: &(impl Source + ?Sized), id: PageId) -> Result<Self, TreeError> {
        Self::decode(&space.page(id)?[..]).map_err(TreeError::damaged(id))
    }

    /// Writes it to page `id`; the caller made sure it fits.
    pub(crate) fn store(&self, space: &mut Space, id: PageId) -> Result<(), TreeError> {
        space.overwrite(id, &self.encode())
    }

    /// Writes it to page `id` when it fits a page; leaves the page as
    /// it was when it does not.
    pub(crate) fn store_if_fits(&self, space: &mut Space, id: PageId) -> Result<Fit, TreeError> {
        let Some(bytes) = self.fitting() else {
            return Ok(Fit::Overfull);
        };
        space.overwrite(id, &bytes)?;
        Ok(Fit::Stored)
    }

    /// Whether it fits a page.
    #[cfg(test)]
    pub(crate) fn fits(&self) -> bool {
        self.fitting().is_some()
    }

    /// Its bytes, when they fit a page.
    fn fitting(&self) -> Option<Vec<u8>> {
        let cells = match self {
            Self::Leaf(entries) => entries.len(),
            Self::Branch(branch) => branch.cells.len(),
        };
        (u16::try_from(cells).is_ok() && self.encoded_len() <= PAGE).then(|| self.encode())
    }

    /// How many bytes [`Node::encode`] writes.
    fn encoded_len(&self) -> usize {
        let cells = match self {
            Self::Leaf(entries) => entries
                .iter()
                .map(Entry::encoded_len)
                .fold(0, usize::saturating_add),
            Self::Branch(branch) => branch
                .cells
                .iter()
                .map(Cell::encoded_len)
                .fold(Tally::SIZE, usize::saturating_add),
        };
        HEADER.saturating_add(cells)
    }

    /// Its bytes, without the zeros after them.
    pub(crate) fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(PAGE);
        match self {
            Self::Leaf(entries) => {
                out.push(Kind::Leaf.tag());
                out.extend_from_slice(&count(entries.len()).to_le_bytes());
                out.extend_from_slice(&0_u64.to_le_bytes());
                for entry in entries {
                    entry.encode(&mut out);
                }
            }
            Self::Branch(branch) => {
                out.push(Kind::Branch.tag());
                out.extend_from_slice(&count(branch.cells.len()).to_le_bytes());
                out.extend_from_slice(&branch.last.id.get().to_le_bytes());
                out.extend_from_slice(&branch.last.tally.to_bytes());
                for cell in &branch.cells {
                    cell.encode(&mut out);
                }
            }
        }
        out
    }

    /// Reads a node back from its page.
    pub(crate) fn decode(page: &[u8]) -> Result<Self, DecodeError> {
        let mut reader = Reader::new(page);
        let (kind, count, link) = header(&mut reader)?;
        let node = match kind {
            Kind::Leaf => {
                if link != 0 {
                    return Err(DecodeError::Invalid);
                }
                let mut entries = Vec::new();
                for _ in 0..count {
                    let standing = Standing::read(&mut reader)?;
                    let key = Payload::decode(&mut reader, Cut::Key)?;
                    let value = Payload::decode(&mut reader, Cut::Value)?;
                    entries.push(Entry::new(key, value, standing));
                }
                Self::Leaf(entries)
            }
            Kind::Branch => {
                let last = Child {
                    id: child(link)?,
                    tally: Tally::read(&mut reader)?,
                };
                let mut cells = Vec::new();
                for _ in 0..count {
                    let Child { id, tally } = Child::read(&mut reader)?;
                    let key = Payload::decode(&mut reader, Cut::Key)?;
                    cells.push(Cell::new(id, tally, key));
                }
                Self::Branch(Branch { cells, last })
            }
            Kind::Overflow | Kind::Free | Kind::Dropped => {
                return Err(DecodeError::Tag(kind.tag()));
            }
        };
        if reader.rest().iter().any(|&byte| byte != 0) {
            return Err(DecodeError::Trailing);
        }
        Ok(node)
    }
}

/// The pages a page of the tree leads to: a node's children and the
/// overflow pages its keys and values start, or the overflow page after
/// an overflow page.
pub(crate) fn leads(page: &Bytes) -> Result<Vec<PageId>, DecodeError> {
    let kind = Kind::read(&mut Reader::new(&page[..]))?;
    if kind == Kind::Overflow {
        return Ok(next_overflow(&page[..])?.into_iter().collect());
    }
    Ok(match Node::decode(&page[..])? {
        Node::Leaf(entries) => entries
            .iter()
            .flat_map(|entry| [entry.key.first_overflow(), entry.value.first_overflow()])
            .flatten()
            .collect(),
        Node::Branch(branch) => branch
            .cells
            .iter()
            .flat_map(|cell| [Some(cell.child), cell.key.first_overflow()])
            .flatten()
            .chain([branch.last.id])
            .collect(),
    })
}

/// A branch on the way down, and which of its children the way took.
pub(crate) type Step = (PageId, usize);

/// The branch on page `id`.
pub(crate) fn load_branch(space: &(impl Source + ?Sized), id: PageId) -> Result<Branch, TreeError> {
    match Node::load(space, id)? {
        Node::Branch(branch) => Ok(branch),
        Node::Leaf(_) => Err(TreeError::damaged(id)(DecodeError::Invalid)),
    }
}

/// A node page's kind, how many cells it has and its link, read off its
/// start.
pub(crate) fn header(reader: &mut Reader<'_>) -> Result<(Kind, u16, u64), DecodeError> {
    Ok((Kind::read(reader)?, reader.read()?, reader.read()?))
}

/// How deep the tree may go: far deeper than any tree of 2^64 pages, so
/// a deeper way down is a loop of damaged pages.
pub(crate) const DEPTH: usize = 64;

/// A node's bytes before its cells: `kind u8 | count u16 | link u64`.
const HEADER: usize = size_of::<u8>() + size_of::<u16>() + size_of::<u64>();

// An overfull leaf holds at most a page and one more entry; split by
// bytes, either half holds at most half of that and one more entry. Three
// of the largest entries fit a page, so either half does.
const _: () = assert!(
    3 * (Standing::SIZE + MOST_ENTRY) <= PAGE - HEADER,
    "a split leaf's halves fit"
);

/// Where `key` is in `entries`, or where it would go.
pub(crate) fn find(
    space: &(impl Source + ?Sized),
    entries: &[Entry],
    key: &[u8],
) -> Result<Result<usize, usize>, TreeError> {
    let index = first(entries.len(), |index| {
        let Some(entry) = entries.get(index) else {
            return Ok(true);
        };
        Ok(&*entry.key.load(space)? >= key)
    })?;
    match entries.get(index) {
        Some(entry) if &*entry.key.load(space)? == key => Ok(Ok(index)),
        _ => Ok(Err(index)),
    }
}

/// The first index in `0..len` at which `past` holds, or `len`; `past`
/// holds from some index on.
pub(crate) fn first(
    len: usize,
    mut past: impl FnMut(usize) -> Result<bool, TreeError>,
) -> Result<usize, TreeError> {
    let (mut low, mut high) = (0, len);
    // Each look halves what is left between the two.
    for _ in 0..=len.checked_ilog2().unwrap_or(0) {
        if low >= high {
            break;
        }
        let middle = low.midpoint(high);
        if past(middle)? {
            high = middle;
        } else {
            low = middle.saturating_add(1);
        }
    }
    Ok(low)
}

/// The tally of a leaf's entries.
pub(crate) fn leaf_tally(entries: &[Entry]) -> Tally {
    entries
        .iter()
        .map(Entry::tally)
        .fold(Tally::ZERO, Tally::plus)
}

/// Where an entry that overfilled a leaf went in it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Added {
    /// Among the others, or in place of one.
    Among,
    /// After all of them: as keys added in order are, each after the
    /// last.
    Last,
}

/// Splits a leaf's entries in two: about half of their bytes each, or,
/// when the entry `added` last went after all the others, those others,
/// which fitted, and it alone. Keys added in order so fill each leaf
/// they leave, where halves would leave each half empty for good.
pub(crate) fn split_entries(mut entries: Vec<Entry>, added: Added) -> (Vec<Entry>, Vec<Entry>) {
    let middle = match added {
        Added::Among => middle(entries.iter().map(Entry::encoded_len)),
        Added::Last => entries.len().saturating_sub(1),
    }
    .max(1);
    let right = entries.split_off(middle.min(entries.len()));
    (entries, right)
}

/// The first index at which the sizes before it reach half of them all.
fn middle(sizes: impl Iterator<Item = usize> + Clone) -> usize {
    let half = sizes.clone().fold(0, usize::saturating_add) >> 1;
    let mut sum = 0_usize;
    sizes
        .take_while(|&size| {
            sum = sum.saturating_add(size);
            sum <= half
        })
        .count()
}

/// `len` as a cell count; [`Node::fits`] keeps it in range.
fn count(len: usize) -> u16 {
    u16::try_from(len).unwrap_or(u16::MAX)
}

/// A child's page number: never the head's, page 0.
pub(crate) const fn child(number: u64) -> Result<PageId, DecodeError> {
    if number == 0 {
        Err(DecodeError::Invalid)
    } else {
        Ok(PageId::new(number))
    }
}

#[cfg(test)]
mod tests {
    use oleaph_pages::PageId;
    use proptest::prelude::*;

    use super::{Branch, Cell, Child, Entry, Node};
    use crate::payload::{Cut, Payload};
    use crate::tally::{Life, Standing, Tally, Upkeep};

    fn payload(cut: Cut) -> impl Strategy<Value = Payload> {
        (proptest::collection::vec(any::<u8>(), 0..1200), 1..9_u64)
            .prop_map(move |(bytes, page)| Payload::spilled(&bytes, cut, PageId::new(page)))
    }

    fn node() -> impl Strategy<Value = Node> {
        let life = prop_oneof![Just(Life::Live), Just(Life::Dead)];
        let upkeep = prop_oneof![Just(Upkeep::None), Just(Upkeep::Due)];
        let standing = (life, upkeep).prop_map(|(life, upkeep)| Standing::new(life, upkeep));
        let entry = (payload(Cut::Key), payload(Cut::Value), standing)
            .prop_map(|(key, value, standing)| Entry::new(key, value, standing));
        let leaf = proptest::collection::vec(entry, 0..4).prop_map(Node::Leaf);
        let tallies = (any::<(u64, u64, u64)>(), any::<u64>())
            .prop_map(|(counts, bytes)| Tally::new(counts, bytes));
        let branch = (
            proptest::collection::vec((1..9_u64, tallies.clone(), payload(Cut::Key)), 0..8),
            1..9_u64,
            tallies,
        )
            .prop_map(|(cells, last, last_tally)| {
                Node::Branch(Branch {
                    cells: cells
                        .into_iter()
                        .map(|(child, tally, key)| Cell::new(PageId::new(child), tally, key))
                        .collect(),
                    last: Child {
                        id: PageId::new(last),
                        tally: last_tally,
                    },
                })
            });
        prop_oneof![leaf, branch]
    }

    proptest! {
        #[test]
        fn a_node_that_fits_decodes_as_itself(node in node()) {
            prop_assume!(node.fits());
            let mut page = node.encode();
            page.resize(oleaph_pages::PAGE, 0);
            prop_assert_eq!(Node::decode(&page), Ok(node));
        }

        #[test]
        fn a_node_is_as_long_as_it_says(node in node()) {
            prop_assert_eq!(node.encoded_len(), node.encode().len());
        }

        #[test]
        fn arbitrary_bytes_never_panic(page in proptest::collection::vec(any::<u8>(), 0..64)) {
            let _decoded = Node::decode(&page);
        }
    }
}
