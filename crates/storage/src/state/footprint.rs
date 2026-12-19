//! How much a state's keys take: what decides when a shard splits, and
//! where.

use oleaph_tree::Tally;

use super::Versions;

/// The bytes a state's keys take as [`KvState::encode`] writes them.
///
/// It counts each key with every version of its value the state still
/// keeps, removals included. The snapshot of a shard is about this large,
/// and so is the shard in memory.
///
/// [`KvState::encode`]: super::KvState::encode
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Footprint(u64);

impl Footprint {
    /// Nothing at all.
    pub const ZERO: Self = Self(0);

    /// A footprint of `bytes`.
    #[must_use]
    pub const fn new(bytes: u64) -> Self {
        Self(bytes)
    }

    /// The bytes.
    #[must_use]
    pub const fn bytes(self) -> u64 {
        self.0
    }

    /// The footprint of one key and its history, as it is encoded: the
    /// length prefixed key, the count of versions, and each version with
    /// its tag and, unless it is a removal, its length prefixed value.
    ///
    /// The history keeps what its versions take as they change, so this
    /// does not walk them: a key written often keeps thousands.
    pub(super) fn of(key: &[u8], history: &Versions) -> Self {
        Self(
            prefixed(key.len())
                .saturating_add(history.1)
                .saturating_add(COUNT),
        )
    }

    /// The bytes of one version holding `value`, or a removal: the
    /// version, its tag and the length prefixed value.
    pub(super) fn of_version(value: Option<&Vec<u8>>) -> u64 {
        let value = value.map_or(0, |value| prefixed(value.len()));
        VERSION.saturating_add(TAG).saturating_add(value)
    }

    /// The bytes of `versions`, as [`Footprint::of_version`] counts each.
    pub(super) fn of_versions<'a>(
        versions: impl IntoIterator<Item = &'a (crate::Version, Option<Vec<u8>>)>,
    ) -> u64 {
        versions
            .into_iter()
            .map(|(_, value)| Self::of_version(value.as_ref()))
            .fold(0, u64::saturating_add)
    }

    /// The footprint of one key and its value as a parcel holds them: the
    /// length prefixed key and the length prefixed value.
    pub(super) fn of_entry(key: &[u8], value: &[u8]) -> Self {
        Self(prefixed(key.len()).saturating_add(prefixed(value.len())))
    }

    /// The footprint of keys whose bytes and encoded versions `tally`
    /// counts: each key adds its length prefix.
    pub(super) const fn of_tally(tally: Tally) -> Self {
        Self(
            tally
                .bytes()
                .saturating_add(tally.count().saturating_mul(COUNT)),
        )
    }

    pub(super) const fn saturating_add(self, other: Self) -> Self {
        Self(self.0.saturating_add(other.0))
    }

    pub(super) const fn saturating_sub(self, other: Self) -> Self {
        Self(self.0.saturating_sub(other.0))
    }
}

/// The bytes of a length prefix, and of the count of a key's versions.
const COUNT: u64 = 4;
/// The bytes of a version.
const VERSION: u64 = 8;
/// The bytes of the tag that tells a value from a removal.
const TAG: u64 = 1;

/// `len` bytes after their length prefix.
fn prefixed(len: usize) -> u64 {
    u64::try_from(len).map_or(u64::MAX, |len| len.saturating_add(COUNT))
}

#[cfg(test)]
mod tests {
    use crate::Sure;
    use std::borrow::Cow;

    use proptest::prelude::*;

    use super::Footprint;
    use crate::command::Command;
    use crate::command::batch::WriteBatch;
    use crate::group;
    use crate::state::KvState;
    use crate::version::Version;

    fn encoded(state: &KvState) -> u64 {
        let mut out = Vec::new();
        state.encode(&mut out).unwrap();
        u64::try_from(out.len()).unwrap()
    }

