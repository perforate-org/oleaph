//! What a read is noted to look at, against what changes what it finds.

use std::collections::BTreeSet;
use std::ops::Bound::{self, Excluded, Included, Unbounded};
use std::sync::{Mutex, PoisonError};

use oleaph_codec::Order;
use oleaph_graph::Spots;
use proptest::collection::vec;
use proptest::prelude::*;

use super::{KvState, Sure as _, View};
use crate::command::Command;
use crate::command::script::Holding as _;
use crate::command::txn::WriteBatch;
use crate::{Deadline, End, KeyRow, Lifetime, Limit, Span, Version, Window, Witness};

#[derive(Debug, Default)]
struct Notes {
    keys: Mutex<BTreeSet<Vec<u8>>>,
    ends: Mutex<Vec<Deadline>>,
}

/// Every key there is.
fn all() -> impl Iterator<Item = Vec<u8>> {
    let letters = || [None, Some(b'a'), Some(b'b'), Some(b'c')].into_iter();
    letters()
        .flat_map(move |one| letters().map(move |two| [one, two].into_iter().flatten().collect()))
}

impl Notes {
    fn looked(&self) -> BTreeSet<Vec<u8>> {
        self.keys.lock().unwrap().clone()
    }
}

impl Witness for Notes {
    fn key(&self, key: &[u8]) {
        let mut keys = self.keys.lock().unwrap_or_else(PoisonError::into_inner);
        let _new = keys.insert(key.to_vec());
    }

    fn keys(&self, start: Bound<&[u8]>, end: Bound<&[u8]>) {
        let mut keys = self.keys.lock().unwrap_or_else(PoisonError::into_inner);
        keys.extend(
            all().filter(|key| {
                std::ops::RangeBounds::<[u8]>::contains(&(start, end), key.as_slice())
            }),
        );
    }

    fn spots(&self, _spots: Spots) {}

    fn expires(&self, deadline: Deadline) {
        let mut ends = self.ends.lock().unwrap_or_else(PoisonError::into_inner);
        ends.push(deadline);
    }
}

#[derive(Debug, Clone)]
enum Read {
    Get(Vec<u8>),
    Each(Vec<Vec<u8>>),
    /// The first few of a range that is walked, in this order.
    Walk(Vec<u8>, Option<Vec<u8>>, Order, u64),
    Held(Vec<u8>),
    Count(Vec<u8>, Option<Vec<u8>>),
    Nth(Vec<u8>, Option<Vec<u8>>, u64),
    First(Vec<u8>, Option<Vec<u8>>, Order, u64),
}

type Row = (Vec<u8>, Option<Vec<u8>>);

impl Read {
    /// What it finds in `view`.
    fn of(&self, mut view: View<'_>) -> Vec<Row> {
        let bounds = |start: &'_ Vec<u8>, end: &'_ Option<Vec<u8>>| {
            (
                Included(start.clone()),
                end.clone().map_or(Unbounded, Excluded),
            )
        };
        let row = |key: Vec<u8>| (key, None);
        match self {
            Self::Get(key) => {
                let value = view.get(key).sure();
                vec![(key.clone(), value.map(std::borrow::Cow::into_owned))]
            }
            Self::Each(keys) => {
                let mut asked = KeyRow::new();
                for key in keys {
                    asked.push(key);
                }
                let mut found = Vec::new();
                view.get_each(&asked, |at, value| {
                    found.push((keys[at].clone(), value.map(<[u8]>::to_vec)));
                })
                .sure();
                found.sort_unstable();
                found
            }
            Self::Walk(start, end, order, most) => {
                let end = end.clone().map_or(End::Unbounded, End::Before);
                let Some(span) = Span::new(start.clone(), end) else {
                    return Vec::new();
                };
                let window = Window::new(span, *order, Limit::entries(*most));
                let entries = view.window(&window).map(|entry| {
                    let (key, value) = entry.sure();
                    (key.into_owned(), Some(value.into_owned()))
                });
                entries.collect()
            }
            Self::Held(key) => {
                let held = view.held(key).sure();
                vec![(key.clone(), held.map(|(value, _)| value))]
            }
            Self::Count(start, end) => {
                let (start, end) = bounds(start, end);
                let count = view
                    .count_between(
                        start.as_ref().map(Vec::as_slice),
                        end.as_ref().map(Vec::as_slice),
                    )
                    .sure();
                vec![row(count.to_be_bytes().to_vec())]
            }
            Self::Nth(start, end, index) => {
                let (start, end) = bounds(start, end);
                let (start, end) = (
                    start.as_ref().map(Vec::as_slice),
                    end.as_ref().map(Vec::as_slice),
                );
                let nth = view.nth_between(start, end, *index).sure();
                nth.into_iter().map(row).collect()
            }
            Self::First(start, end, order, take) => {
                let (start, end) = bounds(start, end);
                let (start, end) = (
                    start.as_ref().map(Vec::as_slice),
                    end.as_ref().map(Vec::as_slice),
                );
                let first = view.first_between(*order, (start, end), *take).sure();
                first.into_iter().map(row).collect()
            }
        }
    }
}

