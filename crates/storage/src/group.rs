//! Keys grouped under a name: every key a name owns starts with the same
//! prefix, and no shard splits between them.
//!
//! ```text
//! MARK | name, each 0x00 written 0x00 0xFF | 0x00 0x01 | rest
//! ```
//!
//! The escape keeps the order of names, and no name's prefix starts
//! another's, whatever bytes follow it, so the keys of one name lie next
//! to each other and apart from every other name's. The Redis gateway writes every key so: the
//! name is a Redis key, and the rest says what part of it the key holds,
//! a string, a hash's head or one of its fields. [`crate::KvState`] splits a
//! shard only where a group begins ([`start`]), so the parts of a name
//! stay on one shard. A key that does not start with [`MARK`] belongs to
//! no group.
//!
//! ```
//! use oleaph_storage::group;
//!
//! let field = group::key(b"player:1", b"fgold");
//! assert_eq!(group::start(&field), Some(group::prefix(b"player:1").as_slice()));
//! assert_eq!(group::split(&field), Some((b"player:1".to_vec(), b"fgold".as_slice())));
//! assert_eq!(group::start(b"plain"), None);
//! ```

/// The first byte of every grouped key.
pub const MARK: u8 = 0xFF;

/// Starts an escape or the end of the name.
const ZERO: u8 = 0x00;

/// Follows a 0x00 that is part of the name.
const ESCAPED: u8 = 0xFF;

/// Follows the 0x00 that ends the name: below [`ESCAPED`] and every byte
/// a name goes on with, so a name sorts before the names it starts.
const ENDED: u8 = 0x01;

/// The prefix every key of `name` starts with: [`MARK`], the name
/// escaped, and its end.
#[must_use]
pub fn prefix(name: &[u8]) -> Vec<u8> {
    // Room for the mark and the end; a name with zeros grows it.
    let mut out = Vec::with_capacity(name.len().saturating_add(3));
    out.push(MARK);
    for &byte in name {
        out.push(byte);
        if byte == ZERO {
            out.push(ESCAPED);
        }
    }
    out.extend_from_slice(&[ZERO, ENDED]);
    out
}

/// The first key after every key of `name`.
#[must_use]
pub fn end(name: &[u8]) -> Vec<u8> {
    let mut out = prefix(name);
    if let Some(last) = out.last_mut() {
        *last = ENDED.saturating_add(1);
    }
    out
}

/// The key of `name` that holds `rest`.
#[must_use]
pub fn key(name: &[u8], rest: &[u8]) -> Vec<u8> {
    let mut out = prefix(name);
    out.extend_from_slice(rest);
    out
}

/// The prefix of the group `key` belongs to, which [`prefix`] gives for
/// its name; `None` for a key that belongs to none.
#[must_use]
pub fn start(key: &[u8]) -> Option<&[u8]> {
    let end = name_end(key)?;
    key.get(..end.checked_add(2)?)
}

/// The name `key` belongs to, and the rest of it; `None` for a key that
/// belongs to no group.
#[must_use]
pub fn split(key: &[u8]) -> Option<(Vec<u8>, &[u8])> {
    let end = name_end(key)?;
    let escaped = key.get(1..end)?;
    let mut name = Vec::with_capacity(escaped.len());
    let mut bytes = escaped.iter();
    while let Some(&byte) = bytes.next() {
        name.push(byte);
        if byte == ZERO {
            // `name_end` saw the escape that follows.
            let _escape = bytes.next();
        }
    }
    Some((name, key.get(end.checked_add(2)?..)?))
}

/// Where the name of `key` ends: the place of the 0x00 that ends it.
fn name_end(key: &[u8]) -> Option<usize> {
    let (&MARK, _) = key.split_first()? else {
        return None;
    };
    let mut at = 1;
    // Each turn moves past a byte of the name, or two for an escape.
    for _ in 0..key.len() {
        match (key.get(at)?, key.get(at.checked_add(1)?)?) {
            (&ZERO, &ESCAPED) => at = at.checked_add(2)?,
            (&ZERO, &ENDED) => return Some(at),
            (&ZERO, _) => return None,
            _ => at = at.checked_add(1)?,
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::{MARK, end, key, prefix, split, start};

    #[test]
    fn a_name_is_escaped_and_ended() {
        assert_eq!(prefix(b"a\0b"), [MARK, b'a', 0, 0xFF, b'b', 0, 1]);
        assert_eq!(prefix(b""), [MARK, 0, 1]);
        assert_eq!(key(b"k", b"s"), [MARK, b'k', 0, 1, b's']);
    }

    #[test]
    fn keys_without_the_mark_or_an_end_belong_to_no_group() {
        assert_eq!(start(b""), None, "empty");
        assert_eq!(start(b"k\0s"), None, "no mark");
        assert_eq!(start(&[MARK, b'k']), None, "no end");
        assert_eq!(start(&[MARK, b'k', 0]), None, "half an end");
        assert_eq!(start(&[MARK, b'k', 0, 0xFF]), None, "an escape is no end");
        assert_eq!(
            start(&[MARK, b'k', 0, 2, 0, 1]),
            None,
            "nor another byte, whatever follows"
        );
        assert_eq!(split(&[MARK]), None, "the mark alone");
    }

    proptest! {
        #[test]
        fn names_and_rests_come_back(name in proptest::collection::vec(any::<u8>(), 0..12),
                                     rest in proptest::collection::vec(any::<u8>(), 0..6)) {
            let key = key(&name, &rest);
            let prefix = prefix(&name);
            prop_assert_eq!(start(&key), Some(prefix.as_slice()));
            prop_assert_eq!(split(&key), Some((name, rest.as_slice())));
        }

        #[test]
        fn names_keep_their_order_and_their_keys_together(
            one in proptest::collection::vec(any::<u8>(), 0..8),
            other in proptest::collection::vec(any::<u8>(), 0..8),
            rest in proptest::collection::vec(any::<u8>(), 0..4),
        ) {
            prop_assume!(one != other);
            let (low, high) = if one < other { (one, other) } else { (other, one) };
            // Every key of the lower name sorts before the higher name's
            // prefix, whatever it holds after it.
            prop_assert!(key(&low, &rest) < prefix(&high));
            prop_assert!(!prefix(&high).starts_with(&prefix(&low)));
            // Every key of a name lies before its end, and the other
            // name's keys outside.
            prop_assert!(key(&low, &rest) < end(&low));
            prop_assert!(key(&high, &rest) >= end(&low) || key(&high, &rest) < prefix(&low));
            prop_assert!(key(&low, &rest) >= end(&high) || key(&low, &rest) < prefix(&high));
        }
    }
}
