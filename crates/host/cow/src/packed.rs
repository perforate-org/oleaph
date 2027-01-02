//! Byte strings kept back to back in one buffer.

use std::ops::Range;

/// How many sizes an allocator has from one power of two to the next: two to
/// this. What is asked for between two of them takes as much as the larger.
const SIZES: u32 = 2;

/// Has `row` hold `len` items without growing again, and what the allocator
/// gives with them, which is not lost so: many nodes hold few bytes each, so
/// what each doubled would add up.
fn make_room<T>(row: &mut Vec<T>, len: usize) {
    if len <= row.capacity() {
        return;
    }
    let size = size_of::<T>().max(1);
    let bytes = len.saturating_mul(size);
    let apart = (bytes.checked_next_power_of_two().unwrap_or(bytes) >> 1) >> SIZES;
    let bytes = bytes
        .checked_next_multiple_of(apart.max(size))
        .unwrap_or(bytes);
    let room = bytes.checked_div(size).unwrap_or(len);
    row.reserve_exact(room.saturating_sub(row.len()));
}

/// `len` as a row keeps it.
fn length(len: usize) -> u32 {
    u32::try_from(len).unwrap_or(u32::MAX)
}

/// How many bytes `parts` take together.
fn total(parts: &[&[u8]]) -> usize {
    parts.iter().map(|part| part.len()).sum()
}

/// Byte strings in a row, kept back to back in one buffer with where each
/// ends: a copy costs two allocations however many it holds, and a scan
/// through them reads memory in order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Packed {
    bytes: Vec<u8>,
    /// Where each ends in `bytes`, in order. The commands that bring them
    /// are far shorter than `u32::MAX` bytes, and a node holds a few.
    ends: Vec<u32>,
}

impl Packed {
    /// None.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            bytes: Vec::new(),
            ends: Vec::new(),
        }
    }

    /// How many it holds.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.ends.len()
    }

    /// Whether it holds none.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.ends.is_empty()
    }

    /// Where the one at `at` ends in the buffer, if it holds one there.
    fn end(&self, at: usize) -> Option<usize> {
        usize::try_from(*self.ends.get(at)?).ok()
    }

    /// Where the one at `at` starts in the buffer.
    fn start(&self, at: usize) -> usize {
        at.checked_sub(1)
            .and_then(|before| self.end(before))
            .unwrap_or(0)
    }

    /// The one at `at`, if it holds one there.
    #[must_use]
    pub fn get(&self, at: usize) -> Option<&[u8]> {
        self.bytes.get(self.start(at)..self.end(at)?)
    }

    /// Has those at `within` be `items`, each made of parts, one after
    /// another.
    pub(super) fn splice(&mut self, within: Range<usize>, items: &[&[&[u8]]]) {
        let (start, end) = (self.start(within.start), self.start(within.end));
        let new: usize = items.iter().map(|parts| total(parts)).sum();
        let len = self.bytes.len();
        let moved = start.saturating_add(new);
        let left = len.saturating_sub(end).saturating_add(moved);
        make_room(&mut self.bytes, left);
        self.bytes.resize(len.max(left), 0);
        self.bytes.copy_within(end..len, moved);
        self.bytes.truncate(left);
        for later in self.ends.get_mut(within.end..).unwrap_or_default() {
            *later = later
                .saturating_add(length(moved))
                .saturating_sub(length(end));
        }
        let mut to = start;
        for part in items.iter().copied().flatten() {
            let next = to.saturating_add(part.len());
            if let Some(place) = self.bytes.get_mut(to..next) {
                place.copy_from_slice(part);
            }
            to = next;
        }
        let ends = items.iter().scan(start, |reached, parts| {
            *reached = reached.saturating_add(total(parts));
            Some(length(*reached))
        });
        let count = self.ends.len().saturating_add(items.len());
        make_room(&mut self.ends, count.saturating_sub(within.len()));
        drop(self.ends.splice(within, ends));
    }

    /// Them all, in order: each starts where the one before it ended.
    pub fn iter(&self) -> impl Iterator<Item = &[u8]> + Clone {
        self.ends.iter().scan(0, |start, end| {
            let end = usize::try_from(*end).ok()?;
            let item = self.bytes.get(*start..end)?;
            *start = end;
            Some(item)
        })
    }

    /// Puts one made of `parts` at `at`, before those from `at` on, or
    /// last if `at` is past them.
    pub(super) fn insert(&mut self, at: usize, parts: &[&[u8]]) {
        let at = at.min(self.len());
        self.splice(at..at, &[parts]);
    }

    /// Puts `item` last.
    pub fn push(&mut self, item: &[u8]) {
        let len = self.bytes.len().saturating_add(item.len());
        make_room(&mut self.bytes, len);
        self.bytes.extend_from_slice(item);
        let count = self.len().saturating_add(1);
        make_room(&mut self.ends, count);
        self.ends.push(length(self.bytes.len()));
    }

    /// Takes the one at `at` out, if it holds one there.
    pub(super) fn remove(&mut self, at: usize) -> Option<Vec<u8>> {
        let taken = self.get(at)?.to_vec();
        self.splice(at..at.saturating_add(1), &[]);
        Some(taken)
    }

    /// Splits off those from `at` on, or none if `at` is past them.
    pub(super) fn split_off(&mut self, at: usize) -> Self {
        let at = at.min(self.len());
        let start = self.start(at);
        let bytes = self.bytes.split_off(start);
        let mut ends = self.ends.split_off(at);
        for end in &mut ends {
            *end = end.saturating_sub(length(start));
        }
        // The room is left with those that stay, who may never need it.
        self.bytes.shrink_to_fit();
        self.ends.shrink_to_fit();
        Self { bytes, ends }
    }

    /// Puts those of `more` after its own.
    pub(super) fn append(&mut self, more: &Self) {
        let base = length(self.bytes.len());
        let len = self.bytes.len().saturating_add(more.bytes.len());
        make_room(&mut self.bytes, len);
        self.bytes.extend_from_slice(&more.bytes);
        let count = self.len().saturating_add(more.len());
        make_room(&mut self.ends, count);
        self.ends
            .extend(more.ends.iter().map(|end| end.saturating_add(base)));
    }

    /// How many of the first in a row `before` holds for.
    pub(super) fn count_while(&self, before: impl Fn(&[u8]) -> bool) -> usize {
        self.iter().take_while(|item| before(item)).count()
    }
}

