//! The keys whose versions pages do not hold as they are.

use std::ops::Bound;

use oleaph_cow::{CowMap, HEAD, Pack, Parts, Range, Weigh, Weight};

use crate::state::medium::Versions;
use crate::state::medium::versions::Footprint;

/// What the pages hold under a key that changed since.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Held {
    /// Nothing is said of it yet.
    #[default]
    Unsaid,
    /// No such key.
    Nothing,
    /// Versions of these bytes, the last a value or a removal.
    Versions { live: Live, bytes: u64 },
}

/// Whether the last version pages hold of a key is a value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Live {
    Value,
    Removal,
}

impl Held {
    /// `versions` of `key`, none if there are none.
    pub(super) fn of(key: &[u8], versions: &Versions) -> Self {
        if versions.count() == 0 {
            return Self::Nothing;
        }
        Self::Versions {
            live: match versions.value() {
                Some(_) => Live::Value,
                None => Live::Removal,
            },
            bytes: Footprint::of(key, versions).bytes(),
        }
    }
}

/// It weighs what the pages count for its key: nothing where they hold no
/// such key.
impl Weigh for Held {
    fn weight(&self, _: &[u8]) -> Weight {
        match self {
            Self::Unsaid | Self::Nothing => Weight::ZERO,
            Self::Versions { live, bytes } => Weight::new(u64::from(*live == Live::Value), *bytes),
        }
    }
}

/// Bytes, and in the two bits past the most a key can take, what it is.
const LIVE: u64 = 1 << 63;
const HELD: u64 = 1 << 62;

impl Pack for Held {
    fn pack(&self) -> Option<Parts<'_>> {
        let packed = match self {
            Self::Unsaid => return None,
            Self::Nothing => 0,
            Self::Versions { live, bytes } => {
                let live = match live {
                    Live::Value => LIVE,
                    Live::Removal => 0,
                };
                live | HELD | (bytes & !(LIVE | HELD))
            }
        };
        Some((packed.to_le_bytes(), &[]))
    }

    fn unpack((packed, _): Parts<'_>) -> Self {
        let packed = u64::from_le_bytes(packed);
        if packed & HELD == 0 {
            return Self::Nothing;
        }
        Self::Versions {
            live: if packed & LIVE == 0 {
                Live::Removal
            } else {
                Live::Value
            },
            bytes: packed & !(LIVE | HELD),
        }
    }

    fn weight_of(parts: Parts<'_>, key: &[u8]) -> Weight {
        Self::unpack(parts).weight(key)
    }
}

const _: () = assert!(HEAD == size_of::<u64>(), "a count of bytes is a head");

/// The keys whose versions the pages do not hold as they are, each with
/// what they hold; and, while keys in memory alone are put in pages, every
/// one from a key on, of which the pages hold none.
#[derive(Debug, Clone, Default)]
pub(super) struct Changed {
    keys: CowMap<Held>,
    from: Option<Vec<u8>>,
}

impl Changed {
    /// Every key there is: the pages hold none.
    pub(super) fn all() -> Self {
        Self {
            keys: CowMap::default(),
            from: Some(Vec::new()),
        }
    }

    /// Notes that `key` changed, of which the pages hold `held` if it had
    /// not before.
    pub(super) fn mark(&mut self, key: &[u8], held: Held) {
        if !self.is_past(key) {
            self.keys.update(key, |kept| {
                if *kept == Held::Unsaid {
                    *kept = held;
                }
            });
        }
    }

    /// Whether `key` is among those of which the pages hold none yet.
    fn is_past(&self, key: &[u8]) -> bool {
        self.from.as_deref().is_some_and(|from| key >= from)
    }

    /// Whether `key` changed.
    pub(super) fn has(&self, key: &[u8]) -> bool {
        self.is_past(key) || self.keys.get(key).is_some()
    }

    /// The pages hold `key` as it is.
    pub(super) fn settled(&mut self, key: &[u8]) {
        let _held = self.keys.remove(key);
    }

    /// Where the keys start of which the pages hold none, while there are
    /// such.
    pub(super) fn from(&self) -> Option<&[u8]> {
        self.from.as_deref()
    }

    /// The pages hold the keys before `from`, or with `None` every one.
    pub(super) fn seeded(&mut self, from: Option<Vec<u8>>) {
        self.from = from;
    }

    /// About how many keys changed, besides those of which the pages hold
    /// none.
    pub(super) const fn len(&self) -> usize {
        self.keys.len()
    }

    /// The keys that changed between two bounds, besides those from
    /// [`Self::from`] on.
    pub(super) fn walk(
        &self,
        order: oleaph_codec::Order,
        (start, end): (Bound<&[u8]>, Bound<&[u8]>),
    ) -> Range<'_, Held> {
        self.keys.walk(order, start, end)
    }

    /// What the pages count for the keys that changed between two bounds.
    pub(super) fn weigh(&self, (start, end): (Bound<&[u8]>, Bound<&[u8]>)) -> Weight {
        self.keys.weigh(start, end)
    }

    /// Those at or after `at`, taken out.
    pub(super) fn split_off(&mut self, at: &[u8]) -> Self {
        let from = self.from.as_ref().map(|from| from.clone().max(at.to_vec()));
        // The keys past the first half's end are none of its own.
        self.from = self.from.take().filter(|from| from.as_slice() < at);
        Self {
            keys: self.keys.split_off(at),
            from,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Held, Live, Pack as _, Weigh as _, Weight};

    #[test]
    fn what_pages_hold_packs_and_weighs_the_same() {
        let held = |live| Held::Versions { live, bytes: 9 };
        for (held, weight) in [
            (Held::Nothing, Weight::ZERO),
            (held(Live::Value), Weight::new(1, 9)),
            (held(Live::Removal), Weight::new(0, 9)),
        ] {
            let parts = held.pack().unwrap();
            assert_eq!(Held::unpack(parts), held, "{held:?}");
            assert_eq!(held.weight(b"key"), weight, "{held:?}");
            assert_eq!(Held::weight_of(parts, b"key"), weight, "{held:?} packed");
        }
        assert_eq!(Held::Unsaid.pack(), None, "never kept");
    }
}
