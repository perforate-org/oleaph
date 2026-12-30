//! The labels of keys in the tree over a state.

use std::ops::Bound;

use oleaph_field::{Bounds, Naming};

use crate::state::Version;
use crate::state::medium::leaf::named;
use crate::state::medium::versions::Stored;

/// How the tree over a state names the versions of a key: by its leaf. They
/// are dated by when they are [due](crate::state::Versions::due).
pub(super) const NAMING: Naming =
    Naming::new(named).dated(|content| Stored::due(content).map(Version::get));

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

/// The keys whose labels are within `bounds`, which lie within [`labels`].
pub(super) fn keys(bounds: &Bounds) -> (Bound<&[u8]>, Bound<&[u8]>) {
    let start = key_of(bounds.start()).map_or(Bound::Unbounded, Bound::Included);
    let end = bounds.end().and_then(key_of);
    (start, end.map_or(Bound::Unbounded, Bound::Excluded))
}