impl<'a> FromIterator<&'a [u8]> for Packed {
    fn from_iter<I: IntoIterator<Item = &'a [u8]>>(iter: I) -> Self {
        let mut packed = Self::default();
        for item in iter {
            packed.push(item);
        }
        packed
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::Packed;

    #[test]
    fn a_growing_row_takes_little_more_than_its_bytes() {
        let mut row = Packed::new();
        for at in 0..64 {
            row.insert(at, &[&[7; 24]]);
            let (len, room) = (row.bytes.len(), row.bytes.capacity());
            assert!(room <= len + (len >> 2), "{room} for {len}");
        }
        assert!(!row.is_empty() && Packed::new().is_empty());
    }

    /// A change to a row of byte strings.
    #[derive(Debug, Clone)]
    enum Change {
        Insert(usize, Vec<u8>),
        Splice(usize, usize, Vec<Vec<u8>>),
        Push(Vec<u8>),
        Remove(usize),
        SplitOff(usize),
        Append(Vec<Vec<u8>>),
    }

    fn change() -> impl Strategy<Value = Change> {
        let item = || proptest::collection::vec(any::<u8>(), 0..6);
        prop_oneof![
            (0..12_usize, item()).prop_map(|(at, item)| Change::Insert(at, item)),
            (
                0..12_usize,
                0..3_usize,
                proptest::collection::vec(item(), 0..4)
            )
                .prop_map(|(at, len, items)| Change::Splice(at, len, items)),
            item().prop_map(Change::Push),
            (0..12_usize).prop_map(Change::Remove),
            (0..12_usize).prop_map(Change::SplitOff),
            proptest::collection::vec(item(), 0..4).prop_map(Change::Append),
        ]
    }

    proptest! {
        #[test]
        fn it_holds_what_a_vec_of_vecs_would(changes in proptest::collection::vec(change(), 0..40)) {
            let mut packed = Packed::new();
            let mut model: Vec<Vec<u8>> = Vec::new();
            for change in changes {
                match change {
                    Change::Insert(at, item) => {
                        packed.insert(at, &[&item]);
                        model.insert(at.min(model.len()), item);
                    }
                    Change::Splice(at, len, items) => {
                        let at = at.min(model.len());
                        let within = at..at.saturating_add(len).min(model.len());
                        let parts = items.iter().map(|item| item.split_at(item.len() >> 1).into());
                        let parts: Vec<[&[u8]; 2]> = parts.collect();
                        let parts: Vec<&[&[u8]]> = parts.iter().map(|parts| &parts[..]).collect();
                        packed.splice(within.clone(), &parts);
                        drop(model.splice(within, items));
                    }
                    Change::Push(item) => {
                        packed.push(&item);
                        model.push(item);
                    }
                    Change::Remove(at) => {
                        let wanted = (at < model.len()).then(|| model.remove(at));
                        prop_assert_eq!(packed.remove(at), wanted);
                    }
                    Change::SplitOff(at) => {
                        let right = packed.split_off(at);
                        let wanted = model.split_off(at.min(model.len()));
                        prop_assert_eq!(right.iter().collect::<Vec<_>>(), wanted.iter().map(Vec::as_slice).collect::<Vec<_>>());
                    }
                    Change::Append(items) => {
                        let more: Packed = items.iter().map(Vec::as_slice).collect();
                        packed.append(&more);
                        model.extend(items);
                    }
                }
                prop_assert_eq!(packed.len(), model.len());
                prop_assert_eq!(packed.iter().collect::<Vec<_>>(), model.iter().map(Vec::as_slice).collect::<Vec<_>>());
                prop_assert_eq!(packed.get(model.len()), None);
            }
        }
    }
}