    fn written(writes: &[(u8, Option<usize>)]) -> KvState {
        let mut state = KvState::default();
        for (step, (key, value)) in (1..).zip(writes) {
            let batch = value.map_or_else(
                || WriteBatch::new().delete([*key]),
                |len| WriteBatch::new().put([*key], vec![0; len]),
            );
            let _outcome = state.apply(Version::new(step), Command::Kv(batch)).sure();
        }
        state
    }

    #[test]
    fn a_footprint_counts_every_kept_version() {
        assert_eq!(
            KvState::default().footprint().sure(),
            Footprint::ZERO,
            "empty"
        );
        // Key: 4 + 1, count 4, then 8 + 1 + 4 + 1 + 3, the value stored
        // lasting, and 8 + 1 for the removal.
        let state = written(&[(1, Some(3)), (1, None)]);
        assert_eq!(
            state.footprint().sure(),
            Footprint::new(5 + 4 + 17 + 9),
            "a key"
        );
        assert_eq!(Footprint::new(7).bytes(), 7, "bytes");
    }

    #[test]
    fn the_middle_cuts_the_footprint_in_halves() {
        assert_eq!(KvState::default().middle().sure(), None, "empty");
        assert_eq!(written(&[(1, Some(9))]).middle().sure(), None, "one key");
        let even = written(&[(1, Some(9)), (2, Some(9)), (3, Some(9)), (4, Some(9))]);
        assert_eq!(
            even.middle().sure().as_deref(),
            Some([3].as_slice()),
            "even"
        );
        let heavy_last = written(&[(1, Some(1)), (2, Some(1)), (3, Some(90))]);
        assert_eq!(
            heavy_last.middle().sure().as_deref(),
            Some([3].as_slice()),
            "the last key"
        );
        let heavy_first = written(&[(1, Some(90)), (2, Some(1)), (3, Some(1))]);
        assert_eq!(
            heavy_first.middle().sure().as_deref(),
            Some([2].as_slice()),
            "the first key"
        );
    }

    #[test]
    fn the_middle_keeps_a_slot_whole() {
        let put = |state: &mut KvState, step, key: Vec<u8>, len| {
            let batch = WriteBatch::new().put(key, vec![0; len]);
            let _outcome = state.apply(Version::new(step), Command::Kv(batch)).sure();
        };
        // "b" falls in slot 3300 and "a" in 15495. The middle falls among
        // the fields of "a": the split moves to where its slot begins.
        let mut state = KvState::default();
        put(&mut state, 1, group::key(b"b", b"s"), 10);
        put(&mut state, 2, group::key(b"a", b"h"), 1);
        put(&mut state, 3, group::key(b"a", b"f1"), 10);
        put(&mut state, 4, group::key(b"a", b"f2"), 10);
        put(&mut state, 5, group::key(b"a", b"f3"), 10);
        assert_eq!(
            state.middle().sure().as_deref(),
            Some(group::Slot::of(b"a").start().as_slice()),
            "where the slot of a begins"
        );
        // A slot alone does not split, whatever names it holds.
        let mut alone = KvState::default();
        put(&mut alone, 1, group::key(b"{a}1", b"f1"), 10);
        put(&mut alone, 2, group::key(b"{a}2", b"f2"), 10);
        put(&mut alone, 3, group::key(b"{a}3", b"f3"), 10);
        assert_eq!(alone.middle().sure(), None, "nothing before the slot");
    }

