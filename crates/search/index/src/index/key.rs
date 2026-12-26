//! The key of a passage in a part: its document's key, each zero byte in it
//! followed by `0xff`, then two zero bytes and its number big-endian. So a
//! document's passages follow one another in order, with no other's between
//! them, and documents order by their passages' keys as by their own.

/// What ends a document's key in a passage's.
const END: [u8; 2] = [0, 0];

/// What follows a zero byte of a document's key.
const ZERO: u8 = 0xff;

/// The key of passage `number` of the document at `key`.
pub(super) fn passage(key: &[u8], number: u16) -> Vec<u8> {
    let mut passage = Vec::with_capacity(key.len().saturating_add(4));
    for &byte in key {
        passage.push(byte);
        if byte == 0 {
            passage.push(ZERO);
        }
    }
    passage.extend_from_slice(&END);
    passage.extend_from_slice(&number.to_be_bytes());
    passage
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::passage;

    fn key() -> impl Strategy<Value = Vec<u8>> {
        let byte = prop_oneof![Just(0_u8), Just(1), Just(0xff)];
        prop::collection::vec(byte, 0..5)
    }

    proptest! {
        #[test]
        fn passages_order_as_their_documents_and_then_their_numbers(
            one in (key(), 0_u16..300),
            other in (key(), 0_u16..300),
        ) {
            let [a, b] = [&one, &other].map(|(key, number)| passage(key, *number));
            prop_assert_eq!(a.cmp(&b), one.cmp(&other));
        }
    }
}
