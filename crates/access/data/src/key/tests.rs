use proptest::prelude::*;

use super::{Key, Raw};
use crate::error::Malformed;

fn bytes<K: Key>(key: &K) -> Vec<u8> {
    let mut out = Vec::new();
    key.encode(&mut out);
    out
}

proptest! {
    #[test]
    fn integers_sort_as_their_bytes(a: i64, b: i64, c: u32, d: u32, e: i8, f: i8) {
        prop_assert_eq!(a.cmp(&b), bytes(&a).cmp(&bytes(&b)));
        prop_assert_eq!(c.cmp(&d), bytes(&c).cmp(&bytes(&d)));
        prop_assert_eq!(e.cmp(&f), bytes(&e).cmp(&bytes(&f)));
    }

    #[test]
    fn text_sorts_as_its_bytes(a in "[a\\x00\\x01\\xff]{0,5}", b in "[a\\x00\\x01\\xff]{0,5}") {
        prop_assert_eq!(a.cmp(&b), bytes(&a).cmp(&bytes(&b)));
    }

    #[test]
    fn tuples_sort_as_tuples(
        a in (prop::collection::vec(prop::sample::select(vec![0_u8, 1, 2, 0xff]), 0..4), any::<u64>()),
        b in (prop::collection::vec(prop::sample::select(vec![0_u8, 1, 2, 0xff]), 0..4), any::<u64>()),
    ) {
        prop_assert_eq!(a.cmp(&b), bytes(&a).cmp(&bytes(&b)));
    }

    #[test]
    fn keys_round_trip(
        a: (String, i64, bool),
        b: (Vec<u8>, u128, i32, u8),
        c: Vec<u8>,
    ) {
        prop_assert_eq!(<(String, i64, bool)>::decode(&bytes(&a)), Ok(a));
        prop_assert_eq!(<(Vec<u8>, u128, i32, u8)>::decode(&bytes(&b)), Ok(b));
        prop_assert_eq!(Raw::decode(&bytes(&Raw::new(c.clone()))), Ok(Raw::new(c)));
    }

    #[test]
    fn no_bytes_panic_a_reader(junk: Vec<u8>) {
        let _text = <(String, u64)>::decode(&junk);
        let _flag = bool::decode(&junk);
    }
}

#[test]
fn malformed_keys_say_why() {
    assert_eq!(u32::decode(&[0, 1]), Err(Malformed::Truncated), "short");
    assert_eq!(u8::decode(&[0, 1]), Err(Malformed::Trailing), "long");
    assert_eq!(
        Vec::<u8>::decode(&[1, 0, 7]),
        Err(Malformed::Escape),
        "bad escape"
    );
    assert_eq!(
        String::decode(&[0xff, 0, 1]),
        Err(Malformed::Utf8),
        "not UTF-8"
    );
    assert_eq!(bool::decode(&[2]), Err(Malformed::Truth), "not a truth");
    assert_eq!(
        String::decode(&bytes(&"a\0b".to_owned())).unwrap(),
        "a\0b",
        "zero inside"
    );
}

#[test]
fn raw_keys_are_their_bytes() {
    let raw = Raw::new(*b"a\x00");
    assert_eq!(raw.as_bytes(), b"a\x00", "borrowed");
    assert_eq!(raw.into_bytes(), b"a\x00".to_vec(), "owned");
}
