//! The order of keys: byte by byte, and a key before every longer key it
//! starts, as byte slices order.
//!
//! Proofs about keys in other crates rest on what is here: the order as
//! Verus sees it, that it is one, and [`before`], which the running code
//! compares with (`verus/README.md`).

#[cfg(verus_keep_ghost)]
use std::ops::Bound;

#[cfg(not(feature = "verify"))]
use verus_builtin_macros::verus;
#[cfg(feature = "verify")]
use vstd::prelude::*;

verus! {

/// Whether `a` comes before `b` in the order of keys, in proofs: byte by
/// byte, and a key before every longer key it starts.
pub open spec fn precedes(a: Seq<u8>, b: Seq<u8>) -> bool
    decreases a.len(),
{
    if a.len() == 0 {
        b.len() > 0
    } else if b.len() == 0 {
        false
    } else if a[0] != b[0] {
        a[0] < b[0]
    } else {
        precedes(a.drop_first(), b.drop_first())
    }
}

/// Whether `key` is between `start` and `end`, in proofs.
pub open spec fn between(start: Bound<&[u8]>, end: Bound<&[u8]>, key: Seq<u8>) -> bool {
    (match start {
        Bound::Unbounded => true,
        Bound::Included(from) => !precedes(key, from@),
        Bound::Excluded(from) => precedes(from@, key),
    }) && (match end {
        Bound::Unbounded => true,
        Bound::Included(to) => !precedes(to@, key),
        Bound::Excluded(to) => precedes(key, to@),
    })
}

/// Whether `a` comes before `b` in the order of keys. Trusted: it is the
/// order of byte slices, which Verus has no specification of.
#[verifier::external_body]
#[must_use]
pub fn before(a: &[u8], b: &[u8]) -> (earlier: bool)
    ensures
        earlier == precedes(a@, b@),
{
    a < b
}

/// No key comes before itself, and of two keys one comes first unless
/// they are the same.
pub proof fn order_is_total(a: Seq<u8>, b: Seq<u8>)
    ensures
        a == b || precedes(a, b) || precedes(b, a),
        !precedes(a, a),
    decreases a.len(),
{
    if a.len() > 0 && b.len() > 0 && a[0] == b[0] {
        order_is_total(a.drop_first(), b.drop_first());
        if a.drop_first() == b.drop_first() {
            assert(a == seq![a[0]] + a.drop_first());
            assert(b == seq![b[0]] + b.drop_first());
        }
    }
    if a.len() > 0 {
        order_is_total(a.drop_first(), a.drop_first());
    }
}

/// Two keys never come before each other.
pub proof fn order_is_strict(a: Seq<u8>, b: Seq<u8>)
    ensures
        !(precedes(a, b) && precedes(b, a)),
    decreases a.len(),
{
    if a.len() > 0 && b.len() > 0 && a[0] == b[0] {
        order_is_strict(a.drop_first(), b.drop_first());
    }
}

/// The order of keys is transitive.
pub proof fn order_is_transitive(a: Seq<u8>, b: Seq<u8>, c: Seq<u8>)
    ensures
        precedes(a, b) && precedes(b, c) ==> precedes(a, c),
        !precedes(b, a) && !precedes(c, b) ==> !precedes(c, a),
    decreases a.len() + b.len() + c.len(),
{
    if a.len() > 0 && b.len() > 0 && c.len() > 0 {
        order_is_transitive(a.drop_first(), b.drop_first(), c.drop_first());
    }
    order_is_total(a, b);
    order_is_total(b, c);
    order_is_total(a, c);
}

} // verus!

#[cfg(test)]
mod tests {
    use super::before;

    #[test]
    fn keys_order_byte_by_byte_and_after_what_they_start_with() {
        let ordered: [&[u8]; 6] = [b"", b"\x00", b"a", b"a\x00", b"ab", b"b"];
        for (place, key) in ordered.iter().enumerate() {
            for (at, other) in ordered.iter().enumerate() {
                assert_eq!(before(key, other), place < at, "{key:?} {other:?}");
            }
        }
    }
}
