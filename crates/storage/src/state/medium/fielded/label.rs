//! The labels of keys in the tree over a state.

use std::ops::Bound;

use oleaph_field::Bounds;

/// What the label of a key starts with, before the key itself: those of
/// other leaves of the tree start with another byte.
const KEY: u8 = b'k';

/// The label of `key`.
pub(super) fn label(key: &[u8]) -> Vec<u8> {
    [&[KEY][..], key].concat()
}

/// The labels of every key.
pub(super) fn labels() -> Bounds {
    let end = KEY.checked_add(1).map(|next| vec![next]);
    Bounds::new(vec![KEY], end)
}

/// The key whose label is `label`, unless it is another leaf's.
pub(super) fn key_of(label: &[u8]) -> Option<&[u8]> {
    label.strip_prefix(&[KEY])
}

/// Where the keys start whose labels are from `start` on: `None` when every
/// key's is before it.
pub(super) fn from(start: &[u8]) -> Option<Bound<&[u8]>> {
    match start.first() {
        Some(first) if *first > KEY => None,
        _ => Some(key_of(start).map_or(Bound::Unbounded, Bound::Included)),
    }
}

/// The keys whose labels are within `bounds`, which lie within [`labels`].
pub(super) fn keys(bounds: &Bounds) -> (Bound<&[u8]>, Bound<&[u8]>) {
    let start = key_of(bounds.start()).map_or(Bound::Unbounded, Bound::Included);
    let end = bounds.end().and_then(key_of);
    (start, end.map_or(Bound::Unbounded, Bound::Excluded))
}

#[cfg(test)]
mod tests {
    use std::ops::Bound;

    use super::{from, label};

    #[test]
    fn keys_start_past_the_labels_of_others() {
        assert_eq!(from(b""), Some(Bound::Unbounded), "all of them");
        assert_eq!(from(b"j9"), Some(Bound::Unbounded), "before any");
        assert_eq!(from(&label(b"a")), Some(Bound::Included(&b"a"[..])));
        assert_eq!(from(b"l"), None, "past them all");
    }
}
