//! Keys as strings of bits, so that a binary tree can branch on them.
//!
//! A key's bits are its bytes, each led by a bit that says a byte follows:
//! `1` and the byte's eight bits, most significant first, for each byte,
//! then `0`s for ever. Reading keys this way keeps their order (a key
//! comes before every longer key it begins, since `0` comes before `1`),
//! and no key's bits begin another's, so any two keys differ at some
//! [`Position`].

use std::cmp::Ordering;

/// A place in a key's bits: in the group of the `byte`-th byte, the bit
/// that says a byte follows (`bit` 0) or one of the byte's own bits
/// (`bit` 1 to 8, the most significant first). Positions order as the
/// bits they name do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct Position {
    byte: u32,
    bit: u8,
}

impl Position {
    /// The bit `bit` of the group of byte `byte`, if there is one.
    pub(crate) const fn new(byte: u32, bit: u8) -> Option<Self> {
        if bit <= 8 {
            Some(Self { byte, bit })
        } else {
            None
        }
    }

    /// The byte whose group it is in.
    pub(crate) const fn byte(self) -> u32 {
        self.byte
    }

    /// The bit within the group: 0 says a byte follows.
    pub(crate) const fn bit(self) -> u8 {
        self.bit
    }
}

/// Which way a tree branches at a bit: the keys with a `0` there go left.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Side {
    Left,
    Right,
}

impl Side {
    /// The other side.
    pub(crate) const fn other(self) -> Self {
        match self {
            Self::Left => Self::Right,
            Self::Right => Self::Left,
        }
    }
}

/// The bit of `key` at `at`: the side of a branch at `at` it goes to.
pub(crate) fn side(key: &[u8], at: Position) -> Side {
    let byte = usize::try_from(at.byte)
        .ok()
        .and_then(|index| key.get(index));
    let set = match (byte, at.bit.checked_sub(1)) {
        (None, _) => false,
        (Some(_), None) => true,
        (Some(byte), Some(shift)) => byte.checked_shl(u32::from(shift)).unwrap_or(0) & 0x80 != 0,
    };
    if set { Side::Right } else { Side::Left }
}

/// The first position at which `a` and `b` differ, unless they are the
/// same key.
pub(crate) fn split(a: &[u8], b: &[u8]) -> Option<Position> {
    let same = a.iter().zip(b).take_while(|(x, y)| x == y).count();
    let byte = u32::try_from(same).ok()?;
    match (a.get(same), b.get(same)) {
        (None, None) => None,
        (Some(_), None) | (None, Some(_)) => Position::new(byte, 0),
        (Some(x), Some(y)) => {
            let leading = u8::try_from((x ^ y).leading_zeros()).ok()?;
            Position::new(byte, leading.checked_add(1)?)
        }
    }
}

/// How `key` orders against every key of a subtree that hangs on the
/// `side` of a branch at `at`, under which `known` is a key on the other
/// side: those keys share `known`'s bits before `at`.
///
/// [`Ordering::Equal`] when that cannot tell: `key` begins as they do.
pub(crate) fn against(key: &[u8], known: &[u8], at: Position, hung: Side) -> Ordering {
    match split(key, known) {
        Some(differ) if differ < at => match side(key, differ) {
            Side::Left => Ordering::Less,
            Side::Right => Ordering::Greater,
        },
        Some(_) | None => side(key, at).cmp(&hung),
    }
}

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
