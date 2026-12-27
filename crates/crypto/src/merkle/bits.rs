//! Keys as strings of bits, so that a binary tree can branch on them.
//!
//! A key's bits are its bytes, each led by a bit that says a byte follows:
//! `1` and the byte's eight bits, most significant first, for each byte,
//! then `0`s for ever. Reading keys this way keeps their order (a key
//! comes before every longer key it begins, since `0` comes before `1`),
//! and no key's bits begin another's, so any two keys differ at some
//! [`Position`].

use std::cmp::Ordering;

#[cfg(verus_keep_ghost)]
use oleaph_codec::order::precedes;
#[cfg(not(feature = "verify"))]
use verus_builtin_macros::verus;
#[cfg(feature = "verify")]
use vstd::prelude::*;
#[cfg(verus_keep_ghost)]
use vstd::std_specs::bits::{axiom_u8_leading_zeros, u8_leading_zeros};

verus! {

/// The bit of `key` at bit `bit` of the group of byte `byte`, in proofs:
/// `true` for a `1`. Past the key's bytes every bit is `0`.
pub(crate) open spec fn bit_of(key: Seq<u8>, byte: int, bit: int) -> bool {
    if byte < 0 || byte >= key.len() {
        false
    } else if bit == 0 {
        true
    } else {
        (key[byte] >> ((8 - bit) as u8)) & 1u8 == 1u8
    }
}

/// Whether position `(byte, bit)` comes before `(at_byte, at_bit)`, in
/// proofs.
pub(crate) open spec fn earlier(byte: int, bit: int, at_byte: int, at_bit: int) -> bool {
    byte < at_byte || (byte == at_byte && bit < at_bit)
}

/// Whether every bit of `a` before position `(byte, bit)` is `b`'s, in
/// proofs.
pub(crate) open spec fn agree(a: Seq<u8>, b: Seq<u8>, byte: int, bit: int) -> bool {
    forall|at: int, place: int|
        0 <= place <= 8 && earlier(at, place, byte, bit)
            ==> #[trigger] bit_of(a, at, place) == bit_of(b, at, place)
}

/// A place in a key's bits: in the group of the `byte`-th byte, the bit
/// that says a byte follows (`bit` 0) or one of the byte's own bits
/// (`bit` 1 to 8, the most significant first). Positions order as the
/// bits they name do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[verifier::external_derive]
pub(crate) struct Position {
    byte: u32,
    bit: u8,
}

impl Position {
    /// A group has nine bits.
    #[verifier::type_invariant]
    spec fn in_group(self) -> bool {
        self.bit <= 8
    }

    /// The byte, in proofs.
    pub(crate) closed spec fn group(self) -> int {
        self.byte as int
    }

    /// The bit within the group, in proofs.
    pub(crate) closed spec fn place(self) -> int {
        self.bit as int
    }

    /// The bit `bit` of the group of byte `byte`, if there is one.
    pub(crate) const fn new(byte: u32, bit: u8) -> (at: Option<Self>)
        ensures
            at is Some <==> bit <= 8,
            at matches Some(at) ==> at.group() == byte && at.place() == bit,
    {
        if bit <= 8 {
            Some(Self { byte, bit })
        } else {
            None
        }
    }

    /// The byte whose group it is in.
    pub(crate) const fn byte(self) -> (byte: u32)
        ensures
            byte == self.group(),
    {
        self.byte
    }

    /// The bit within the group: 0 says a byte follows.
    pub(crate) const fn bit(self) -> (bit: u8)
        ensures
            bit == self.place(),
            bit <= 8,
    {
        proof { use_type_invariant(self); }
        self.bit
    }

    /// Whether it comes before `at`, as `<` says.
    const fn is_before(self, at: Self) -> (before: bool)
        ensures
            before == earlier(self.group(), self.place(), at.group(), at.place()),
    {
        self.byte < at.byte || (self.byte == at.byte && self.bit < at.bit)
    }
}

/// Which way a tree branches at a bit: the keys with a `0` there go left.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[verifier::external_derive]
pub(crate) enum Side {
    Left,
    Right,
}

impl Side {
    /// The other side.
    pub(crate) const fn other(self) -> (other: Self)
        ensures
            other != self,
    {
        match self {
            Self::Left => Self::Right,
            Self::Right => Self::Left,
        }
    }
}

/// The bit of `key` at `at`: the side of a branch at `at` it goes to.
#[expect(
    clippy::arithmetic_side_effects,
    clippy::indexing_slicing,
    reason = "Verus proves the index in bounds and the shift below the width of a byte"
)]
pub(crate) fn side(key: &[u8], at: Position) -> (side: Side)
    ensures
        (side == Side::Right) == bit_of(key@, at.group(), at.place()),
{
    let bit = at.bit();
    let set = match usize::try_from(at.byte()) {
        Ok(index) if index < key.len() => {
            if bit == 0 {
                true
            } else {
                let byte = key[index];
                let shift = 8 - bit;
                (byte >> shift) & 1 == 1
            }
        }
        Ok(_) | Err(_) => false,
    };
    if set { Side::Right } else { Side::Left }
}

