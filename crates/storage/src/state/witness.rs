//! Who notes what a read looks at: its answer stands until some of that
//! changes.

use std::fmt;
use std::ops::Bound;

use oleaph_codec::Order;
use oleaph_graph::Spots;

use crate::across::Deadline;

/// Notes what the reads of a [`View`](super::View) look at, whether they find
/// anything there or not.
pub trait Witness: Send + Sync + fmt::Debug {
    /// A read looked at `key`.
    fn key(&self, key: &[u8]);

    /// A read looked at every key from `start` to `end`.
    fn keys(&self, start: Bound<&[u8]>, end: Bound<&[u8]>);

    /// A read looked at `spots` of the graph.
    fn spots(&self, spots: Spots);

    /// A read found a value that is gone at `deadline`, though nothing is
    /// written.
    fn expires(&self, deadline: Deadline);
}

/// What notes the reads of a view, if someone wants to know.
pub(super) type Noted<'a> = Option<&'a dyn Witness>;

/// Tells `witness` that a range was read in `order` as far as `last`, or all of
/// it.
pub(super) fn read_to(
    witness: Noted<'_>,
    order: Order,
    (start, end): (Bound<&[u8]>, Bound<&[u8]>),
    last: Option<&[u8]>,
) {
    let Some(witness) = witness else {
        return;
    };
    match (last, order) {
        (None, _) => witness.keys(start, end),
        (Some(last), Order::Ascending) => witness.keys(start, Bound::Included(last)),
        (Some(last), Order::Descending) => witness.keys(Bound::Included(last), end),
    }
}

/// Entries of a range, of which a witness learns how far they were read.
pub(super) struct Walked<'a, I> {
    entries: I,
    walk: Option<Walk<'a>>,
}

struct Walk<'a> {
    witness: &'a dyn Witness,
    order: Order,
    start: Bound<Vec<u8>>,
    end: Bound<Vec<u8>>,
    /// The last key read of those the witness does not know of yet.
    last: Option<Vec<u8>>,
}

impl<'a, I> Walked<'a, I> {
    /// `entries` from `start` to `end`, in `order`.
    pub(super) fn new(
        entries: I,
        witness: Noted<'a>,
        order: Order,
        (start, end): (Bound<&[u8]>, Bound<&[u8]>),
    ) -> Self {
        let walk = witness.map(|witness| Walk {
            witness,
            order,
            start: start.map(<[u8]>::to_vec),
            end: end.map(<[u8]>::to_vec),
            last: None,
        });
        Self { entries, walk }
    }
}

impl Walk<'_> {
    fn note(&self, last: Option<&[u8]>) {
        let range = (borrowed(&self.start), borrowed(&self.end));
        read_to(Some(self.witness), self.order, range, last);
    }

    /// Notes that `key` was read, or that there is none after the last.
    fn read(&mut self, key: Option<&[u8]>) {
        if let Some(key) = key {
            let last = self.last.get_or_insert_default();
            last.clear();
            last.extend_from_slice(key);
        } else {
            self.last = None;
            self.note(None);
        }
    }
}

impl Drop for Walk<'_> {
    /// Notes what was read of the range, when it was left before its end.
    fn drop(&mut self) {
        if let Some(last) = &self.last {
            self.note(Some(last));
        }
    }
}

fn borrowed(bound: &Bound<Vec<u8>>) -> Bound<&[u8]> {
    bound.as_ref().map(Vec::as_slice)
}

impl<K: AsRef<[u8]>, V, E, I: Iterator<Item = Result<(K, V), E>>> Iterator for Walked<'_, I> {
    type Item = I::Item;

    fn next(&mut self) -> Option<I::Item> {
        let entry = self.entries.next();
        if let Some(walk) = &mut self.walk {
            match &entry {
                Some(Ok((key, _))) => walk.read(Some(key.as_ref())),
                Some(Err(_)) => {}
                None => walk.read(None),
            }
        }
        entry
    }
}
