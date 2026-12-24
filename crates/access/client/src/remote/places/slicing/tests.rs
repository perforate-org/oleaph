use std::collections::BTreeMap;

use oleaph_codec::Reader;
use oleaph_storage::{Deadline, End, Lifetime, Span};
use proptest::prelude::*;

use super::{Known, Sliced, Slicing};
use crate::remote::{Call, Place, Reply};

type Stored = BTreeMap<Vec<u8>, (Vec<u8>, Lifetime)>;

fn key() -> impl Strategy<Value = Vec<u8>> {
    prop::collection::vec(0..4_u8, 0..3)
}

fn stored() -> impl Strategy<Value = Stored> {
    let lifetime = prop_oneof![
        Just(Lifetime::Lasting),
        any::<u64>().prop_map(|at| Lifetime::Until(Deadline::from_micros(at))),
    ];
    let value = prop::collection::vec(any::<u8>(), 0..3);
    prop::collection::btree_map(key(), (value, lifetime), 0..12)
}

fn span() -> impl Strategy<Value = Span> {
    let end = prop_oneof![key().prop_map(End::Before), Just(End::Unbounded)];
    (key(), end).prop_filter_map("no key", |(start, end)| Span::new(start, end))
}

fn slicing() -> impl Strategy<Value = Slicing> {
    let known = prop_oneof![Just(Known::Held), Just(Known::Gone)];
    let place = prop_oneof![
        (0..15_u64).prop_map(Place::Ahead),
        (0..15_u64).prop_map(Place::Behind),
    ];
    (
        prop::collection::btree_map(key(), known, 0..8),
        place,
        0..15_u64,
    )
        .prop_map(|(known, first, take)| Slicing::new(first, take).knowing(known))
}

/// The keys the client sees, one by one.
fn seen(slicing: &Slicing, span: &Span, stored: &Stored) -> Vec<Sliced> {
    let mut all: BTreeMap<_, _> = stored
        .iter()
        .filter(|(key, _)| span.contains(key))
        .map(|(key, (value, lifetime))| {
            let (value, lifetime) = (value.clone(), *lifetime);
            let key = key.clone();
            (
                key.clone(),
                Sliced::Stored {
                    key,
                    value,
                    lifetime,
                },
            )
        })
        .collect();
    for (key, known) in slicing.known.iter().filter(|(key, _)| span.contains(key)) {
        let _before = match known {
            Known::Held => all.insert(key.clone(), Sliced::Known(key.clone())),
            Known::Gone => all.remove(key),
        };
    }
    all.into_values().collect()
}

proptest! {
    #[test]
    fn finds_what_the_client_sees(slicing in slicing(), span in span(), mut stored in stored()) {
        let all = seen(&slicing, &span, &stored);
        let Ok(slice) = slicing.read(&span, &mut stored);
        prop_assert_eq!(slice.count(), u64::try_from(all.len()).unwrap());
        let first = match slicing.first {
            Place::Ahead(ahead) => usize::try_from(ahead).ok(),
            Place::Behind(behind) => all
                .len()
                .checked_sub(1)
                .and_then(|last| last.checked_sub(usize::try_from(behind).unwrap())),
        };
        let take = usize::try_from(slicing.take).unwrap();
        let expected: Vec<_> = first
            .map(|first| all.into_iter().skip(first).take(take).collect())
            .unwrap_or_default();
        prop_assert_eq!(slice.into_keys(), expected);
    }

    #[test]
    fn both_are_read_back(slicing in slicing(), span in span(), mut stored in stored()) {
        let Ok(slice) = slicing.read(&span, &mut stored);
        prop_assert_eq!(Reply::decode(&Reply::Slice(slice.clone()).encode().unwrap()), Ok(Reply::Slice(slice)));
        let call = Call::LatestSlice(span, slicing);
        let mut bytes = Vec::new();
        call.encode(&mut bytes).unwrap();
        let mut reader = Reader::new(&bytes);
        prop_assert_eq!(Call::decode(&mut reader), Ok(call));
        prop_assert!(reader.finish().is_ok());
    }
}
