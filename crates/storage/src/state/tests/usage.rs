//! What each app's space holds and its calls burned, as the shard counts
//! it while commands apply.

use std::collections::BTreeMap;

use proptest::prelude::*;

use super::super::holding::spaces_held;
use super::{KvState, Sure as _, roundtrip};
use crate::command::Command;
use crate::command::batch::WriteBatch;
use crate::state::medium::Memory;
use crate::version::Version;

/// The bytes each app's space holds, as the shard counts them.
fn stored(state: &KvState) -> BTreeMap<String, u64> {
    state
        .usage()
        .map(|(app, spent)| (app.as_str().to_owned(), spent.stored()))
        .collect()
}

/// The same, counted afresh from every key.
fn recounted(state: &KvState) -> BTreeMap<String, u64> {
    spaces_held(&state.keys, state.version())
        .sure()
        .iter()
        .map(|(app, spent)| (app.as_str().to_owned(), spent.stored()))
        .collect()
}

#[test]
fn an_apps_space_counts_each_key_and_its_newest_value() {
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
    assert_eq!(one.len(), 1, "only an app's space counts: {one:?}");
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

fn two_less_shop(two: &BTreeMap<String, u64>) -> BTreeMap<String, u64> {
    two.iter()
        .filter(|(app, _)| app.as_str() != "shop")
        .map(|(app, bytes)| (app.clone(), *bytes))
        .collect()
}

/// A write of a key, under one of a few apps' spaces or none, with a value
/// of a few bytes or a removal.
fn writes() -> impl Strategy<Value = Vec<(String, Option<usize>)>> {
    let key = (
        prop::sample::select(vec!["app/a/", "app/b/", "app/c/", "x/"]),
        0..4_u8,
    )
        .prop_map(|(space, key)| format!("{space}{key}"));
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
    use crate::command::kept::charge::Charge;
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
