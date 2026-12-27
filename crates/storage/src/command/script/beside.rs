//! What a session did to keys that lie beside the graph, which no call
//! declares.

use std::collections::BTreeMap;
use std::ops::Bound;

use oleaph_codec::Order;

use super::holding::Entries;
use crate::command::txn::{KeyRange, ReadSet, WriteBatch};
use crate::span::{Limit, Window};

/// The keys beside the graph that a session read and those that it wrote.
#[derive(Debug, Default)]
pub(crate) struct Beside {
    /// The keys and the spans read as they were before the session.
    read: ReadSet,
    /// What each key written holds now, or nothing.
    written: BTreeMap<Vec<u8>, Option<Vec<u8>>>,
}

impl Beside {
    pub(super) const NONE: Self = Self {
        read: ReadSet::NONE,
        written: BTreeMap::new(),
    };

    /// Those of `keys` that were not written.
    pub(super) fn unwritten(&self, keys: &[Vec<u8>]) -> Vec<Vec<u8>> {
        let unwritten = keys.iter().filter(|key| !self.written.contains_key(*key));
        unwritten.cloned().collect()
    }

    /// What each of `keys` holds now, `held` being what the
    /// [`Beside::unwritten`] of them held before.
    pub(super) fn over(
        &mut self,
        keys: &[Vec<u8>],
        held: impl IntoIterator<Item = Option<Vec<u8>>>,
    ) -> Vec<Option<Vec<u8>>> {
        let mut held = held.into_iter();
        let each = keys.iter().map(|key| {
            let written = self.written.get(key).cloned();
            written.unwrap_or_else(|| {
                self.read.add_key(key);
                held.next().flatten()
            })
        });
        each.collect()
    }

    /// What to ask of the keys as they were before, to know what `window`
    /// asks for now: one more for each that is gone, however long the values
    /// it finds were.
    pub(super) fn widened(&self, window: &Window) -> Window {
        let span = window.span();
        let bounds = (Bound::Included(span.start()), span.end().bound());
        let written = self.written.range::<[u8], _>(bounds);
        let gone = written.filter(|(_, written)| written.is_none()).count();
        let more = u64::try_from(gone).unwrap_or(u64::MAX);
        let limit = Limit::entries(window.limit().most().saturating_add(more));
        Window::new(span.clone(), window.order(), limit)
    }

    /// The entries that `window` asks for now, `held` being what `asked`, the
    /// [`Beside::widened`] of it, found before.
    pub(super) fn over_window(
        &mut self,
        window: &Window,
        asked: &Window,
        held: Entries,
    ) -> Entries {
        let Some(known) = asked.covered(&held) else {
            return Entries::new();
        };
        let bounds = (Bound::Included(known.start()), known.end().bound());
        let mut entries: BTreeMap<_, _> = held.into_iter().collect();
        for (key, written) in self.written.range::<[u8], _>(bounds) {
            let _before = match written {
                Some(value) => entries.insert(key.clone(), value.clone()),
                None => entries.remove(key),
            };
        }
        let mut entries: Entries = entries.into_iter().collect();
        if window.order() == Order::Descending {
            entries.reverse();
        }
        entries.truncate(window.full(&entries).unwrap_or(entries.len()));
        if let Some(read) = window.covered(&entries) {
            let start = Bound::Included(read.start());
            self.read
                .add_range(KeyRange::new(start, read.end().bound()));
        }
        entries
    }

    /// Has each key of `writes` hold its value, or nothing.
    pub(super) fn write(&mut self, writes: BTreeMap<Vec<u8>, Option<Vec<u8>>>) {
        self.written.extend(writes);
    }

    /// `batch`, and what the session wrote.
    pub(crate) fn written_with(&mut self, batch: WriteBatch) -> WriteBatch {
        let written = std::mem::take(&mut self.written).into_iter();
        written.fold(batch, |batch, (key, value)| match value {
            Some(value) => batch.put(key, value),
            None => batch.delete(key),
        })
    }

