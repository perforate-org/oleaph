//! What each app's area holds and its calls burned, as the shard counts
//! it while commands apply.

use std::collections::BTreeMap;

use oleaph_codec::Reader;
use proptest::prelude::*;

use super::walked::Walked;
use super::{KvState, Sure as _, roundtrip};
use crate::command::Command;
use crate::command::txn::WriteBatch;
use crate::state::Versions;
use crate::state::holding::charges::Charges;
use crate::state::medium::{Areas, Medium as _, Memory};
use crate::version::Version;

/// The bytes each app's area holds, as the shard counts them.
fn stored(state: &KvState) -> BTreeMap<String, u64> {
    state
        .usage()
        .map(|(app, spent)| (app.as_str().to_owned(), spent.stored()))
        .collect()
}

/// The same, counted afresh from every key.
fn recounted(state: &KvState) -> BTreeMap<String, u64> {
    let afresh = Charges::of(&state.keys, state.version()).sure();
    let afresh = afresh.areas().unwrap();
    assert_eq!(
        state.charges.areas().as_ref(),
        Some(&afresh),
        "stretch by stretch"
    );
    afresh
        .into_iter()
        .map(|(app, stored)| (app.as_str().to_owned(), stored))
        .collect()
}

#[test]
fn an_apps_area_counts_each_key_and_its_newest_value() {
    let mut state = KvState::default();
    let mut apply = |version: u64, batch: WriteBatch| {
        let _applied = state
            .apply(Version::new(version), Command::Kv(batch))
            .sure();
        stored(&state)
    };
    let one = apply(
        1,
        WriteBatch::new()
            .put("app/shop/k", "v")
            .put("elsewhere", "v"),
    );
    let shop = one.get("shop").copied().unwrap();
    assert_eq!(one.len(), 1, "only an app's area counts: {one:?}");
    assert!(shop > 10, "the key and the value");
    let grown = apply(2, WriteBatch::new().put("app/shop/k", "vvvv"));
    assert_eq!(
        grown.get("shop"),
        shop.checked_add(3).as_ref(),
        "the newest value"
    );
    let two = apply(3, WriteBatch::new().put("app/cart/k", "v"));
    assert_eq!(two.get("cart"), Some(&shop), "each app its own");
    let gone = apply(4, WriteBatch::new().delete("app/shop/k"));
    assert_eq!(gone.get("shop"), None, "a removed key holds nothing");
    let _named = apply(
        5,
        WriteBatch::new()
            .delete("app/shop/k")
            .put("app/Bad Name/k", "v"),
    );
    assert_eq!(
        stored(&state),
        two_less_shop(&two),
        "no app may be named so"
    );
    assert_eq!(
        roundtrip(&state).map(|state| stored(&state)),
        Some(stored(&state))
    );
}

/// The keys of `apps`, a hundred of each, and what they count.
fn many(apps: &[&str]) -> (Walked, Charges) {
    let mut keys = Memory::default();
    for app in apps {
        for key in 0..100_u8 {
            let key = format!("app/{app}/{key:03}");
            let put =
                |kept: &mut Versions| kept.write(Version::new(1), Some(b"v".as_slice().into()));
            keys.write(key.as_bytes(), Version::new(1), put).sure();
        }
    }
    let charges = Charges::of(&keys, Version::new(1)).sure();
    (Walked::from(keys), charges)
}

#[test]
fn a_split_reads_the_keys_of_one_stretch() {
    let (keys, mut left) = many(&["cart", "shop"]);
    let (right, areas) = left
        .split_off(b"app/shop/050", &keys, Version::new(1))
        .sure()
        .unwrap();
    assert!(keys.steps() <= 4, "of two hundred");
    let bytes = |areas: Areas| areas.into_values().collect::<Vec<_>>();
    assert_eq!(bytes(areas), [50 * 13]);
    assert_eq!(right.areas().map(bytes), Some(vec![50 * 13]));
    assert_eq!(left.areas().map(bytes), Some(vec![100 * 13, 50 * 13]));
}

#[test]
fn a_split_reads_none_of_the_keys_that_count_nothing() {
    let mut keys = Memory::default();
    let version = Version::new(1);
    let mut put = |key: &str| {
        let value = |kept: &mut Versions| kept.write(version, Some(b"v".as_slice().into()));
        keys.write(key.as_bytes(), version, value).sure();
    };
    for key in 0..100_u8 {
        for beside in ["aa/", "key/", "z/"] {
            put(&format!("{beside}{key:03}"));
        }
    }
    put("app/shop/k");
    let keys = Walked::from(keys);
    for at in ["aa/050", "key/050", "z/050"] {
        let mut left = Charges::of(&keys, version).sure();
        assert_eq!(keys.steps(), 1, "the shop's key");
        let (right, _) = left
            .split_off(at.as_bytes(), &keys, version)
            .sure()
            .unwrap();
        assert!(keys.steps() <= 1, "of those before {at}");
        let has = |charges: &Charges| charges.areas().map(|areas| areas.len());
        let halves = if at < "app/" { [0, 1] } else { [1, 0] };
        assert_eq!([has(&left), has(&right)], halves.map(Some), "at {at}");
    }
}

