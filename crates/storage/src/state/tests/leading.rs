//! The first keys of a range, past those that hold nothing.

use std::collections::BTreeSet;
use std::ops::Bound::{Excluded, Included, Unbounded};

use oleaph_codec::Order;

use super::retention;
use super::walked::Walked;
use crate::KeyRow;
use crate::command::Command;
use crate::command::script::Holding as _;
use crate::command::txn::{KeyRange, WriteBatch};
use crate::state::medium::leading;
use crate::state::{AnyMedium, Fielded, KvStateOn, Medium, Memory, Paged, Sure as _, Versions};
use crate::version::Version;

/// The first keys of a state are the same on each medium, whatever was
/// removed among them.
#[test]
fn the_first_keys_are_found_past_those_removed() {
    fn check<M: Medium>(medium: M, gone: &BTreeSet<u8>) {
        let mut state = KvStateOn::on(medium, retention(9));
        let put = (0..60_u8).fold(WriteBatch::new(), |batch, key| batch.put([key], "1"));
        let remove = gone
            .iter()
            .fold(WriteBatch::new(), |batch, key| batch.delete([*key]));
        for (version, batch) in [(1, put), (2, remove)] {
            let applied = state.apply(Version::new(version), Command::Kv(batch));
            assert!(applied.is_ok(), "{version}");
        }
        let mut keys = KeyRow::new();
        for key in 0..60_u8 {
            keys.push(&[key]);
        }
        let mut there = Vec::new();
        let view = state.view(Version::new(2)).unwrap();
        let each = view.get_each(&keys, |place, value| there.push((place, value.is_some())));
        assert!(each.is_ok(), "all at once");
        let is_there = (0..60_u8).map(|key| (usize::from(key), !gone.contains(&key)));
        assert_eq!(there, is_there.collect::<Vec<_>>());
        let left = (0..60_u8).filter(|key| !gone.contains(key));
        let (from, to) = ([3_u8], [57_u8]);
        let within = (Included(from.as_slice()), Excluded(to.as_slice()));
        let left = left.filter(|key| (from[0]..to[0]).contains(key));
        let mut left: Vec<_> = left.map(|key| vec![key]).collect();
        for order in [Order::Ascending, Order::Descending] {
            for take in [0, 1, 2, 5, 60] {
                let expected = &left[..left.len().min(take)];
                let asked = u64::try_from(take).unwrap();
                let first = (&state).first_between(order, within, asked).unwrap();
                assert_eq!(first, expected, "{order:?} {take}");
                let mut view = state.view(Version::new(2)).unwrap();
                let first = view.first_between(order, within, asked).unwrap();
                assert_eq!(first, expected, "{order:?} {take} of the view");
            }
            left.reverse();
        }
    }
    for gone in [
        (0..40).collect(),
        (20..60).collect(),
        (5..50).collect(),
        (0..60).collect(),
        (0..60).filter(|key| key % 20 != 9).collect(),
        BTreeSet::new(),
    ] {
        let dirs = [(); 3].map(|()| tempfile::tempdir().unwrap());
        check(Memory::default(), &gone);
        check(Fielded::default(), &gone);
        check(Fielded::new(dirs[0].path()).unwrap(), &gone);
        check(Paged::open(dirs[1].path()).unwrap(), &gone);
        check(AnyMedium::default(), &gone);
        let pages = Paged::open(dirs[2].path()).unwrap();
        check(AnyMedium::from(pages), &gone);
    }
}

/// Many removed keys in a row are not all walked, and a few are: finding what
/// follows them costs more than a step.
#[test]
fn removed_keys_are_passed_at_once() {
    let mut keys = Memory::default();
    for key in 0..200_u8 {
        let holds = key < 2 || key == 12 || key >= 190;
        let put = |kept: &mut Versions| {
            kept.write(Version::new(1), holds.then(|| b"1".as_slice().into()));
        };
        keys.write(&[key], Version::new(1), put).sure();
    }
    let walked = Walked::from(keys);
    let first = |order, take| {
        let all = KeyRange::new(Unbounded, Unbounded);
        let found = leading(&walked, (order, all, take), Version::new(1)).sure();
        (found, walked.steps())
    };
    let (found, steps) = first(Order::Ascending, 4);
    assert_eq!(found, [[0], [1], [12], [190]]);
    assert_eq!(steps, 13 + 17 + 1);
    let (found, steps) = first(Order::Descending, 11);
    assert_eq!(found.last(), Some(&vec![12]));
    assert_eq!(steps, 10 + 17 + 1);
}
