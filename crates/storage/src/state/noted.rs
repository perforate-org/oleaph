//! What a state tells of what is done with it: what applying a command to it
//! changed, what a read of it looked at, whose answer stands until some of
//! that changes, and which keys of it have expired.

use std::fmt;
use std::ops::Bound;

use oleaph_codec::Order;
use oleaph_graph::Spots;
use oleaph_logs::Entry as LogEntry;

use super::Versions;
use crate::across::{Deadline, TxnId};
use crate::command::app::AppName;
use crate::command::script::asked::Published;
use crate::lifetime::Stored;
use crate::span::Span;
use crate::version::Version;

/// What applying a command changed, as
/// [`KvState::apply_noting`](super::KvState::apply_noting) tells it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Noted<'key> {
    /// The versions of this key, with those it holds now: none when it
    /// went.
    Key(&'key [u8], Option<&'key Versions>),
    /// The versions of this key, where they are not at hand: a medium that
    /// keeps them on disk put one [over](super::Medium::overlay) the others.
    Wrote(&'key [u8]),
    /// A version of this key, with the value it wrote or none for a removal,
    /// that the state is about to forget: told before the key itself.
    Forgot(&'key [u8], Version, Option<&'key [u8]>),
    /// This key was written: it and its newest value took the first of these
    /// many bytes before, and take the second now, none when it holds no
    /// value. Its older versions, which a read may still see, are not
    /// counted.
    Took(&'key [u8], u64, u64),
    /// What this version wrote under this key: the value and how long it lives,
    /// or none where it removed it.
    Put(Version, &'key [u8], Option<Stored<'key>>),
    /// Every key of this span: the shard gave it to another, or took it
    /// from one. Their versions stay as they are.
    Handed(&'key Span),
    /// Where this transaction across shards stands.
    Txn(TxnId),
    /// The moment this version was made at, which the state marks or
    /// forgets: see [`KvState::moment_of`](super::KvState::moment_of).
    Moment(Version),
    /// A partition of the graph a
    /// [`Command::Graph`](crate::command::Command::Graph) changed. The keys
    /// do not hold the graph: the shard's state, which holds both, tells
    /// it.
    Partition(oleaph_graph::Vgp),
    /// This was done to the graph, as the shard's state tells. A change that
    /// was refused did nothing.
    Graphed(oleaph_graph::Made<'key>),
    /// A message a call of this app publishes: it changed nothing, and
    /// the state does not keep it. A replica that applies the call again,
    /// as from its log, tells it again.
    Published(&'key AppName, &'key Published),
    /// The fuel a call burned as it ran, whatever came of it.
    Burned(u64),
    /// What a call of this app leaves to be logged, once it came to something:
    /// it changed nothing. A replica that applies the call again tells it
    /// again.
    Logged(&'key AppName, &'key LogEntry),
}

impl<'key> Noted<'key> {
    /// That `key` was written, which held the newest value `held` before and
    /// holds `wrote` now.
    pub(super) fn took(key: &'key [u8], held: Option<&[u8]>, wrote: Option<&[u8]>) -> Self {
        Self::Took(key, taken(key, held), taken(key, wrote))
    }
}

/// How many bytes `key` and its newest `value` take: none with no value.
fn taken(key: &[u8], value: Option<&[u8]>) -> u64 {
    value.map_or(0, |value| {
        u64::try_from(key.len().saturating_add(value.len())).unwrap_or(u64::MAX)
    })
}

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

/// Tells `witness` that a range was read in `order` as far as `last`, or all of
/// it.
pub(super) fn read_to(
    witness: Option<&dyn Witness>,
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
        witness: Option<&'a dyn Witness>,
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

/// What [`KvStateOn::expired`](super::KvStateOn::expired) found among the keys it looked at.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Expired {
    /// Those whose values have expired.
    pub keys: Vec<Vec<u8>>,
    /// The key to look on from; `None` past the last.
    pub next: Option<Vec<u8>>,
    /// When the first value of the others expires, if any does.
    pub soonest: Option<Deadline>,
}
