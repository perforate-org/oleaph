//! Nodes as a page holds them.
//!
//! A node page is `kind u8 | count u16 | link u64 | cells`, then zeros.
//! A leaf's cells are entries, `key | value`, and its link is 0; a
//! branch's cells are `child u64 | key`, and its link is its last child.
//! A branch's `child` holds the keys below the cell's key and at or above
//! the key before it; its last child holds the keys at or above its last
//! key. Keys and values are [`Payload`]s.

use oleaph_codec::{DecodeError, Reader};
use oleaph_pages::{PAGE, PageId};

use crate::TreeError;
use crate::payload::{Cut, Payload};
use crate::space::{Kind, Space};

/// A key and its value, in a leaf.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Entry {
    key: Payload,
    value: Payload,
}

impl Entry {
    pub(crate) const fn new(key: Payload, value: Payload) -> Self {
        Self { key, value }
    }

    pub(crate) const fn key(&self) -> &Payload {
        &self.key
    }

    pub(crate) const fn value(&self) -> &Payload {
        &self.value
    }

    /// Swaps in `value` and hands the old one back.
    pub(crate) const fn replace(&mut self, value: Payload) -> Payload {
        std::mem::replace(&mut self.value, value)
    }

    /// Its key and value.
    pub(crate) fn into_parts(self) -> (Payload, Payload) {
        (self.key, self.value)
    }

    fn encode(&self, out: &mut Vec<u8>) {
        self.key.encode(out);
        self.value.encode(out);
    }
}

/// A child of a branch and the key its range ends below.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Cell {
    child: PageId,
    key: Payload,
}

impl Cell {
    pub(crate) const fn new(child: PageId, key: Payload) -> Self {
        Self { child, key }
    }

    fn encode(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.child.get().to_le_bytes());
        self.key.encode(out);
    }
}

/// A branch: its cells and its last child.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Branch {
    cells: Vec<Cell>,
    last: PageId,
}

impl Branch {
    /// A branch over `left` and `right`, split at `key`.
    pub(crate) fn root(left: PageId, key: Payload, right: PageId) -> Self {
        Self {
            cells: vec![Cell::new(left, key)],
            last: right,
        }
    }

    /// The child at `index`: a cell's, or the last one past them.
    pub(crate) fn child(&self, index: usize) -> Option<PageId> {
        self.cells.get(index).map_or_else(
            || (index == self.cells.len()).then_some(self.last),
            |cell| Some(cell.child),
        )
    }

    /// Splits the child at `index` into itself, below `key`, and `right`.
    pub(crate) fn split_child(&mut self, index: usize, key: Payload, right: PageId) {
        let Some(left) = self.child(index) else {
            return;
        };
        match self.cells.get_mut(index) {
            Some(cell) => cell.child = right,
            None => self.last = right,
        }
        self.cells
            .insert(index.min(self.cells.len()), Cell::new(left, key));
    }

    /// Drops the child at `index`, which is empty, and hands back the key
    /// that went with it.
    pub(crate) fn remove_child(&mut self, index: usize) -> Option<Payload> {
        if index < self.cells.len() {
            return Some(self.cells.remove(index).key);
        }
        let cell = self.cells.pop()?;
        self.last = cell.child;
        Some(cell.key)
    }

    /// Points the child at `index` to `child` instead.
    pub(crate) fn set_child(&mut self, index: usize, child: PageId) {
        match self.cells.get_mut(index) {
            Some(cell) => cell.child = child,
            None => self.last = child,
        }
    }

    /// Its only child, when it has no cells left.
    pub(crate) fn only(&self) -> Option<PageId> {
        self.cells.is_empty().then_some(self.last)
    }

    /// Which child holds `key`.
    pub(crate) fn slot(&self, space: &Space, key: &[u8]) -> Result<usize, TreeError> {
        first(self.cells.len(), |index| {
            let Some(cell) = self.cells.get(index) else {
                return Ok(true);
            };
            Ok(key < &*cell.key.load(space)?)
        })
    }