    #[test]
    fn the_middle_keeps_an_apps_plot_whole() {
        let put = |state: &mut KvState, step, key: Vec<u8>, len| {
            let batch = WriteBatch::new().put(key, vec![0; len]);
            let _outcome = state.apply(Version::new(step), Command::Kv(batch)).sure();
        };
        let plotted =
            |plot: &[u8], rest: &[u8]| [b"app/shop/".as_slice(), &group::plot(plot), rest].concat();
        // The middle falls among the keys of the plot "b": the split moves
        // to where the plot begins.
        let mut state = KvState::default();
        put(&mut state, 1, plotted(b"a", b"x"), 10);
        put(&mut state, 2, plotted(b"b", b"h"), 1);
        put(&mut state, 3, plotted(b"b", b"f1"), 10);
        put(&mut state, 4, plotted(b"b", b"f2"), 10);
        put(&mut state, 5, plotted(b"b", b"f3"), 10);
        assert_eq!(
            state.middle().sure().as_deref(),
            Some(plotted(b"b", b"").as_slice()),
            "where the plot b begins"
        );
        // A plot alone does not split, whatever keys it holds.
        let mut alone = KvState::default();
        put(&mut alone, 1, plotted(b"a", b"1"), 10);
        put(&mut alone, 2, plotted(b"a", b"2"), 10);
        put(&mut alone, 3, plotted(b"a", b"3"), 10);
        assert_eq!(alone.middle().sure(), None, "nothing before the plot");
        // Keys of the space outside its plots split as any key does.
        let mut loose = KvState::default();
        put(&mut loose, 1, b"app/shop/1".to_vec(), 10);
        put(&mut loose, 2, b"app/shop/2".to_vec(), 10);
        put(&mut loose, 3, b"app/shop/3".to_vec(), 10);
        assert_eq!(
            loose.middle().sure().as_deref(),
            Some(b"app/shop/3".as_slice())
        );
    }

    fn writes() -> impl Strategy<Value = Vec<(u8, Option<usize>)>> {
        proptest::collection::vec((0_u8..8, proptest::option::of(0_usize..40)), 0..24)
    }

    proptest! {
        #[test]
        fn a_footprint_is_the_encoded_keys(writes in writes()) {
            let state = written(&writes);
            let empty = KvState::new(state.retention());
            let header = encoded(&empty);
            prop_assert_eq!(state.footprint().sure().bytes(), encoded(&state).checked_sub(header).unwrap());
        }

        #[test]
        fn the_tallies_match_a_walk_of_every_key(writes in writes()) {
            use crate::state::medium::{Keys as _, middle_of_all};
            let state = written(&writes);
            let keys = &state.keys;
            let newest = state.version;
            let mut walked = Footprint::ZERO;
            for record in keys.range(std::ops::Bound::Unbounded, std::ops::Bound::Unbounded, newest) {
                let (key, versions) = record.sure();
                walked = walked.saturating_add(Footprint::of(&key, &versions));
            }
            prop_assert_eq!(keys.footprint(newest).sure(), walked);
            prop_assert_eq!(keys.middle(newest).sure(), middle_of_all(keys, newest).sure());
        }

        #[test]
        fn the_middle_leaves_keys_on_both_sides(writes in writes()) {
            let state = written(&writes);
            let keys: Vec<Cow<'_, [u8]>> = state.keys().map(Sure::sure).collect();
            match state.middle().sure() {
                None => prop_assert!(keys.len() < 2),
                Some(middle) => {
                    prop_assert!(keys.first().is_some_and(|first| *first < middle));
                    prop_assert!(keys.contains(&middle));
                }
            }
        }

        #[test]
        fn no_other_key_cuts_more_evenly_on_the_heavy_side(writes in writes()) {
            let state = written(&writes);
            let Some(middle) = state.middle().sure() else { return Ok(()) };
            let total = state.footprint().sure().bytes();
            let left = |at: &[u8]| -> u64 {
                let mut left = state.clone();
                let _right = left.split_off(at, crate::Memory::default()).sure();
                left.footprint().sure().bytes()
            };
            let cut = left(&middle);
            // The left side holds at least half, unless the last key
            // alone holds more; and the key before holds less than half.
            let last = state.keys().map(Sure::sure).last();
            prop_assert!(cut.saturating_mul(2) >= total || Some(&middle) == last.as_ref());
            let before = state.keys().map(Sure::sure).take_while(|key| *key < middle).last();
            if let Some(before) = before.filter(|key| Some(key) != state.keys().map(Sure::sure).next().as_ref()) {
                prop_assert!(left(&before).saturating_mul(2) < total);
            }
        }
    }
}
