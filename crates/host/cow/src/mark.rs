//! Sets of keys: maps of them that keep nothing under each.

use super::{CowMap, HEAD, Pack, Parts, Weigh, Weight};

/// That a key is of a set.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Mark;

impl Mark {
    /// Has `key` be of the set `marks`.
    pub fn set(marks: &mut CowMap<Self>, key: &[u8]) {
        marks.update(key, |_mark| {});
    }
}

impl Weigh for Mark {
    fn weight(&self, _key: &[u8]) -> Weight {
        Weight::new(1, 0)
    }
}

impl Pack for Mark {
    fn pack(&self) -> Option<Parts<'_>> {
        Some(([0; HEAD], &[]))
    }

    fn unpack(_nothing: Parts<'_>) -> Self {
        Self
    }

    fn weight_of(_nothing: Parts<'_>, key: &[u8]) -> Weight {
        Self.weight(key)
    }
}

#[cfg(test)]
mod tests {
    use super::{HEAD, Mark, Pack as _, Weigh as _, Weight};

    #[test]
    fn a_mark_takes_no_more_than_its_key() {
        assert_eq!(Mark.pack(), Some(([0; HEAD], [].as_slice())));
        assert_eq!(Mark::unpack(([0; HEAD], &[])), Mark);
        assert_eq!(Mark.weight(b"key"), Weight::new(1, 0), "one key");
        let parts = Mark.pack().unwrap();
        assert_eq!(Mark::weight_of(parts, b"key"), Weight::new(1, 0), "packed");
    }
}