    /// What the session read.
    pub(crate) fn into_read(self) -> ReadSet {
        self.read
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::span::{End, Span};

    #[test]
    fn a_key_holds_what_was_written_last() {
        let keys = ["a", "b", "c"].map(|key| key.as_bytes().to_vec());
        let mut beside = Beside::NONE;
        let writes = [(keys[1].clone(), None), (keys[2].clone(), Some(vec![2]))];
        beside.write(writes.into());
        beside.write([(keys[2].clone(), Some(vec![3]))].into());
        assert_eq!(beside.unwritten(&keys), [b"a"]);
        let over = beside.over(&keys, [Some(vec![1])]);
        assert_eq!(over, [Some(vec![1]), None, Some(vec![3])]);
        let batch = beside.written_with(WriteBatch::new().put("z", "z"));
        let wanted = WriteBatch::new().put("z", "z");
        assert_eq!(batch, wanted.delete("b").put("c", [3]));
        let read = ReadSet::new([b"a".to_vec()].into(), Vec::new());
        assert_eq!(beside.into_read(), read);
    }

    #[test]
    fn a_span_holds_what_was_written_there_last() {
        let mut beside = Beside::NONE;
        let write = |key: &str, value: Option<u8>| (key.into(), value.map(|value| vec![value]));
        beside.write([write("a", Some(1)), write("b", None), write("bb", Some(2))].into());
        beside.write([write("c", Some(3)), write("d", Some(4))].into());
        let span = Span::new("b", End::Before(b"d".to_vec())).unwrap();
        let entry = |key: &str, value| (key.as_bytes().to_vec(), vec![value]);
        let held = vec![entry("b", 9), entry("ba", 9), entry("c", 9)];
        let wanted = [entry("ba", 9), entry("bb", 2), entry("c", 3)];
        let window = Window::from(span);
        let asked = beside.widened(&window);
        assert_eq!(asked, window, "there is no limit to widen");
        assert_eq!(beside.over_window(&window, &asked, held), wanted);
        let read = KeyRange::new(Bound::Included(b"b"), Bound::Excluded(b"d"));
        assert_eq!(beside.into_read().ranges(), [read]);
    }

    #[test]
    fn a_window_holds_as_many_as_it_asks_for_whatever_was_removed() {
        let span = Span::new("a", End::Before(b"g".to_vec())).unwrap();
        let entry = |key: &str, value| (key.as_bytes().to_vec(), vec![value]);
        let read = |start: &[u8]| KeyRange::new(Bound::Included(start), Bound::Excluded(b"g"));
        let cases: [(u64, Entries, Option<&[u8]>); 5] = [
            (0, vec![], None),
            (1, vec![entry("ee", 7)], Some(b"ee")),
            (2, vec![entry("ee", 7), entry("c", 1)], Some(b"c")),
            (
                3,
                vec![entry("ee", 7), entry("c", 1), entry("b", 1)],
                Some(b"b"),
            ),
            (
                4,
                vec![entry("ee", 7), entry("c", 1), entry("b", 1)],
                Some(b"a"),
            ),
        ];
        for (most, wanted, down_to) in cases {
            let mut beside = Beside::NONE;
            let gone = ["d", "e", "z"].map(|key| (key.as_bytes().to_vec(), None));
            beside.write(gone.into());
            beside.write([(b"ee".to_vec(), Some(vec![7]))].into());
            let limit = Limit::entries(most);
            let window = Window::new(span.clone(), Order::Descending, limit);
            let asked = beside.widened(&window);
            assert_eq!(asked.limit(), Limit::entries(most + 2), "{most}");
            let held = ["e", "d", "c", "b"].map(|key| entry(key, 1));
            let take = held.len().min(usize::try_from(most + 2).unwrap());
            let found = beside.over_window(&window, &asked, held[..take].to_vec());
            assert_eq!(found, wanted, "{most}");
            let ranges: Vec<_> = down_to.map(read).into_iter().collect();
            assert_eq!(beside.into_read().ranges(), ranges, "{most}");
        }
    }
}