    /// Splits it in two around its middle cell, whose key goes up; `None`
    /// when it has fewer than two cells.
    pub(crate) fn split(mut self) -> Option<(Self, Payload, Self)> {
        let most = self.cells.len().checked_sub(2)?;
        let middle = middle(self.cells.iter().map(|cell| size(|out| cell.encode(out))))
            .clamp(1, most.max(1));
        let mut right = self.cells.split_off(middle).into_iter();
        let up = right.next()?;
        Some((
            Self {
                cells: self.cells,
                last: up.child,
            },
            up.key,
            Self {
                cells: right.collect(),
                last: self.last,
            },
        ))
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
    pub(crate) fn load(space: &Space, id: PageId) -> Result<Self, TreeError> {
        Self::decode(&space.read(id)?[..]).map_err(TreeError::damaged(id))
    }

    /// Writes it to page `id`; the caller made sure it fits.
    pub(crate) fn store(&self, space: &mut Space, id: PageId) -> Result<(), TreeError> {
        space.overwrite(id, &self.encode())
    }

    /// Whether it fits a page.
    pub(crate) fn fits(&self) -> bool {
        let cells = match self {
            Self::Leaf(entries) => entries.len(),
            Self::Branch(branch) => branch.cells.len(),
        };
        u16::try_from(cells).is_ok() && self.encode().len() <= PAGE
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
                out.extend_from_slice(&branch.last.get().to_le_bytes());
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
        let kind = Kind::read(&mut reader)?;
        let count: u16 = reader.read()?;
        let link: u64 = reader.read()?;
        let node = match kind {
            Kind::Leaf => {
                if link != 0 {
                    return Err(DecodeError::Invalid);
                }
                let mut entries = Vec::new();
                for _ in 0..count {
                    let key = Payload::decode(&mut reader, Cut::Key)?;
                    let value = Payload::decode(&mut reader, Cut::Value)?;
                    entries.push(Entry::new(key, value));
                }
                Self::Leaf(entries)
            }
            Kind::Branch => {
                let mut cells = Vec::new();
                for _ in 0..count {
                    let child = child(reader.read()?)?;
                    cells.push(Cell::new(child, Payload::decode(&mut reader, Cut::Key)?));
                }
                Self::Branch(Branch {
                    cells,
                    last: child(link)?,
                })
            }
            Kind::Overflow | Kind::Free => return Err(DecodeError::Tag(kind.tag())),
        };
        if reader.rest().iter().any(|&byte| byte != 0) {
            return Err(DecodeError::Trailing);
        }
        Ok(node)
    }
}

/// A branch on the way down, and which of its children the way took.
pub(crate) type Step = (PageId, Branch, usize);

/// The leaf where `key` belongs and its entries, with the branches
/// on the way down added to `path`.
pub(crate) fn descend(
    space: &Space,
    key: &[u8],
    path: &mut Vec<Step>,
) -> Result<(PageId, Vec<Entry>), TreeError> {
    let mut id = space.root();
    for _ in 0..=DEPTH {
        match Node::load(space, id)? {
            Node::Leaf(entries) => return Ok((id, entries)),
            Node::Branch(branch) => {
                let slot = branch.slot(space, key)?;
                let child = branch
                    .child(slot)
                    .ok_or_else(|| TreeError::damaged(id)(DecodeError::Invalid))?;
                path.push((id, branch, slot));
                id = child;
            }
        }
    }
    Err(TreeError::damaged(id)(DecodeError::Invalid))
}

/// How deep the tree may go: far deeper than any tree of 2^64 pages, so
/// a deeper way down is a loop of damaged pages.
pub(crate) const DEPTH: usize = 64;

/// Where `key` is in `entries`, or where it would go.
pub(crate) fn find(
    space: &Space,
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
fn first(
    len: usize,
    mut past: impl FnMut(usize) -> Result<bool, TreeError>,
) -> Result<usize, TreeError> {
    let indices: Vec<usize> = (0..len).collect();
    let mut failed = None;
    let index = indices.partition_point(|&index| match past(index) {
        Ok(past) => !past,
        Err(error) => {
            // The first failure is the one to tell.
            if failed.is_none() {
                failed = Some(error);
            }
            false
        }
    });
    failed.map_or(Ok(index), Err)
}

/// How many bytes `encode` writes.
fn size(encode: impl FnOnce(&mut Vec<u8>)) -> usize {
    let mut out = Vec::new();
    encode(&mut out);
    out.len()
}

/// Splits a leaf's entries in two, about half of their bytes each.
pub(crate) fn split_entries(mut entries: Vec<Entry>) -> (Vec<Entry>, Vec<Entry>) {
    let middle = middle(entries.iter().map(|entry| size(|out| entry.encode(out)))).max(1);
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
const fn child(number: u64) -> Result<PageId, DecodeError> {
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

    use super::{Branch, Cell, Entry, Node};
    use crate::payload::{Cut, Payload};

    fn payload(cut: Cut) -> impl Strategy<Value = Payload> {
        (proptest::collection::vec(any::<u8>(), 0..1200), 1..9_u64)
            .prop_map(move |(bytes, page)| Payload::spilled(&bytes, cut, PageId::new(page)))
    }

    fn node() -> impl Strategy<Value = Node> {
        let leaf = proptest::collection::vec((payload(Cut::Key), payload(Cut::Value)), 0..4)
            .prop_map(|entries| {
                Node::Leaf(
                    entries
                        .into_iter()
                        .map(|(key, value)| Entry::new(key, value))
                        .collect(),
                )
            });
        let branch = (
            proptest::collection::vec((1..9_u64, payload(Cut::Key)), 0..8),
            1..9_u64,
        )
            .prop_map(|(cells, last)| {
                Node::Branch(Branch {
                    cells: cells
                        .into_iter()
                        .map(|(child, key)| Cell::new(PageId::new(child), key))
                        .collect(),
                    last: PageId::new(last),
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
        fn arbitrary_bytes_never_panic(page in proptest::collection::vec(any::<u8>(), 0..64)) {
            let _decoded = Node::decode(&page);
        }
    }
}

#[cfg(kani)]
mod proofs {
    use super::Node;

    /// Decoding never panics, whatever a page holds after a header of
    /// zero or one cells. The count stays concrete so the cell loop
    /// unwinds only as far as it runs; arbitrary counts on arbitrary bytes
    /// are proptest's.
    #[kani::proof]
    #[kani::unwind(22)]
    fn decode_is_total() {
        for count in [0_u16, 1] {
            let kind: u8 = kani::any();
            let rest: [u8; 17] = kani::any();
            let mut page = [0_u8; 20];
            page[0] = kind;
            page[1..3].copy_from_slice(&count.to_le_bytes());
            page[3..].copy_from_slice(&rest);
            let len: usize = kani::any_where(|len| *len <= page.len());
            let _decoded = Node::decode(&page[..len]);
        }
    }
}