#[test]
fn charges_are_as_they_were_written_down() {
    let (keys, charges) = many(&["cart"]);
    let through = |charges: &Charges| {
        let mut out = Vec::new();
        charges.encode(&mut out).unwrap();
        let mut reader = Reader::new(&out);
        let read = Charges::decode(&mut reader).unwrap();
        reader.finish().unwrap();
        read
    };
    let mut read = through(&charges);
    assert_eq!(read.areas(), charges.areas());
    let _halves = read
        .split_off(b"app/cart/050", &keys, Version::new(1))
        .sure();
    assert!(keys.steps() <= 4, "it still knows each stretch");
    assert!(matches!(through(&Charges::Unknown), Charges::Unknown));
    assert!(matches!(through(&Charges::Apart), Charges::Apart));
    assert!(Charges::decode(&mut Reader::new(&[3])).is_err());
}

#[test]
fn a_checkpoint_tells_the_charges_of_a_state_that_is_opened_again() {
    let mut state = KvState::default();
    let put = WriteBatch::new().put("app/shop/k", "v");
    let _applied = state.apply(Version::new(1), Command::Kv(put)).sure();
    let mut found = Vec::new();
    state.encode_found(&mut found).unwrap();
    let known = state.charges.areas();
    state.charges = Charges::Unknown;
    state.remember(&mut Reader::new(&found)).unwrap();
    assert!(known.is_some(), "the shop's area");
    assert_eq!(state.charges.areas(), known);
}

#[test]
fn charges_not_known_are_found_at_a_split() {
    let (keys, charges) = many(&["cart"]);
    let mut unknown = Charges::Unknown;
    let (_, areas) = unknown
        .split_off(b"app/cart/050", &keys, Version::new(1))
        .sure()
        .unwrap();
    assert_eq!(areas.into_values().collect::<Vec<_>>(), [50 * 13]);
    let mut known = charges;
    let _right = known
        .split_off(b"app/cart/050", &keys, Version::new(1))
        .sure();
    assert_eq!(unknown.areas(), known.areas());
}

fn two_less_shop(two: &BTreeMap<String, u64>) -> BTreeMap<String, u64> {
    two.iter()
        .filter(|(app, _)| app.as_str() != "shop")
        .map(|(app, bytes)| (app.clone(), *bytes))
        .collect()
}

/// A write of a key, under one of a few apps' areas or none, with a value
/// of a few bytes or a removal.
fn writes() -> impl Strategy<Value = Vec<(String, Option<usize>)>> {
    let key = (
        prop::sample::select(vec!["app/a/", "app/b/", "app/c/", "x/"]),
        0..4_u8,
    )
        .prop_map(|(area, key)| format!("{area}{key}"));
    prop::collection::vec((key, prop::option::of(0..6_usize)), 1..6)
}

proptest! {
    /// However keys are written, removed and split, each half counts what
    /// its keys hold.
    #[test]
    fn the_count_matches_the_keys_through_writes_and_splits(
        batches in prop::collection::vec(writes(), 1..10),
        at in prop::sample::select(vec!["app/a/2", "app/b/", "app/b/1", "app/c/3", "x/"]),
    ) {
        let mut state = KvState::default();
        for (version, writes) in (1_u64..).zip(batches) {
            let batch = writes.into_iter().fold(WriteBatch::new(), |batch, (key, value)| match value {
                Some(length) => batch.put(key, vec![b'v'; length]),
                None => batch.delete(key),
            });
            let _applied = state.apply(Version::new(version), Command::Kv(batch)).sure();
            prop_assert_eq!(stored(&state), recounted(&state));
        }
        let whole = stored(&state);
        let high = state.split_off(at.as_bytes(), Memory::default()).sure();
        prop_assert_eq!(stored(&state), recounted(&state), "the low half");
        prop_assert_eq!(stored(&high), recounted(&high), "the high half");
        let mut summed = stored(&state);
        for (app, bytes) in stored(&high) {
            let sum = summed.entry(app).or_default();
            *sum = sum.checked_add(bytes).unwrap();
        }
        prop_assert_eq!(summed, whole, "together, the whole");
    }
}

#[test]
fn an_objects_entry_counts_the_bytes_it_charges_its_buckets_app() {
    use crate::command::kept::usage::charge::Charge;
    let charged = |app: &str, bytes: u64, rest: &[u8]| {
        let mut value = Vec::new();
        Charge::new(app.parse().unwrap(), bytes).encode(&mut value);
        value.extend_from_slice(rest);
        value
    };
    let mut state = KvState::default();
    let mut apply = |version: u64, batch: WriteBatch| {
        let _applied = state
            .apply(Version::new(version), Command::Kv(batch))
            .sure();
        (stored(&state), recounted(&state))
    };
    let (one, again) = apply(
        1,
        WriteBatch::new()
            .put("objects/attached/k/a", charged("notes", 500, b"entry"))
            .put("objects/attached/u/x/0001", charged("notes", 700, b"part"))
            .put("objects/_/attached", charged("notes", 900, b"bucket")),
    );
    assert_eq!(one.get("notes"), Some(&500), "an object's entry alone");
    assert_eq!(one, again, "a split counts the same");
    let (other, _) = apply(
        2,
        WriteBatch::new().put("objects/attached/k/a", charged("other", 40, b"entry")),
    );
    assert_eq!(other.get("notes"), None, "the old charge is gone");
    assert_eq!(other.get("other"), Some(&40));
    let (plain, _) = apply(3, WriteBatch::new().put("objects/attached/k/a", "entry"));
    assert!(plain.is_empty(), "an entry that charges no one: {plain:?}");
    let (back, _) = apply(
        4,
        WriteBatch::new().put("objects/attached/k/b", charged("notes", 8, b"entry")),
    );
    let (gone, recount) = apply(5, WriteBatch::new().delete("objects/attached/k/b"));
    assert_eq!(back.get("notes"), Some(&8));
    assert!(gone.is_empty() && recount.is_empty(), "{gone:?}");
}