/// The first position at which `a` and `b` differ, unless they are the
/// same key: before it every bit of the two is the same, and at it they
/// differ. `None` also when they share more than `u32::MAX` bytes, and so
/// every bit at a [`Position`].
#[expect(
    clippy::arithmetic_side_effects,
    clippy::indexing_slicing,
    reason = "Verus proves every index in bounds and every step without overflow"
)]
pub(crate) fn split(a: &[u8], b: &[u8]) -> (at: Option<Position>)
    ensures
        at is None ==> a@ == b@ || a.len() > u32::MAX || b.len() > u32::MAX,
        at is None ==> agree(a@, b@, u32::MAX + 1, 0),
        at matches Some(at) ==> {
            &&& bit_of(a@, at.group(), at.place()) != bit_of(b@, at.group(), at.place())
            &&& agree(a@, b@, at.group(), at.place())
        },
{
    let mut same = 0_usize;
    while same < a.len() && same < b.len() && a[same] == b[same]
        invariant
            same <= a.len(),
            same <= b.len(),
            forall|i: int| 0 <= i < same ==> #[trigger] a@[i] == b@[i],
        decreases a.len() - same,
    {
        same += 1;
    }
    let Ok(byte) = u32::try_from(same) else {
        return None;
    };
    if same < a.len() && same < b.len() {
        let (x, y) = (a[same], b[same]);
        let differ = x ^ y;
        let leading = differ.leading_zeros();
        proof { bits_first_differ_at_the_leading_zeros(x, y); }
        let Ok(leading) = u8::try_from(leading) else {
            return None;
        };
        proof {
            assert forall|at: int, bit: int|
                0 <= bit <= 8 && earlier(at, bit, same as int, leading + 1)
                    implies #[trigger] bit_of(a@, at, bit) == bit_of(b@, at, bit) by {
                if at < same {
                    if 0 <= at {
                        assert(a@[at] == b@[at]);
                    }
                } else if bit >= 1 {
                    assert((x >> ((8 - bit) as u8)) & 1u8 == (y >> ((8 - bit) as u8)) & 1u8);
                }
            }
            assert((8 - (leading + 1)) as u8 == (7 - leading) as u8);
        }
        Position::new(byte, leading + 1)
    } else if same < a.len() || same < b.len() {
        proof {
            assert forall|at: int, bit: int|
                0 <= bit <= 8 && earlier(at, bit, same as int, 0)
                    implies #[trigger] bit_of(a@, at, bit) == bit_of(b@, at, bit) by {
                if 0 <= at {
                    assert(a@[at] == b@[at]);
                }
            }
        }
        Position::new(byte, 0)
    } else {
        proof { assert(a@ =~= b@); }
        None
    }
}

