//! Byte strings kept back to back in one buffer.

/// Byte strings in a row, kept back to back in one buffer with where each
/// ends: a copy costs two allocations however many it holds, and a scan
/// through them reads memory in order.
#[derive(Clone, Default, PartialEq, Eq)]
pub(super) struct Packed {
    bytes: Vec<u8>,
    /// Where each ends in `bytes`, in order.
    ends: Vec<usize>,
}

impl Packed {
    /// None.
    pub(super) const fn new() -> Self {
        Self {
            bytes: Vec::new(),
            ends: Vec::new(),
        }
    }

    /// How many it holds.
    pub(super) const fn len(&self) -> usize {
        self.ends.len()
    }

    /// Where the one at `at` starts in the buffer.
    fn start(&self, at: usize) -> usize {
        at.checked_sub(1)
            .and_then(|before| self.ends.get(before).copied())
            .unwrap_or(0)
    }

    /// The one at `at`, if it holds one there.
    pub(super) fn get(&self, at: usize) -> Option<&[u8]> {
        let end = *self.ends.get(at)?;
        self.bytes.get(self.start(at)..end)
    }

    /// Them all, in order.
    pub(super) fn iter(&self) -> Iter<'_> {
        Iter {
            bytes: &self.bytes,
            ends: self.ends.iter(),
            start: 0,
        }
    }

    /// Puts `item` at `at`, before those from `at` on, or last if `at` is
    /// past them.
    pub(super) fn insert(&mut self, at: usize, item: &[u8]) {
        let at = at.min(self.len());
        let start = self.start(at);
        drop(self.bytes.splice(start..start, item.iter().copied()));
        for end in self.ends.get_mut(at..).unwrap_or_default() {
            *end = end.saturating_add(item.len());
        }
        self.ends.insert(at, start.saturating_add(item.len()));
    }

    /// Puts `item` last.
    pub(super) fn push(&mut self, item: &[u8]) {
        self.bytes.extend_from_slice(item);
        self.ends.push(self.bytes.len());
    }

    /// Takes the one at `at` out, if it holds one there.
    pub(super) fn remove(&mut self, at: usize) -> Option<Vec<u8>> {
        let last = *self.ends.get(at)?;
        let start = self.start(at);
        let taken: Vec<u8> = self.bytes.drain(start..last).collect();
        let _last = self.ends.remove(at);
        for end in self.ends.get_mut(at..).unwrap_or_default() {
            *end = end.saturating_sub(taken.len());
        }
        Some(taken)
    }

    /// Splits off those from `at` on, or none if `at` is past them.
    pub(super) fn split_off(&mut self, at: usize) -> Self {
        let at = at.min(self.len());
        let start = self.start(at);
        let bytes = self.bytes.split_off(start);
        let ends = self
            .ends
            .split_off(at)
            .into_iter()
            .map(|end| end.saturating_sub(start))
            .collect();
        Self { bytes, ends }
    }

    /// Puts those of `more` after its own.
    pub(super) fn append(&mut self, more: &Self) {
        let base = self.bytes.len();
        self.bytes.extend_from_slice(&more.bytes);
        self.ends
            .extend(more.ends.iter().map(|end| end.saturating_add(base)));
    }

    /// How many of the first in a row `before` holds for.
    pub(super) fn count_while(&self, before: impl Fn(&[u8]) -> bool) -> usize {
        self.iter()
            .take(self.len())
            .take_while(|item| before(item))
            .count()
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

/// The byte strings of a [`Packed`], in order: each starts where the one
/// before it ended.
#[derive(Debug, Clone)]
pub(super) struct Iter<'a> {
    bytes: &'a [u8],
    ends: std::slice::Iter<'a, usize>,
    /// Where the next one starts.
    start: usize,
}

impl<'a> Iterator for Iter<'a> {
    type Item = &'a [u8];

    fn next(&mut self) -> Option<&'a [u8]> {
        let end = *self.ends.next()?;
        let item = self.bytes.get(self.start..end)?;
        self.start = end;
        Some(item)
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.ends.size_hint()
    }
}

impl ExactSizeIterator for Iter<'_> {}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::Packed;

    /// A change to a row of byte strings.
    #[derive(Debug, Clone)]
    enum Change {
        Insert(usize, Vec<u8>),
        Push(Vec<u8>),
        Remove(usize),
        SplitOff(usize),
        Append(Vec<Vec<u8>>),
    }

    fn change() -> impl Strategy<Value = Change> {
        let item = || proptest::collection::vec(any::<u8>(), 0..6);
        prop_oneof![
            (0..12_usize, item()).prop_map(|(at, item)| Change::Insert(at, item)),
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
                        packed.insert(at, &item);
                        model.insert(at.min(model.len()), item);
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
                prop_assert_eq!(packed.iter().len(), model.len());
                prop_assert_eq!(packed.iter().collect::<Vec<_>>(), model.iter().map(Vec::as_slice).collect::<Vec<_>>());
                prop_assert_eq!(packed.get(model.len()), None);
            }
        }
    }
}
