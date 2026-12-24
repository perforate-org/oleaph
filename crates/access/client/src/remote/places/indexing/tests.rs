use std::collections::BTreeMap;
use std::num::NonZeroU64;

use oleaph_codec::Reader;
use oleaph_storage::{Command, KvState, Members, Retention, Version, WriteBatch};
use proptest::prelude::*;

use super::{Body as _, Indexed, Indexing};
use crate::remote::Place;

/// The keys a list of `values` is kept in, as scripts write them: each
/// at a place `gap` past the one before.
fn kept(list: &Members, values: &[Vec<u8>], gap: u64) -> BTreeMap<Vec<u8>, Vec<u8>> {
    let head =
        (!values.is_empty()).then(|| (list.head().to_vec(), values.len().to_string().into_bytes()));
    let each = values.iter().zip(0_u64..).map(|(value, at)| {
        let place = (1_u64 << 63).wrapping_add(at.wrapping_mul(gap));
        (
            list.member(&place.to_be_bytes()).key().to_vec(),
            value.clone(),
        )
    });
    head.into_iter().chain(each).collect()
}

/// The same keys in a state's tree.
fn state(keys: &BTreeMap<Vec<u8>, Vec<u8>>) -> KvState {
    let mut state = KvState::new(Retention::new(NonZeroU64::new(4).unwrap()));
    let batch = keys.iter().fold(WriteBatch::new(), |batch, (key, value)| {
        batch.put(key.clone(), value.clone())
    });
    let _applied = state.apply(Version::new(1), Command::Kv(batch)).unwrap();
    state
}

/// The place Redis names by `index`.
const fn place(index: i64) -> Place {
    if index >= 0 {
        Place::Ahead(index.unsigned_abs())
    } else {
        Place::Behind(index.unsigned_abs().saturating_sub(1))
    }
}

/// What `LRANGE start stop` answers, as Redis counts.
fn modelled(values: &[Vec<u8>], start: i64, stop: i64) -> Vec<Vec<u8>> {
    let n = i64::try_from(values.len()).unwrap();
    let at = |index: i64| {
        if index < 0 {
            index.checked_add(n).unwrap()
        } else {
            index
        }
    };
    let (first, last) = (at(start).max(0), at(stop).min(n.checked_sub(1).unwrap()));
    if first > last {
        return Vec::new();
    }
    let (first, last) = (
        usize::try_from(first).unwrap(),
        usize::try_from(last).unwrap(),
    );
    values.get(first..=last).unwrap_or_default().to_vec()
}

fn value() -> impl Strategy<Value = Vec<u8>> {
    proptest::collection::vec(any::<u8>(), 0..3)
}

proptest! {
    #[test]
    fn windows_read_as_redis_answers(
        values in proptest::collection::vec(value(), 0..9),
        gap in 1_u64..4,
        windows in proptest::collection::vec((-10_i64..10, -10_i64..10), 1..8),
    ) {
        let list = Members::new("l");
        let keys = kept(&list, &values, gap);
        let state = state(&keys);
        for (start, stop) in windows {
            let expected = Indexed::Window {
                length: u64::try_from(values.len()).unwrap(),
                values: modelled(&values, start, stop),
            };
            let indexing = Indexing::new(list.clone(), place(start), place(stop));
            let Ok(counted) = indexing.read(&keys);
            prop_assert_eq!(&counted, &expected, "counted one by one");
            prop_assert_eq!(indexing.read(&state.latest()).unwrap(), expected, "down the tree");
        }
    }

    #[test]
    fn indexings_and_what_they_find_roundtrip(
        (start, stop) in (any::<i64>(), any::<i64>()),
        refused in proptest::collection::vec(value(), 0..3),
        values in proptest::collection::vec(value(), 0..4),
    ) {
        let indexing = Indexing::new(Members::new("l"), place(start), place(stop))
            .refusing(refused.clone());
        let mut out = Vec::new();
        indexing.encode(&mut out).unwrap();
        let mut reader = Reader::new(&out);
        prop_assert_eq!(Indexing::decode(&mut reader), Ok(indexing));
        prop_assert_eq!(reader.finish(), Ok(()));
        let length = u64::try_from(values.len()).unwrap();
        for indexed in [Indexed::Window { length, values }, Indexed::Refused(refused.concat())] {
            let mut found = Vec::new();
            indexed.encode(&mut found).unwrap();
            let mut back = Reader::new(&found);
            prop_assert_eq!(Indexed::decode(&mut back), Ok(indexed));
            prop_assert_eq!(back.finish(), Ok(()));
        }
    }

    #[test]
    fn arbitrary_bytes_never_panic(bytes in proptest::collection::vec(any::<u8>(), 0..64)) {
        drop(Indexing::decode(&mut Reader::new(&bytes)));
        drop(Indexed::decode(&mut Reader::new(&bytes)));
    }
}

#[test]
fn a_name_that_holds_something_else_is_refused() {
    let list = Members::new("l");
    let mut keys = kept(&list, &[b"a".to_vec()], 1);
    let indexing = Indexing::new(list, Place::Ahead(0), Place::Behind(0)).refusing([b"s".to_vec()]);
    let Ok(found) = indexing.read(&keys);
    assert_eq!(
        found,
        Indexed::Window {
            length: 1,
            values: vec![b"a".to_vec()]
        }
    );
    let _string = keys.insert(b"s".to_vec(), b"x".to_vec());
    let Ok(refused) = indexing.read(&keys);
    assert_eq!(refused, Indexed::Refused(b"s".to_vec()));
    assert_eq!(indexing.span(), (b"l".to_vec(), b"s\0".to_vec()));
    assert_eq!(indexing.key(), b"l");
}

#[test]
fn members_left_behind_by_a_list_that_is_gone_are_in_none() {
    let list = Members::new("l");
    let mut keys = kept(&list, &[b"a".to_vec()], 1);
    let _head = keys.remove(list.head());
    let indexing = Indexing::new(list, Place::Ahead(0), Place::Behind(0));
    let Ok(found) = indexing.read(&keys);
    assert_eq!(
        found,
        Indexed::Window {
            length: 0,
            values: Vec::new()
        }
    );
}

#[test]
fn a_window_reads_no_more_than_a_reply_holds() {
    let list = Members::new("l");
    let values: Vec<Vec<u8>> = (0..70_000_u32)
        .map(|at| at.to_le_bytes().to_vec())
        .collect();
    let keys = kept(&list, &values, 1);
    let Ok(Indexed::Window {
        length: 70_000,
        values: found,
    }) = Indexing::new(list, Place::Ahead(1), Place::Behind(0)).read(&keys)
    else {
        panic!("a window");
    };
    assert_eq!(found.len(), 1 << 16);
    assert_eq!(found.first(), values.get(1));
}

#[test]
fn names_the_keys_it_reads_one_by_one() {
    let list = Members::new("a");
    let head = list.head().to_vec();
    let indexing = Indexing::new(list, Place::Ahead(0), Place::Behind(0));
    let indexing = indexing.refusing([b"r".to_vec()]);
    assert_eq!(indexing.named(), [head, b"r".to_vec()]);
}