/// Two bytes agree at every bit above the first one their `xor` sets,
/// and differ there.
proof fn bits_first_differ_at_the_leading_zeros(x: u8, y: u8)
    requires
        x != y,
    ensures
        u8_leading_zeros(x ^ y) < 8,
        forall|bit: int| 1 <= bit <= u8_leading_zeros(x ^ y) ==>
            (#[trigger] (x >> ((8 - bit) as u8)) & 1u8) == (y >> ((8 - bit) as u8)) & 1u8,
        ((x >> (7 - u8_leading_zeros(x ^ y)) as u8) & 1u8 == 1u8)
            != ((y >> (7 - u8_leading_zeros(x ^ y)) as u8) & 1u8 == 1u8),
{
    assert(x ^ y != 0) by (bit_vector)
        requires x != y;
    axiom_u8_leading_zeros(x ^ y);
    let zeros = u8_leading_zeros(x ^ y);
    let d = x ^ y;
    assert forall|bit: int| 1 <= bit <= zeros implies
        (#[trigger] (x >> ((8 - bit) as u8)) & 1u8) == (y >> ((8 - bit) as u8)) & 1u8 by {
        let shift = (8 - bit) as u8;
        assert(8 - zeros <= shift < 8);
        assert((d >> shift) & 1u8 == 0u8);
        assert(((x ^ y) >> shift) & 1u8 == 0u8 ==> (x >> shift) & 1u8 == (y >> shift) & 1u8) by (bit_vector);
    }
    let top = (7 - zeros) as u8;
    assert(((x ^ y) >> top) & 1u8 != 0u8 ==> (((x >> top) & 1u8 == 1u8) != ((y >> top) & 1u8 == 1u8))) by (bit_vector);
}

/// How `key` orders against every key of a subtree that hangs on the
/// `side` of a branch at `at`, under which `known` is a key on the other
/// side: those keys share `known`'s bits before `at`.
///
/// [`Ordering::Equal`] when that cannot tell: `key` begins as they do.
pub(crate) fn against(key: &[u8], known: &[u8], at: Position, hung: Side) -> (order: Ordering)
    ensures
        order is Less ==> forall|other: Seq<u8>| #[trigger] hangs(other, known@, at, hung) ==> precedes(key@, other),
        order is Greater ==> forall|other: Seq<u8>| #[trigger] hangs(other, known@, at, hung) ==> precedes(other, key@),
{
    let differ = match split(key, known) {
        Some(differ) if differ.is_before(at) => differ,
        Some(_) | None => at,
    };
    let own = side(key, differ);
    proof {
        use_type_invariant(differ);
        assert forall|other: Seq<u8>| #[trigger] hangs(other, known@, at, hung) implies
            agree(key@, other, differ.group(), differ.place()) by {}
        assert forall|other: Seq<u8>| #[trigger] hangs(other, known@, at, hung)
            && bit_of(key@, differ.group(), differ.place()) != bit_of(other, differ.group(), differ.place()) implies
            (if own is Left { precedes(key@, other) } else { precedes(other, key@) }) by {
            if own is Left {
                the_smaller_bit_comes_first(key@, other, differ.group(), differ.place());
            } else {
                the_smaller_bit_comes_first(other, key@, differ.group(), differ.place());
            }
        }
    }
    match own {
        // Where `key` leaves the others before `at`, they go the other way.
        Side::Left if differ.is_before(at) => Ordering::Less,
        Side::Right if differ.is_before(at) => Ordering::Greater,
        Side::Left if matches!(hung, Side::Right) => Ordering::Less,
        Side::Right if matches!(hung, Side::Left) => Ordering::Greater,
        Side::Left | Side::Right => Ordering::Equal,
    }
}

/// Whether `key` may hang on the `hung` side of a branch at `at` that
/// `known` is under, in proofs.
pub(crate) open spec fn hangs(key: Seq<u8>, known: Seq<u8>, at: Position, hung: Side) -> bool {
    agree(key, known, at.group(), at.place()) && bit_of(key, at.group(), at.place()) == (hung is Right)
}

/// Keys order as their bits do: of two that agree before a bit and differ
/// at it, the one with a `0` there comes first.
pub(crate) proof fn the_smaller_bit_comes_first(a: Seq<u8>, b: Seq<u8>, byte: int, bit: int)
    requires
        0 <= bit <= 8,
        agree(a, b, byte, bit),
        !bit_of(a, byte, bit),
        bit_of(b, byte, bit),
    ensures
        precedes(a, b),
    decreases byte,
{
    if byte > 0 {
        assert(bit_of(a, 0, 0) == bit_of(b, 0, 0));
        assert(b.len() > 0 && a.len() > 0);
        assert forall|place: int| 1 <= place <= 8 implies
            (#[trigger] (a[0] >> ((8 - place) as u8)) & 1u8 == 1u8) == ((b[0] >> ((8 - place) as u8)) & 1u8 == 1u8) by {
            assert(bit_of(a, 0, place) == bit_of(b, 0, place));
        }
        bytes_of_the_same_bits(a[0], b[0]);
        let (c, d) = (a.drop_first(), b.drop_first());
        assert forall|at: int, place: int| 0 <= at implies #[trigger] bit_of(c, at, place) == bit_of(a, at + 1, place) by {}
        assert forall|at: int, place: int| 0 <= at implies #[trigger] bit_of(d, at, place) == bit_of(b, at + 1, place) by {}
        assert forall|at: int, place: int|
            0 <= place <= 8 && earlier(at, place, byte - 1, bit)
                implies #[trigger] bit_of(c, at, place) == bit_of(d, at, place) by {
            if 0 <= at {
                assert(bit_of(a, at + 1, place) == bit_of(b, at + 1, place));
            }
        }
        the_smaller_bit_comes_first(c, d, byte - 1, bit);
    } else if bit > 0 {
        assert(bit_of(a, 0, 0) == bit_of(b, 0, 0));
        assert forall|place: int| 1 <= place < bit implies
            (#[trigger] (a[0] >> ((8 - place) as u8)) & 1u8 == 1u8) == ((b[0] >> ((8 - place) as u8)) & 1u8 == 1u8) by {
            assert(bit_of(a, 0, place) == bit_of(b, 0, place));
        }
        byte_with_the_smaller_bit(a[0], b[0], bit as u8);
    }
}