fn key() -> impl Strategy<Value = Vec<u8>> {
    vec(b'a'..=b'c', 0..3)
}

fn read() -> impl Strategy<Value = Read> {
    let range = || (key(), proptest::option::weighted(0.7, key()));
    let order = || prop_oneof![Just(Order::Ascending), Just(Order::Descending)];
    prop_oneof![
        key().prop_map(Read::Get),
        vec(key(), 0..4).prop_map(Read::Each),
        (range(), order(), 0_u64..5)
            .prop_map(|((start, end), order, most)| Read::Walk(start, end, order, most)),
        key().prop_map(Read::Held),
        range().prop_map(|(start, end)| Read::Count(start, end)),
        (range(), 0_u64..4).prop_map(|((start, end), index)| Read::Nth(start, end, index)),
        (range(), order(), 0_u64..5)
            .prop_map(|((start, end), order, take)| Read::First(start, end, order, take)),
    ]
}

/// What to write under a key: nothing, or a value, for so long.
type Write = (Vec<u8>, Option<(u8, Option<u64>)>);

fn writes(most: usize) -> impl Strategy<Value = Vec<Write>> {
    let value = (0_u8..3, proptest::option::weighted(0.3, 20_u64..40));
    vec((key(), proptest::option::weighted(0.7, value)), 0..most)
}

fn batch(writes: &[Write]) -> Command {
    let batch = writes
        .iter()
        .fold(WriteBatch::new(), |batch, (key, write)| match write {
            None => batch.delete(key.clone()),
            Some((value, None)) => batch.put(key.clone(), [*value]),
            Some((value, Some(end))) => {
                let end = Lifetime::Until(Deadline::from_millis(*end));
                batch.put_for(key.clone(), [*value], end)
            }
        });
    Command::Kv(batch)
}

fn applied(state: &KvState, version: u64, writes: &[Write]) -> KvState {
    let mut state = state.clone();
    let _applied = state.apply(Version::new(version), batch(writes)).sure();
    state
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    /// What a read finds stands until a key that it looked at is written, or
    /// something that it found goes by itself.
    #[test]
    fn a_read_stands_until_what_it_looked_at_changes(
        there in writes(12),
        after in writes(4),
        later in 20_u64..50,
        read in read(),
    ) {
        let now = Deadline::from_millis(20);
        let state = applied(&KvState::default(), 1, &there);
        let notes = Notes::default();
        let found = read.of(state.latest_by(now).witnessed(Some(&notes)));
        prop_assert_eq!(&found, &read.of(state.latest_by(now)), "noted or not");
        let changed = applied(&state, 2, &after);
        let looked = notes.looked();
        if !after.iter().any(|(key, _)| looked.contains(key)) {
            prop_assert_eq!(&found, &read.of(changed.latest_by(now)), "{:?}", looked);
        }
        // As it was before later changes, it looks at no less.
        let past = Notes::default();
        let as_was = changed.view_by(Version::new(1), now).unwrap();
        prop_assert_eq!(&found, &read.of(as_was.witnessed(Some(&past))));
        prop_assert_eq!(past.looked(), looked);
        let later = Deadline::from_millis(later);
        let ends = notes.ends.lock().unwrap();
        prop_assert!(ends.iter().all(|end| *end > now), "what is gone goes no more: {:?}", ends);
        if ends.iter().all(|end| *end > later) {
            prop_assert_eq!(found, read.of(state.latest_by(later)), "at {:?}", later);
        }
    }
}
