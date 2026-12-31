//! The keys whose versions pages do not hold as they are.

use std::mem;
use std::ops::Bound;

use oleaph_cow::{CowMap, HEAD, Pack, Parts, Range, Weigh, Weight};

use crate::state::medium::versions::Footprint;
use crate::state::medium::{Memory, Versions};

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

/// It weighs the bytes and the value that the pages count for its key, none
/// where they hold no such key; and one key, as a map takes each to weigh.
impl Weigh for Held {
    fn weight(&self, _: &[u8]) -> Weight {
        match self {
            Self::Unsaid | Self::Nothing => Weight::new(0, 0),
            Self::Versions { live, bytes } => Weight::new(u64::from(*live == Live::Value), *bytes),
        }
    }
}

/// Bytes, and in the two bits past the most a key can take, what it is.
const LIVE: u64 = 1 << 63;
const HELD: u64 = 1 << 62;
/// Both.
const HELD_LIVE: u64 = 3 << 62;
/// The most bytes that fit below the two.
const MOST: u64 = HELD - 1;

impl Pack for Held {
    fn pack(&self) -> Option<Parts<'_>> {
        let packed = match self {
            Self::Unsaid => return None,
            Self::Nothing => 0,
            Self::Versions { live, bytes } => {
                let marks = match live {
                    Live::Value => HELD_LIVE,
                    Live::Removal => HELD,
                };
                marks.saturating_add((*bytes).min(MOST))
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
            bytes: packed & MOST,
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
    /// Those of the keys that the pages do hold as they are, since they
    /// took them with the last refresh.
    kept: CowMap<Held>,
    /// The keys that changed since the next refresh began, each with what
    /// its pages will hold.
    since: Option<CowMap<Held>>,
}

impl Changed {
    /// Every key of `memory`: the pages hold none. Where there is none, they
    /// hold all there is.
    pub(super) fn all(memory: &Memory) -> Self {
        Self {
            from: (memory.len() > 0).then(Vec::new),
            ..Self::default()
        }
    }

    /// Notes that `key` changed, of which the pages hold `held` if it had
    /// not before.
    pub(super) fn mark(&mut self, key: &[u8], held: Held) {
        if !self.is_past(key) {
            first(&mut self.keys, key, held);
        }
        if !self.kept.is_empty() {
            let _changed_again = self.kept.remove(key);
        }
        if let Some(since) = &mut self.since {
            first(since, key, held);
        }
    }

    /// A refresh of the pages begins: tells what changes from now on apart.
    pub(super) fn refresh(&mut self) {
        self.since = Some(CowMap::default());
    }

    /// How many keys changed since the refresh began, or since they were
    /// last [taken](Self::since).
    pub(super) fn since_len(&self) -> usize {
        self.since.as_ref().map_or(0, CowMap::len)
    }

    /// Those keys, noted anew from now on.
    pub(super) fn since(&mut self) -> Since {
        Since(self.since.replace(CowMap::default()).unwrap_or_default())
    }

    /// The pages are those of the last refresh now: they hold the keys as
    /// they were when it was taken, of those that had changed what `took`
    /// says. What it said before comes back.
    pub(super) fn adopt(&mut self, mut took: Took) -> Took {
        took.note(Since(self.since.take().unwrap_or_default()));
        self.from = None;
        Took {
            keys: mem::replace(&mut self.keys, took.keys),
            kept: mem::replace(&mut self.kept, took.kept),
            last: 0,
        }
    }

    /// Whether the pages hold `key` as it is, though it is among those that
    /// changed.
    pub(super) fn is_kept(&self, key: &[u8]) -> bool {
        self.kept.get(key).is_some()
    }

    /// The first `most` such keys.
    pub(super) fn kept(&self, most: usize) -> Vec<Vec<u8>> {
        let kept = self.kept.range(Bound::Unbounded, Bound::Unbounded);
        kept.take(most).map(|(key, _)| key.to_vec()).collect()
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
        if !self.kept.is_empty() {
            let _kept = self.kept.remove(key);
        }
    }

    /// Where the keys start of which the pages hold none, while there are
    /// such.
    pub(super) fn from(&self) -> Option<&[u8]> {
        self.from.as_deref()
    }

    /// About how many keys changed, those [kept](Self::kept) too, besides
    /// those from [`Self::from`] on.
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

    /// How many of the keys that changed between two bounds the pages hold:
    /// a walk over them.
    pub(super) fn held(&self, between: (Bound<&[u8]>, Bound<&[u8]>)) -> u64 {
        let changed = self.walk(oleaph_codec::Order::Ascending, between);
        let held = changed.filter(|(_, held)| *held.whole() != Held::Nothing);
        u64::try_from(held.count()).unwrap_or(u64::MAX)
    }

    /// The bytes and values that the pages count for the keys that changed
    /// between two bounds.
    pub(super) fn weigh(&self, (start, end): (Bound<&[u8]>, Bound<&[u8]>)) -> Weight {
        self.keys.weigh(start, end)
    }

    /// Those at or after `at`, taken out.
    pub(super) fn split_off(&mut self, at: &[u8]) -> Self {
        let above = self.from.as_ref().map(|from| from.clone().max(at.to_vec()));
        // The keys past the first half's end are none of its own.
        self.from = self.from.take().filter(|from| from.as_slice() < at);
        self.since = None;
        Self {
            keys: self.keys.split_off(at),
            from: above,
            kept: self.kept.split_off(at),
            since: None,
        }
    }
}

/// Keys that changed since a refresh of the pages began, each with what its
/// pages will hold.
#[derive(Debug)]
pub(super) struct Since(CowMap<Held>);

/// The keys that had changed when a refresh began, and those that changed
/// since: what [`Changed`] is to say of them once its pages are taken.
#[derive(Debug)]
pub(super) struct Took {
    /// Each with what the pages of the refresh hold of it.
    keys: CowMap<Held>,
    /// Those of them that the pages hold as they are.
    kept: CowMap<Held>,
    /// How many it noted last.
    last: usize,
}

impl Took {
    /// `kept` had changed, and the pages hold them as `kept` says.
    pub(super) fn new(kept: CowMap<Held>) -> Self {
        Self {
            keys: kept.clone(),
            kept,
            last: usize::MAX,
        }
    }

    /// How many keys it noted last, as many as can be if it noted none.
    pub(super) const fn last(&self) -> usize {
        self.last
    }

    /// Notes those that changed `since`: it holds what the pages had of a key
    /// it was told of before.
    pub(super) fn note(&mut self, since: Since) {
        self.last = since.0.len();
        for (key, held) in since.0.into_entries() {
            first(&mut self.keys, &key, held);
            let _changed_again = self.kept.remove(&key);
        }
    }
}

/// Notes in `keys` that the pages hold `held` of `key`, unless they say
/// already.
fn first(keys: &mut CowMap<Held>, key: &[u8], held: Held) {
    keys.update(key, |kept| {
        if *kept == Held::Unsaid {
            *kept = held;
        }
    });
}

#[cfg(test)]
mod tests {
    use std::ops::Bound;

    use super::{Changed, Held, Live, Memory, Pack as _, Took, Versions, Weigh as _, Weight};
    use crate::version::Version;

    #[test]
    fn keys_the_pages_hold_none_of_are_not_told_one_by_one() {
        let mut memory = Memory::default();
        let mut versions = Versions::default();
        versions.write(Version::new(1), Some([1].into()));
        memory.keep(b"a", versions);
        let mut low = Changed::all(&memory);
        low.mark(b"b", Held::Nothing);
        assert!(low.has(b"b"), "it changed");
        assert_eq!(low.len(), 0, "as all did");
        let mut high = low.split_off(b"m");
        assert_eq!(low.from(), Some(b"".as_slice()), "all below too");
        assert_eq!(high.from(), Some(b"m".as_slice()), "all from there on");
        assert!(!high.has(b"b") && high.has(b"m"), "but none before");
        let rest = high.split_off(b"m");
        assert_eq!(high.from(), None, "nothing is left of it");
        assert_eq!(rest.from(), Some(b"m".as_slice()), "it all went");
    }

    #[test]
    fn what_a_refresh_took_is_kept_unless_it_changed_since() {
        let mut changed = Changed::default();
        changed.mark(b"a", Held::Nothing);
        changed.mark(b"b", Held::Nothing);
        let took = changed.keys.clone();
        changed.refresh();
        changed.mark(b"b", Held::Nothing);
        let _before = changed.adopt(Took::new(took));
        assert!(changed.has(b"a") && changed.has(b"b"), "{changed:?}");
        assert!(changed.is_kept(b"a"), "the pages hold it");
        assert!(!changed.is_kept(b"b"), "but this one as it was");
    }

    #[test]
    fn what_changed_is_split_with_the_keys() {
        let mut low = Changed::default();
        low.mark(b"b", Held::Nothing);
        low.mark(b"n", Held::Nothing);
        let high = low.split_off(b"m");
        assert!(low.has(b"b") && !low.has(b"n"), "{low:?}");
        assert!(high.has(b"n") && !high.has(b"b"), "{high:?}");
    }

    /// A key that the pages hold nothing of is one more among those that
    /// changed all the same, and is told apart once it changes again.
    #[test]
    fn keys_that_pages_hold_nothing_of_count_after_a_split() {
        let mut low = Changed::default();
        for key in [b"a", b"b", b"n"] {
            low.mark(key, Held::Nothing);
        }
        let took = low.keys.clone();
        low.refresh();
        let _before = low.adopt(Took::new(took));
        let everywhere = (Bound::Unbounded, Bound::Unbounded);
        let high = low.split_off(b"m");
        assert_eq!((low.len(), high.len()), (2, 1));
        assert_eq!(low.held(everywhere), 0, "the pages hold none");
        low.mark(b"a", Held::Nothing);
        assert!(!low.is_kept(b"a"), "the pages hold it as it was");
        assert!(low.is_kept(b"b"), "this one as it is");
        let versions = Held::Versions {
            live: Live::Removal,
            bytes: 1,
        };
        low.mark(b"c", versions);
        assert_eq!(low.held(everywhere), 1, "the one they hold");
    }

    #[test]
    fn what_pages_hold_packs_and_weighs_the_same() {
        let versions = |live| Held::Versions { live, bytes: 9 };
        for (held, weight) in [
            (Held::Nothing, Weight::new(0, 0)),
            (versions(Live::Value), Weight::new(1, 9)),
            (versions(Live::Removal), Weight::new(0, 9)),
        ] {
            let parts = held.pack().unwrap();
            assert_eq!(Held::unpack(parts), held, "{held:?}");
            assert_eq!(held.weight(b"key"), weight, "{held:?}");
            assert_eq!(Held::weight_of(parts, b"key"), weight, "{held:?} packed");
        }
        assert_eq!(Held::Unsaid.pack(), None, "never kept");
    }
}