/// Bytes whose eight bits are the same are one byte.
proof fn bytes_of_the_same_bits(x: u8, y: u8)
    requires
        forall|place: int| 1 <= place <= 8 ==>
            (#[trigger] (x >> ((8 - place) as u8)) & 1u8 == 1u8) == ((y >> ((8 - place) as u8)) & 1u8 == 1u8),
    ensures
        x == y,
{
    if x != y {
        bits_first_differ_at_the_leading_zeros(x, y);
        axiom_u8_leading_zeros(x ^ y);
        let place = u8_leading_zeros(x ^ y) + 1;
        assert((8 - place) as u8 == (7 - u8_leading_zeros(x ^ y)) as u8);
        assert((x >> ((8 - place) as u8)) & 1u8 == 1u8 || (x >> ((8 - place) as u8)) & 1u8 != 1u8);
    }
}

/// Of two bytes that agree above a bit and differ at it, the one with a
/// `0` there is smaller.
proof fn byte_with_the_smaller_bit(x: u8, y: u8, bit: u8)
    requires
        1 <= bit <= 8,
        forall|place: int| 1 <= place < bit ==>
            (#[trigger] (x >> ((8 - place) as u8)) & 1u8 == 1u8) == ((y >> ((8 - place) as u8)) & 1u8 == 1u8),
        (x >> ((8 - bit) as u8)) & 1u8 != 1u8,
        (y >> ((8 - bit) as u8)) & 1u8 == 1u8,
    ensures
        x < y,
{
    assert(x != y);
    bits_first_differ_at_the_leading_zeros(x, y);
    axiom_u8_leading_zeros(x ^ y);
    let zeros = u8_leading_zeros(x ^ y);
    let first = zeros + 1;
    assert((8 - first) as u8 == (7 - zeros) as u8);
    if first < bit {
        assert((x >> ((8 - first) as u8)) & 1u8 == 1u8 || (x >> ((8 - first) as u8)) & 1u8 != 1u8);
        assert(false);
    }
    if first > bit {
        assert((x >> ((8 - bit) as u8)) & 1u8 == (y >> ((8 - bit) as u8)) & 1u8);
        assert(false);
    }
    let shift = (8 - bit) as u8;
    let d = x ^ y;
    assert(shift < 7 ==> d >> ((shift + 1) as u8) == 0) by {
        if shift < 7 {
            assert forall|i: u8| shift < i < 8 implies #[trigger] (d >> i) & 1u8 == 0u8 by {}
            assert(d >> ((shift + 1) as u8) == 0) by (bit_vector)
                requires shift < 7, forall|i: u8| shift < i < 8 ==> #[trigger] (d >> i) & 1u8 == 0u8;
        }
    }
    assert(x < y) by (bit_vector)
        requires
            shift < 8,
            d == x ^ y,
            shift < 7 ==> d >> ((shift + 1) as u8) == 0,
            (x >> shift) & 1u8 != 1u8,
            (y >> shift) & 1u8 == 1u8;
}

} // verus!

#[cfg(test)]
mod tests {
    use std::cmp::Ordering;

    use proptest::prelude::*;

    use super::{Position, Side, against, side, split};

    /// A key's bits as the module reads them, `len` of them.
    fn bits(key: &[u8], len: u32) -> Vec<Side> {
        (0..len)
            .flat_map(|byte| (0..=8).map(move |bit| Position::new(byte, bit).unwrap()))
            .map(|at| side(key, at))
            .collect()
    }

    #[test]
    fn a_key_reads_as_its_bytes_each_led_by_a_one() {
        let read = bits(&[0b1010_0001], 2);
        let expected = [1, 1, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        let expected: Vec<Side> = expected
            .iter()
            .map(|bit| if *bit == 1 { Side::Right } else { Side::Left })
            .collect();
        assert_eq!(read, expected, "bits");
        assert_eq!(Position::new(0, 9), None, "a group has nine bits");
        assert_eq!(Side::Left.other(), Side::Right, "other");
        assert_eq!(Side::Right.other(), Side::Left, "other");
    }

    #[test]
    fn keys_split_where_they_first_differ() {
        assert_eq!(split(b"ab", b"ab"), None, "the same key");
        assert_eq!(split(b"a", b"ab"), Position::new(1, 0), "a prefix");
        assert_eq!(split(b"ab", b"a"), Position::new(1, 0), "a prefix");
        assert_eq!(split(&[0x80], &[0x00]), Position::new(0, 1), "first bit");
        assert_eq!(split(&[0x01], &[0x00]), Position::new(0, 8), "last bit");
        assert_eq!(split(b"", b"a"), Position::new(0, 0), "the empty key");
    }

    proptest! {
        /// Reading keys as bits keeps their order: two keys first differ
        /// at a bit where the smaller has a 0.
        #[test]
        fn bits_keep_the_order_of_keys(
            a in proptest::collection::vec(0u8..4, 0..5),
            b in proptest::collection::vec(0u8..4, 0..5),
        ) {
            match split(&a, &b) {
                None => prop_assert_eq!(&a, &b),
                Some(at) => {
                    let len = u32::try_from(a.len().max(b.len())).unwrap().checked_add(1).unwrap();
                    let (read_a, read_b) = (bits(&a, len), bits(&b, len));
                    let before = (0..len)
                        .flat_map(|byte| (0..=8).map(move |bit| Position::new(byte, bit).unwrap()))
                        .take_while(|position| *position < at)
                        .count();
                    prop_assert_eq!(&read_a[..before], &read_b[..before]);
                    let order = side(&a, at).cmp(&side(&b, at));
                    prop_assert_eq!(order, a.cmp(&b));
                    prop_assert_ne!(side(&a, at), side(&b, at));
                    let group = usize::try_from(at.byte()).unwrap().checked_mul(9).unwrap();
                    prop_assert_eq!(group.checked_add(usize::from(at.bit())), Some(before));
                }
            }
        }

        /// A key orders against a subtree as it orders against each of the
        /// subtree's keys, or cannot tell.
        #[test]
        fn a_key_orders_against_a_subtree_as_against_its_keys(
            key in proptest::collection::vec(0u8..4, 0..4),
            known in proptest::collection::vec(0u8..4, 0..4),
            hung in proptest::collection::vec(0u8..4, 0..4),
        ) {
            if let Some(at) = split(&known, &hung) {
                let order = against(&key, &known, at, side(&hung, at));
                if order != Ordering::Equal {
                    prop_assert_eq!(order, key.cmp(&hung));
                }
                if key == hung {
                    prop_assert_eq!(order, Ordering::Equal);
                }
            }
        }
    }
}
