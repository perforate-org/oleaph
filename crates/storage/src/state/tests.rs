#![expect(
    clippy::shadow_unrelated,
    reason = "test code: each step names its outcome"
)]

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroU64;
use std::ops::Bound::{self, Excluded, Included, Unbounded};

use proptest::prelude::*;

use super::{
    Adopted, AnyMedium, Budget, Cut, Entry, HistoryLimit, Keeping, KvState, KvStateOn, Layering,
    Medium, Memory, Noted, Paged, PagedCheckpoint, PagedState, Spans, Sure, Versions, View,
};
use super::{History, Record};
use crate::across::{Deadline, Moments};
use crate::command::Command;
use crate::command::script::{Script, Watch, When};
use crate::command::txn::{KeyRange, ReadSet, Transaction, WriteBatch};
use crate::outcome::{Abort, Outcome, Stale};
use crate::outcome::{Answer, Failure};
use crate::span::SpaceId;
use crate::version::{Retention, Unreadable, Version};
use oleaph_codec::{DecodeError, Order, Reader};

#[test]
fn a_script_reads_the_newest_keys_of_a_state() {
    use crate::command::script::Holding;
    let state = state();
    let all = Holding::keys_between(&mut &state, Unbounded, Unbounded).sure();
    assert_eq!(all, [b"a", b"c"]);
    let from = Holding::keys_between(&mut &state, Included(b"b"), Unbounded).sure();
    assert_eq!(from, [b"c"]);
}

#[test]
fn a_script_reads_a_view_as_the_keys_of_its_version() {
    use crate::command::script::Holding as _;
    let state = state();
    let all = (Unbounded, Unbounded);
    let held = |at: u64, key: &[u8]| {
        let mut view = state.view(Version::new(at)).unwrap();
        view.held(key).sure().map(|(value, _lasting)| value)
    };
    assert_eq!(held(1, b"a"), Some(b"1".to_vec()));
    assert_eq!(held(2, b"a"), Some(b"9".to_vec()));
    assert_eq!(held(2, b"b"), None, "removed");
    for (at, keys) in [(1, vec!["a", "b", "c"]), (2, vec!["a", "c"])] {
        let mut view = state.view(Version::new(at)).unwrap();
        let keys: Vec<_> = keys
            .into_iter()
            .map(|key| key.as_bytes().to_vec())
            .collect();
        assert_eq!(view.keys_between(all.0, all.1).sure(), keys, "at {at}");
        let count = u64::try_from(keys.len()).unwrap();
        assert_eq!(view.count_between(all.0, all.1).sure(), count);
        for (index, key) in (0_u64..).zip(&keys) {
            let nth = view.nth_between(all.0, all.1, index).sure();
            assert_eq!(nth.as_ref(), Some(key), "at {at}, {index}");
        }
        assert_eq!(view.nth_between(all.0, all.1, count).sure(), None);
        for skip in 0..=count {
            let some = view.some_between(all.0, all.1, skip, 2).sure();
            let skip = usize::try_from(skip).unwrap();
            let expected: Vec<_> = keys.iter().skip(skip).take(2).cloned().collect();
            assert_eq!(some, expected, "at {at}, after {skip}");
        }
        for take in 0..=4_usize {
            let asked = u64::try_from(take).unwrap();
            let mut first = |order| view.first_between(order, all, asked).sure();
            let expected: Vec<_> = keys.iter().take(take).cloned().collect();
            assert_eq!(first(Order::Ascending), expected, "at {at}, {take}");
            let expected: Vec<_> = keys.iter().rev().take(take).cloned().collect();
            assert_eq!(first(Order::Descending), expected, "at {at}, {take}");
        }
    }
    let mut newest = &state;
    assert_eq!(
        newest.first_between(Order::Descending, all, 1).sure(),
        [b"c"]
    );
    let two = newest.first_between(Order::Ascending, all, 9).sure();
    assert_eq!(two, [b"a", b"c"], "without the one removed");
}

fn state() -> KvState {
    let mut state = KvState::default();
    let _first = state.apply(
        Version::new(1),
        Command::Kv(WriteBatch::new().put("a", "1").put("b", "2").put("c", "3")),
    );
    let _second = state.apply(
        Version::new(2),
        Command::Kv(WriteBatch::new().delete("b").put("a", "9")),
    );
    state
}

fn keys<'a>(entries: impl Iterator<Item = (Cow<'a, [u8]>, Cow<'a, [u8]>)>) -> Vec<Vec<u8>> {
    entries.map(|(key, _)| key.into_owned()).collect()
}

fn retention(versions: u64) -> Retention {
    Retention::new(NonZeroU64::new(versions).unwrap())
}

fn reading(keys: &[&[u8]], ranges: Vec<KeyRange>) -> ReadSet {
    let keys = keys.iter().map(|key| key.to_vec()).collect();
    ReadSet::new(keys, ranges)
}

fn transaction(read_at: u64, reads: ReadSet, writes: WriteBatch) -> Command {
    Command::Txn(Transaction::new(Version::new(read_at), reads, writes))
}

fn roundtrip(state: &KvState) -> Option<KvState> {
    let mut out = Vec::new();
    state.encode(&mut out).ok()?;
    let mut reader = Reader::new(&out);
    let decoded = KvState::decode(&mut reader).ok()?;
    reader.finish().ok()?;
    Some(decoded)
}

/// A key's versions, oldest first, and the tag of each.
type Written<'a> = &'a [(u64, u8)];

#[test]
fn batches_apply_in_order() {
    let state = state();
    assert_eq!(state.version(), Version::new(2), "version");
    assert_eq!(
        state.get(b"a").sure().as_deref(),
        Some(b"9".as_slice()),
        "overwritten"
    );
    assert_eq!(state.get(b"b").sure(), None, "deleted");
    assert_eq!(
        (state.len().sure(), state.is_empty().sure()),
        (2, false),
        "size"
    );
    assert!(KvState::default().is_empty().sure(), "empty");
}

#[test]
fn older_versions_read_as_they_were() {
    let state = state();
    let before = state.view(Version::new(1)).unwrap();
    assert_eq!(before.at(), Version::new(1), "at");
    assert_eq!(
        before.get(b"a").sure().as_deref(),
        Some(b"1".as_slice()),
        "old value"
    );
    assert_eq!(
        before.get(b"b").sure().as_deref(),
        Some(b"2".as_slice()),
        "not yet deleted"
    );
    assert_eq!(
        keys(before.range(Unbounded, Unbounded).map(Sure::sure)).len(),
        3,
        "all three"
    );
    let empty = state.view(Version::ZERO).unwrap();
    assert_eq!(empty.get(b"a").sure(), None, "before every write");
    assert_eq!(
        state.view(Version::new(3)).map(View::at),
        Err(Unreadable::Ahead {
            at: Version::new(3),
            newest: Version::new(2)
        }),
        "ahead"
    );
}

#[test]
fn a_batch_that_writes_a_key_twice_keeps_the_last_write() {
    let mut state = KvState::default();
    let outcome = state
        .apply(
            Version::new(1),
            Command::Kv(WriteBatch::new().put("k", "1").delete("k").put("j", "1")),
        )
        .sure();
    assert_eq!(outcome, Outcome::Committed(Version::new(1)), "committed");
    assert_eq!(state.get(b"k").sure(), None, "last write");
    assert_eq!(
        state.get(b"j").sure().as_deref(),
        Some(b"1".as_slice()),
        "other key"
    );
}

#[test]
fn ranges_follow_their_bounds() {
    let state = state();
    assert_eq!(
        keys(state.range(Unbounded, Unbounded).map(Sure::sure)),
        [b"a", b"c"],
        "all"
    );
    assert_eq!(
        keys(state.range(Excluded(b"a"), Unbounded).map(Sure::sure)),
        [b"c"],
        "after a"
    );
    assert_eq!(
        keys(state.range(Included(b"a"), Excluded(b"c")).map(Sure::sure)),
        [b"a"],
        "half open"
    );
    assert_eq!(
        keys(state.range(Included(b"c"), Included(b"a")).map(Sure::sure)),
        Vec::<&[u8]>::new(),
        "reversed"
    );
    assert_eq!(
        keys(state.range(Excluded(b"a"), Excluded(b"a")).map(Sure::sure)),
        Vec::<&[u8]>::new(),
        "empty"
    );
    assert_eq!(
        keys(state.range(Included(b"a"), Excluded(b"a")).map(Sure::sure)),
        Vec::<&[u8]>::new(),
        "empty half open"
    );
}

#[test]
fn a_transaction_commits_when_nothing_it_read_changed() {
    let mut state = state();
    let reads = reading(&[b"c"], vec![KeyRange::new(Included(b"d"), Unbounded)]);
    let outcome = state
        .apply(
            Version::new(3),
            transaction(1, reads, WriteBatch::new().put("d", "4")),
        )
        .sure();
    assert_eq!(outcome, Outcome::Committed(Version::new(3)), "committed");
    assert_eq!(
        state.get(b"d").sure().as_deref(),
        Some(b"4".as_slice()),
        "written"
    );
}

//= docs/architecture.md#transactions
//# it checks whether anything read was written since, and commits or aborts
#[test]
fn a_transaction_aborts_when_a_key_it_read_changed() {
    let mut state = state();
    let before = state.clone();
    let outcome = state
        .apply(
            Version::new(3),
            transaction(
                1,
                reading(&[b"c", b"b"], Vec::new()),
                WriteBatch::new().put("d", "4"),
            ),
        )
        .sure();
    assert_eq!(
        outcome,
        Outcome::Aborted(Abort::Conflict {
            key: b"b".to_vec(),
            version: Version::new(2)
        }),
        "the removal of b conflicts"
    );
    assert_eq!(state, before, "nothing written, version unchanged");
}

//= docs/architecture.md#transactions
//# it checks whether anything read was written since, and commits or aborts
#[test]
fn a_transaction_aborts_when_a_key_appears_in_a_range_it_scanned() {
    let mut state = state();
    let _insert = state
        .apply(
            Version::new(3),
            Command::Kv(WriteBatch::new().put("bb", "new")),
        )
        .sure();
    let scanned = vec![KeyRange::new(Excluded(b"a"), Excluded(b"c"))];
    let outcome = state
        .apply(
            Version::new(4),
            transaction(2, reading(&[], scanned), WriteBatch::new().put("z", "1")),
        )
        .sure();
    assert_eq!(
        outcome,
        Outcome::Aborted(Abort::Conflict {
            key: b"bb".to_vec(),
            version: Version::new(3)
        }),
        "phantom"
    );
    let reversed = vec![KeyRange::new(Included(b"c"), Included(b"a"))];
    let outcome = state
        .apply(
            Version::new(4),
            transaction(2, reading(&[], reversed), WriteBatch::new().put("z", "1")),
        )
        .sure();
    assert_eq!(outcome, Outcome::Committed(Version::new(4)), "empty range");
}

#[test]
fn a_transaction_aborts_when_its_read_version_is_unreadable() {
    let mut state = KvState::new(retention(2));
    for version in 1..=5 {
        let _write = state
            .apply(
                Version::new(version),
                Command::Kv(WriteBatch::new().put("k", version.to_le_bytes())),
            )
            .sure();
    }
    assert_eq!(state.horizon(), Version::new(3), "horizon");
    let outcome = state
        .apply(
            Version::new(6),
            transaction(2, ReadSet::default(), WriteBatch::new().put("j", "1")),
        )
        .sure();
    assert_eq!(
        outcome,
        Outcome::Aborted(Abort::Unreadable(Unreadable::Forgotten {
            at: Version::new(2),
            horizon: Version::new(3)
        })),
        "forgotten"
    );
    let outcome = state
        .apply(
            Version::new(6),
            transaction(9, ReadSet::default(), WriteBatch::new().put("j", "1")),
        )
        .sure();
    assert_eq!(
        outcome,
        Outcome::Aborted(Abort::Unreadable(Unreadable::Ahead {
            at: Version::new(9),
            newest: Version::new(5)
        })),
        "ahead"
    );
    assert!(state.view(Version::new(2)).is_err(), "forgotten view");
    assert_eq!(
        state
            .view(Version::new(3))
            .unwrap()
            .get(b"k")
            .sure()
            .as_deref(),
        Some(3_u64.to_le_bytes().as_slice()),
        "the horizon reads as it was"
    );
}

#[test]
fn old_versions_and_removed_keys_are_forgotten() {
    let mut state = KvState::new(retention(2));
    let _put = state
        .apply(
            Version::new(1),
            Command::Kv(WriteBatch::new().put("k", "1")),
        )
        .sure();
    let _delete = state
        .apply(Version::new(2), Command::Kv(WriteBatch::new().delete("k")))
        .sure();
    for version in 3..=6 {
        let _other = state
            .apply(
                Version::new(version),
                Command::Kv(WriteBatch::new().put("other", "x")),
            )
            .sure();
    }
    assert!(state.versions(b"k").sure().is_none(), "removed key swept");
    let history = state.versions(b"other").sure().unwrap();
    assert_eq!(history.at(Version::new(3)), None, "behind the horizon");
    assert!(history.at(Version::new(4)).is_some(), "what it sees");
}

#[test]
fn untouched_keys_are_swept_once_the_horizon_passes_them() {
    let mut state = KvState::new(retention(3));
    let _put = state
        .apply(
            Version::new(1),
            Command::Kv(WriteBatch::new().put("k", "1")),
        )
        .sure();
    let _delete = state
        .apply(Version::new(2), Command::Kv(WriteBatch::new().delete("k")))
        .sure();
    let swept = |state: &KvState| state.versions(b"k").sure().is_none();
    for version in 3..=4 {
        let _other = state
            .apply(
                Version::new(version),
                Command::Kv(WriteBatch::new().put("other", "x")),
            )
            .sure();
    }
    assert_eq!(state.horizon(), Version::new(1), "the removal is ahead");
    assert!(!swept(&state), "not swept while a read sees the value");
    let _next = state
        .apply(
            Version::new(5),
            Command::Kv(WriteBatch::new().put("other", "y")),
        )
        .sure();
    assert!(swept(&state), "swept once the horizon reached the removal");
}

/// What several commands owe is forgotten at once, and comes to what
/// forgetting after each of them would have.
#[test]
fn what_is_owed_is_forgotten_once_for_several_commands() {
    let mut each = KvState::new(retention(3));
    let mut owing = each.clone();
    let mut owed = Vec::new();
    for version in 1..=5 {
        let writes = match version {
            1 => WriteBatch::new().put("k", "1"),
            2 => WriteBatch::new().delete("k"),
            _ => WriteBatch::new().put("other", "x"),
        };
        let command = Command::Kv(writes);
        let stamp = (Version::new(version), Deadline::ZERO);
        let expected = each.apply(stamp.0, command.clone()).sure();
        let outcome = owing.apply_owing(stamp, command, |_| {}).sure();
        assert_eq!(outcome, expected, "version {version}");
    }
    assert!(owing.versions(b"k").sure().is_some(), "still owed");
    owing
        .forget_owed(|noted| owed.push(format!("{noted:?}")))
        .sure();
    let put = [&[0], &b"1"[..]].concat();
    let went = [
        Noted::Forgot(b"k", Version::new(1), Some(&put)),
        Noted::Forgot(b"k", Version::new(2), None),
        Noted::Key(b"k", None),
    ];
    let went = went.map(|noted| format!("{noted:?}"));
    assert_eq!(owed, went, "told of its versions, and that it went");
    assert!(owing.versions(b"k").sure().is_none(), "forgotten");
    assert_eq!(owing, each);
}

/// A key written at every version stays in the list of keys due a bounded
/// number of times: reaching a stale entry does not add another one, so
/// the work each write does stays flat however often the key is written.
#[test]
fn a_key_written_over_and_over_stays_due_a_bounded_number_of_times() {
    let mut state = KvState::new(retention(4));
    for version in 1..=1000 {
        let _put = state
            .apply(
                Version::new(version),
                Command::Kv(WriteBatch::new().put("hot", "1")),
            )
            .sure();
    }
    let super::medium::Due::Known(due) = &state.due else {
        panic!("the list is known once the horizon passed a key");
    };
    let entries = due
        .iter()
        .flat_map(|(_, keys)| keys)
        .filter(|key| key.as_slice() == b"hot")
        .count();
    assert!(entries <= 8, "{entries} entries for one key");
}

/// A state that sweeps the keys the horizon reached holds what one that
/// sweeps every key at every write does, through splits and roundtrips.
#[test]
fn sweeping_the_keys_due_matches_sweeping_every_key() {
    proptest!(ProptestConfig { cases: 128, ..ProptestConfig::default() }, |(
        kept in 1..6_u64,
        gaps in proptest::collection::vec(1..4_u64, 32),
        steps in proptest::collection::vec(step(), 32),
        cut in 0..32_usize,
        at in any::<u8>(),
    )| {
        let mut due = KvState::new(retention(kept));
        let mut every = KvState::new(retention(kept));
        let mut version = 0_u64;
        for (index, (gap, step)) in gaps.into_iter().zip(steps).enumerate() {
            version = version.checked_add(gap).unwrap();
            let command = match step {
                Step::Batch(writes) => Command::Kv(batch(&writes)),
                Step::Txn { behind, reads, scan, writes } => {
                    let read_at = due.version().get().saturating_sub(behind);
                    let range = scan.map(|(start, end)| KeyRange::new(Included(&[start]), Excluded(&[end])));
                    let read_set = ReadSet::new(reads.iter().map(|key| vec![*key]).collect(), range.into_iter().collect());
                    transaction(read_at, read_set, batch(&writes))
                }
            };
            every.due = super::medium::Due::Unknown;
            let (mut by_due, mut by_every) = (Vec::new(), Vec::new());
            let expected = every.apply_noting(Version::new(version), Deadline::ZERO, command.clone(), |noted| by_every.push(format!("{noted:?}"))).sure();
            let outcome = due.apply_noting(Version::new(version), Deadline::ZERO, command, |noted| by_due.push(format!("{noted:?}"))).sure();
            prop_assert_eq!(outcome, expected, "decision at {}", version);
            by_due.sort();
            by_due.dedup();
            by_every.sort();
            by_every.dedup();
            prop_assert_eq!(by_due, by_every, "noted at {}", version);
            prop_assert_eq!(everything(&due), everything(&every), "state at {}", version);
            if index == cut {
                if at % 2 == 0 {
                    let _right = due.split_off(&[at], Memory::default()).sure();
                    let _same = every.split_off(&[at], Memory::default()).sure();
                } else {
                    due = roundtrip(&due).unwrap();
                }
            }
        }
    });
}

#[test]
fn encoding_roundtrips() {
    let state = state();
    assert_eq!(roundtrip(&state), Some(state), "roundtrip");
    let empty = KvState::new(retention(7));
    assert_eq!(roundtrip(&empty), Some(empty), "retention kept");
}

#[test]
fn malformed_states_are_rejected() {
    let encode = |retention: u64, version: u64, keys: &[(&[u8], Written<'_>)]| {
        let mut out = Vec::new();
        out.extend_from_slice(&version.to_le_bytes());
        out.extend_from_slice(&retention.to_le_bytes());
        // No limit on what is written over, and a clock at its start, without
        // marks or late versions.
        out.extend_from_slice(&[0; 36]);
        out.extend_from_slice(&u64::try_from(keys.len()).unwrap().to_le_bytes());
        for (key, versions) in keys {
            oleaph_codec::put_bytes(&mut out, key).unwrap();
            out.extend_from_slice(&u32::try_from(versions.len()).unwrap().to_le_bytes());
            for (version, tag) in *versions {
                out.extend_from_slice(&version.to_le_bytes());
                out.push(*tag);
            }
        }
        // No transactions across shards: no fence, none forgotten, none
        // prepared, none decided, no span held
        // still; no procedures, no apps, which never changed, anyone writes, and a
        // call burns at most a billion fuel, or five where it only reads,
        // and holds 128 MiB.
        out.extend_from_slice(&[0; 42]);
        out.extend_from_slice(&1_000_000_000_u64.to_le_bytes());
        out.extend_from_slice(&5_000_000_000_u64.to_le_bytes());
        out.extend_from_slice(&128_u16.to_le_bytes());
        // Requests hold 2 MiB, responses 4.
        out.extend_from_slice(&[2, 0, 4, 0]);
        // No destinations an app may call, not searchable, no outcalls
        // awaited, no daemon asked, no grants, no messages taken, no daemon heard
        // of, nothing spent, no app curbed, no daemon of another space let in,
        // none configured, none paused, none whose values are to be rewritten, and
        // none that chose how it is read.
        out.extend_from_slice(&[0; 53]);
        // No span on its way in, nothing left of one, none swept, and none that came.
        out.extend_from_slice(&[0; 17]);
        KvState::decode(&mut Reader::new(&out))
    };
    assert!(encode(1, 2, &[(b"a", &[(2, 0), (1, 0)])]).is_ok(), "valid");
    assert_eq!(encode(0, 2, &[]), Err(DecodeError::Invalid), "no retention");
    assert_eq!(
        encode(1, 2, &[(b"a", &[])]),
        Err(DecodeError::Invalid),
        "empty"
    );
    let unordered: &[(u64, u8)] = &[(2, 0), (2, 0)];
    assert_eq!(
        encode(1, 2, &[(b"a", unordered)]),
        Err(DecodeError::Invalid),
        "versions out of order"
    );
    assert_eq!(
        encode(1, 2, &[(b"a", &[(3, 0)])]),
        Err(DecodeError::Invalid),
        "newer than the state"
    );
    assert_eq!(
        encode(1, 2, &[(b"b", &[(1, 0)]), (b"a", &[(1, 0)])]),
        Err(DecodeError::Invalid),
        "keys out of order"
    );
    assert_eq!(
        encode(1, 2, &[(b"a", &[(1, 7)])]),
        Err(DecodeError::Tag(7)),
        "unknown tag"
    );
}

/// What a test run does next.
#[derive(Debug, Clone)]
enum Step {
    Batch(Vec<(u8, Option<u8>)>),
    Txn {
        behind: u64,
        reads: Vec<u8>,
        scan: Option<(u8, u8)>,
        writes: Vec<(u8, Option<u8>)>,
    },
}

fn writes() -> impl Strategy<Value = Vec<(u8, Option<u8>)>> {
    proptest::collection::vec((0..5_u8, proptest::option::of(any::<u8>())), 1..4)
}

fn step() -> impl Strategy<Value = Step> {
    prop_oneof![
        writes().prop_map(Step::Batch),
        (
            0..6_u64,
            proptest::collection::vec(0..5_u8, 0..3),
            proptest::option::of((0..5_u8, 0..5_u8)),
            writes()
        )
            .prop_map(|(behind, reads, scan, writes)| Step::Txn {
                behind,
                reads,
                scan,
                writes
            }),
    ]
}

fn batch(writes: &[(u8, Option<u8>)]) -> WriteBatch {
    writes
        .iter()
        .fold(WriteBatch::new(), |batch, (key, value)| match value {
            Some(value) => batch.put([*key], [*value]),
            None => batch.delete([*key]),
        })
}

/// Every committed version in full, and the keys it wrote.
#[derive(Debug, Default)]
struct Model {
    versions: Vec<(u64, BTreeMap<u8, u8>, BTreeSet<u8>)>,
}

impl Model {
    fn at(&self, at: u64) -> BTreeMap<u8, u8> {
        self.versions
            .iter()
            .rev()
            .find(|(version, _, _)| *version <= at)
            .map(|(_, state, _)| state.clone())
            .unwrap_or_default()
    }

    fn written_after(&self, at: u64, read: impl Fn(u8) -> bool) -> bool {
        self.versions
            .iter()
            .filter(|(version, _, _)| *version > at)
            .any(|(_, _, written)| written.iter().copied().any(&read))
    }

    /// Commits `writes` at `version`: a removal of a key the state does
    /// not hold then writes nothing.
    fn commit(&mut self, version: u64, writes: &[(u8, Option<u8>)]) {
        let mut state = self.at(version);
        let mut written = BTreeSet::new();
        for (key, value) in writes {
            let wrote = match value {
                Some(value) => {
                    let _old = state.insert(*key, *value);
                    true
                }
                None => state.remove(key).is_some(),
            };
            if wrote {
                let _new = written.insert(*key);
            }
        }
        self.versions.push((version, state, written));
    }
}

/// A state that keeps `kept` versions, within `limit` bytes written over
/// if there is one.
fn keeping(kept: u64, limit: Option<u64>) -> KvState {
    let state = KvState::new(retention(kept));
    match limit.and_then(NonZeroU64::new) {
        Some(bytes) => state.limited(HistoryLimit::new(bytes)),
        None => state,
    }
}

proptest! {
    #[test]
    fn decoding_arbitrary_bytes_never_panics(buf in proptest::collection::vec(any::<u8>(), 0..64)) {
        drop(KvState::decode(&mut Reader::new(&buf)));
    }

    #[test]
    fn range_never_panics(start in proptest::option::of(any::<(bool, u8)>()), end in proptest::option::of(any::<(bool, u8)>())) {
        let state = state();
        let bound = |bound: Option<(bool, u8)>, byte: &[u8; 1]| -> Bound<Vec<u8>> {
            match bound {
                None => Unbounded,
                Some((true, _)) => Included(byte.to_vec()),
                Some((false, _)) => Excluded(byte.to_vec()),
            }
        };
        let (start_key, end_key) = ([start.map_or(0, |(_, b)| b)], [end.map_or(0, |(_, b)| b)]);
        let (start, end) = (bound(start, &start_key), bound(end, &end_key));
        let found = keys(state.range(start.as_ref().map(Vec::as_slice), end.as_ref().map(Vec::as_slice)).map(Sure::sure)).len();
        prop_assert!(found <= state.len().sure(), "subset");
    }

    /// The state against a model that keeps every version in full:
    /// transactions commit exactly when the model finds no write after
    /// their read version to what they read, and every readable version
    /// reads as the model says.
    #[test]
    fn the_state_matches_a_model(kept in 1..5_u64, limit in proptest::option::of(1..8_u64), gaps in proptest::collection::vec(1..3_u64, 24), steps in proptest::collection::vec(step(), 24)) {
        let mut state = keeping(kept, limit);
        let mut model = Model::default();
        let mut version = 0_u64;
        for (gap, step) in gaps.into_iter().zip(steps) {
            let newest = state.version().get();
            version = version.checked_add(gap).unwrap();
            let (command, writes, commits) = match step {
                Step::Batch(writes) => (Command::Kv(batch(&writes)), writes, true),
                Step::Txn { behind, reads, scan, writes } => {
                    let read_at = newest.saturating_sub(behind);
                    let range = scan.map(|(start, end)| KeyRange::new(Included(&[start]), Excluded(&[end])));
                    let scanned = |key: u8| scan.is_some_and(|(start, end)| start <= key && key < end);
                    let readable = read_at >= state.horizon().get();
                    let commits = readable && !model.written_after(read_at, |key| reads.contains(&key) || scanned(key));
                    let read_set = ReadSet::new(reads.iter().map(|key| vec![*key]).collect(), range.into_iter().collect());
                    (transaction(read_at, read_set, batch(&writes)), writes, commits)
                }
            };
            let before: Vec<Option<Versions>> = (0..5_u8).map(|key| state.versions(&[key]).sure().map(History::into_owned)).collect();
            let mut noted = BTreeMap::new();
            let outcome = state.apply_noting(Version::new(version), Deadline::ZERO, command, |change| {
                if let Noted::Key(key, versions) = change {
                    let _before = noted.insert(key.to_vec(), versions.cloned());
                }
            }).sure();
            prop_assert_eq!(matches!(outcome, Outcome::Committed(_)), commits, "decision at {}", version);
            let changed: BTreeSet<Vec<u8>> = (0..5_u8)
                .filter(|key| state.versions(&[*key]).sure().map(History::into_owned) != before[usize::from(*key)])
                .map(|key| vec![key])
                .collect();
            prop_assert_eq!(noted.keys().cloned().collect::<BTreeSet<_>>(), changed, "noted exactly what changed at {}", version);
            for (key, versions) in noted {
                let held = state.versions(&key).sure();
                prop_assert_eq!(held.map(History::into_owned), versions, "with what it holds now, at {}", version);
            }
            for key in 0..5_u8 {
                if let Some(versions) = state.versions(&[key]).sure() {
                    let mut encoded = Vec::new();
                    versions.encode(&mut encoded).unwrap();
                    let mut reader = Reader::new(&encoded);
                    let read = Versions::decode(&mut reader, state.version()).unwrap();
                    reader.finish().unwrap();
                    prop_assert_eq!(&read, &versions.into_owned(), "versions round trip");
                    prop_assert_eq!(read.newest() <= state.version(), true, "none newer");
                    let past = Versions::decode(&mut Reader::new(&encoded), Version::ZERO);
                    prop_assert_eq!(past.is_err(), read.newest() > Version::ZERO, "newer than allowed");
                }
            }
            if commits {
                model.commit(version, &writes);
            }
            let newest = state.version();
            for at in state.horizon().get()..=newest.get() {
                let view = state.view(Version::new(at)).unwrap();
                let read: BTreeMap<u8, u8> = view
                    .range(Unbounded, Unbounded)
                    .map(Sure::sure)
                    .map(|(key, value)| (key[0], value[0]))
                    .collect();
                prop_assert_eq!(read, model.at(at), "version {}", at);
            }
            if let Some(forgotten) = state.horizon().get().checked_sub(1) {
                prop_assert!(state.view(Version::new(forgotten)).is_err(), "forgotten");
            }
            prop_assert_eq!(roundtrip(&state), Some(state.clone()), "roundtrip");
        }
    }
}

#[test]
fn a_limit_forgets_large_values_before_the_retention_does() {
    let mut state = keeping(4096, Some(1 << 20));
    let value = vec![7; 64 << 10];
    for version in 1..=200_u64 {
        let key = [u8::try_from(version % 4).unwrap()];
        let batch = WriteBatch::new().put(key, value.clone());
        let _outcome = state
            .apply(Version::new(version), Command::Kv(batch))
            .sure();
    }
    assert_eq!(state.horizon(), Version::new(185), "15 values written over");
    let bytes = state.footprint().sure().bytes();
    assert!(bytes < 21 * (64 << 10), "4 live, 16 or so older: {bytes}");
    assert_eq!(roundtrip(&state), Some(state.clone()), "roundtrip");
    let mut twin = roundtrip(&state).unwrap();
    for state in [&mut state, &mut twin] {
        let batch = WriteBatch::new().put([9], value.clone()).delete([1]);
        let _outcome = state.apply(Version::new(201), Command::Kv(batch)).sure();
    }
    assert_eq!(twin, state, "a replica restored goes on alike");
}

proptest! {
    /// Splitting a state leaves each half reading, at every readable
    /// version, what the whole read for the keys on its side.
    #[test]
    fn splitting_keeps_every_readable_version(
        kept in 1..5_u64,
        limit in proptest::option::of(1..8_u64),
        batches in proptest::collection::vec(writes(), 1..12),
        at in any::<u8>(),
    ) {
        let mut whole = keeping(kept, limit);
        for (version, writes) in (1_u64..).zip(&batches) {
            let _outcome = whole.apply(Version::new(version), Command::Kv(batch(writes))).sure();
        }
        let mut left = whole.clone();
        let right = left.split_off(&[at], Memory::default()).sure();
        let keys = |state: &KvState| -> Vec<Vec<u8>> { state.keys().map(Sure::sure).map(Cow::into_owned).collect() };
        let (below, above): (Vec<_>, Vec<_>) =
            keys(&whole).into_iter().partition(|key| key.as_slice() < [at].as_slice());
        prop_assert_eq!(keys(&left), below, "the keys on the left");
        prop_assert_eq!(keys(&right), above, "the keys on the right");
        for half in [&left, &right] {
            prop_assert_eq!(half.version(), whole.version(), "same version");
            prop_assert_eq!(half.retention(), whole.retention(), "same retention");
        }
        for version in whole.horizon().get()..=whole.version().get() {
            let version = Version::new(version);
            let read = |state: &KvState| -> Vec<(Vec<u8>, Vec<u8>)> {
                state
                    .view(version)
                    .unwrap()
                    .range(Unbounded, Unbounded).map(Sure::sure)
                    .map(|(key, value)| (key.to_vec(), value.to_vec()))
                    .collect()
            };
            let (below, above): (Vec<_>, Vec<_>) =
                read(&whole).into_iter().partition(|(key, _)| key.as_slice() < [at].as_slice());
            prop_assert_eq!(read(&left), below, "left at {}", version);
            prop_assert_eq!(read(&right), above, "right at {}", version);
        }
    }
}

#[test]
fn keys_include_the_removed_ones() {
    let mut state = KvState::default();
    let write = WriteBatch::new().put("b", "1").put("a", "1");
    let _put = state.apply(Version::new(1), Command::Kv(write)).sure();
    let _removed = state
        .apply(Version::new(2), Command::Kv(WriteBatch::new().delete("b")))
        .sure();
    let keys: Vec<Cow<'_, [u8]>> = state.keys().map(Sure::sure).collect();
    assert_eq!(keys, [b"a".as_slice(), b"b".as_slice()], "in key order");
}

#[test]
fn commands_fit_a_span_by_every_key_they_touch() {
    use crate::span::{End, Span, Spans};

    let span = Span::new("b", End::Before(b"m".to_vec())).unwrap();
    assert!(
        Command::Kv(WriteBatch::new().put("b", "1").delete("l"))
            .fits(SpaceId::DEFAULT, &Spans::from(&span)),
        "inside"
    );
    assert!(
        !Command::Kv(WriteBatch::new().put("b", "1").delete("m"))
            .fits(SpaceId::DEFAULT, &Spans::from(&span)),
        "a write outside"
    );
    let txn = |keys: &[&[u8]], ranges: Vec<KeyRange>, writes: WriteBatch| {
        transaction(1, reading(keys, ranges), writes)
    };
    let inside = || KeyRange::new(Included(b"c"), Excluded(b"m"));
    assert!(
        txn(&[b"c"], vec![inside()], WriteBatch::new().put("d", "1"))
            .fits(SpaceId::DEFAULT, &Spans::from(&span)),
        "a transaction inside"
    );
    assert!(
        !txn(&[b"a"], vec![inside()], WriteBatch::new().put("d", "1"))
            .fits(SpaceId::DEFAULT, &Spans::from(&span)),
        "a read outside"
    );
    let beyond = KeyRange::new(Included(b"c"), Unbounded);
    assert!(
        !txn(&[b"c"], vec![beyond], WriteBatch::new().put("d", "1"))
            .fits(SpaceId::DEFAULT, &Spans::from(&span)),
        "a scan outside"
    );
    assert!(
        !txn(&[b"c"], vec![inside()], WriteBatch::new().put("z", "1"))
            .fits(SpaceId::DEFAULT, &Spans::from(&span)),
        "a write outside"
    );
    assert!(
        Command::Script(Script::new().get("b").add("l", 1))
            .fits(SpaceId::DEFAULT, &Spans::from(&span)),
        "a script inside"
    );
    assert!(
        !Command::Script(Script::new().get("b").add("m", 1))
            .fits(SpaceId::DEFAULT, &Spans::from(&span)),
        "a script outside"
    );
}

#[test]
fn a_script_runs_on_the_newest_values_and_answers() {
    let mut state = state();
    let script = Script::new()
        .add("a", 1)
        .get("a")
        .put("b", "new", When::Absent);
    let mut touched = Vec::new();
    let outcome = state
        .apply_noting(
            Version::new(3),
            Deadline::ZERO,
            Command::Script(script),
            |noted| {
                if let Noted::Key(key, _) = noted {
                    touched.push(key.to_vec());
                }
            },
        )
        .sure();
    assert_eq!(
        outcome,
        Outcome::Ran {
            at: Version::new(3),
            answers: vec![
                Answer::Integer(10),
                Answer::Value(Some(b"10".to_vec())),
                Answer::Value(None),
            ],
        },
        "answers"
    );
    assert_eq!(touched, [b"a".to_vec(), b"b".to_vec()], "the keys it wrote");
    assert_eq!(state.version(), Version::new(3), "applied");
    assert_eq!(
        state.get(b"a").sure().as_deref(),
        Some(b"10".as_slice()),
        "sum"
    );
    assert_eq!(
        state.get(b"b").sure().as_deref(),
        Some(b"new".as_slice()),
        "put"
    );
}

/// A pick finds its members down the state's tally as a map of the same
/// keys finds them by walking.
#[test]
fn a_pick_draws_the_same_members_from_a_state_as_from_a_map() {
    use crate::command::script::{Act, Members, Op};
    use crate::lifetime::Lifetime;

    let members = Members::new("s");
    let adds = (0..40_u32).fold(Script::new(), |script, name| {
        script.then(Op::Member {
            member: members.member(format!("m{name:02}").as_bytes()),
            act: Act::Put {
                value: Vec::new(),
                when: When::Always,
            },
        })
    });
    let mut map: BTreeMap<Vec<u8>, (Vec<u8>, Lifetime)> = BTreeMap::new();
    let Ok(ran) = adds.run(Deadline::ZERO, &mut map);
    let (batch, _) = ran.unwrap();
    for op in batch.into_ops() {
        if let crate::command::txn::KvOp::Put {
            key,
            value,
            lifetime,
        } = op
        {
            let _old = map.insert(key, (value, lifetime));
        }
    }
    for seed in 0..8_u64 {
        let mut state = state();
        let _added = state.apply(Version::new(3), Command::Script(adds.clone()));
        let pick = Script::new().then(Op::Pick {
            members: members.clone(),
            seed,
            count: 3,
        });
        let Ok(ran) = pick.run(Deadline::ZERO, &mut map.clone());
        let (_, expected) = ran.unwrap();
        assert_eq!(
            state.apply(Version::new(4), Command::Script(pick)).sure(),
            Outcome::Ran {
                at: Version::new(4),
                answers: expected,
            },
            "seed {seed}"
        );
    }
}

/// Pushes and pops find a list's ends down the state's tally as a map
/// of the same keys finds them by walking.
#[test]
fn a_list_pushes_and_pops_on_a_state_as_on_a_map() {
    use crate::command::script::{Edit, Members, Op, Side};
    use crate::lifetime::Lifetime;

    let list = Members::new("l");
    let push = |side, value: &str| Op::List {
        members: list.clone(),
        edit: Edit::Push {
            side,
            values: vec![value.as_bytes().to_vec()],
            when: When::Always,
        },
    };
    let pop = |side, count| Op::List {
        members: list.clone(),
        edit: Edit::Pop { side, count },
    };
    let scripts = [
        vec![
            push(Side::Back, "a"),
            push(Side::Back, "b"),
            push(Side::Front, "c"),
        ],
        vec![pop(Side::Back, 1), push(Side::Back, "d")],
        vec![
            pop(Side::Front, 2),
            push(Side::Front, "e"),
            pop(Side::Back, 1),
        ],
        vec![push(Side::Back, "f"), pop(Side::Front, 5)],
    ];
    let mut state = state();
    let mut map: BTreeMap<Vec<u8>, (Vec<u8>, Lifetime)> = BTreeMap::new();
    for (at, ops) in (3_u64..).zip(scripts) {
        let script = ops.into_iter().fold(Script::new(), Script::then);
        let Ok(ran) = script.run(Deadline::ZERO, &mut map.clone());
        let (batch, expected) = ran.unwrap();
        for op in batch.into_ops() {
            match op {
                crate::command::txn::KvOp::Put {
                    key,
                    value,
                    lifetime,
                } => {
                    let _old = map.insert(key, (value, lifetime));
                }
                crate::command::txn::KvOp::Delete { key } => {
                    let _old = map.remove(&key);
                }
            }
        }
        assert_eq!(
            state
                .apply(Version::new(at), Command::Script(script))
                .sure(),
            Outcome::Ran {
                at: Version::new(at),
                answers: expected,
            },
            "at {at}"
        );
    }
}

#[test]
fn a_script_that_fails_writes_nothing() {
    let mut state = state();
    let script = Script::new()
        .put("z", "1", When::Always)
        .append("c", "!")
        .add("c", 1);
    assert_eq!(
        state.apply(Version::new(3), Command::Script(script)).sure(),
        Outcome::Aborted(Abort::Failed(Failure::NotInteger(b"c".to_vec()))),
        "failed"
    );
    assert_eq!(state.version(), Version::new(2), "not applied");
    assert_eq!(state.get(b"z").sure(), None, "no write");
}

/// A script that watches keys runs only while a read of them at the
/// watched version stands: a write to one since, even of the same value,
/// or a version no longer readable stops it, and it writes nothing.
#[test]
fn a_script_runs_only_while_what_it_watched_stands() {
    let mut state = KvState::new(retention(2));
    let _seed = state
        .apply(
            Version::new(1),
            Command::Kv(WriteBatch::new().put("gems", "300").put("other", "x")),
        )
        .sure();
    let spend = |at: u64| {
        Script::new()
            .add("gems", -300)
            .add("items", 1)
            .watching(Watch::new(Version::new(at), [b"gems".to_vec()]))
    };
    let _unrelated = state
        .apply(
            Version::new(2),
            Command::Kv(WriteBatch::new().put("other", "y")),
        )
        .sure();
    assert_eq!(
        state
            .apply(Version::new(3), Command::Script(spend(1)))
            .sure(),
        Outcome::Ran {
            at: Version::new(3),
            answers: vec![Answer::Integer(0), Answer::Integer(1)],
        },
        "another key was written: the watch stands"
    );
    let look = |at: u64| {
        let watch = Watch::new(Version::new(at), [b"gems".to_vec()]);
        Command::Script(Script::new().watching(watch))
    };
    assert_eq!(
        state.clone().apply(Version::new(4), look(3)).sure(),
        Outcome::Ran {
            at: Version::new(4),
            answers: Vec::new(),
        },
        "one that only watches: it stands"
    );
    assert_eq!(
        state.clone().apply(Version::new(4), look(2)).sure(),
        Outcome::Aborted(Abort::Watched(Stale::Written {
            key: b"gems".to_vec(),
            version: Version::new(3),
        })),
        "one that only watches: written since"
    );
    assert_eq!(
        state
            .apply(Version::new(4), Command::Script(spend(2)))
            .sure(),
        Outcome::Aborted(Abort::Watched(Stale::Written {
            key: b"gems".to_vec(),
            version: Version::new(3),
        })),
        "written since it was watched"
    );
    assert_eq!(
        state.get(b"items").sure().as_deref(),
        Some(b"1".as_slice()),
        "nothing written"
    );
    let _same = state
        .apply(
            Version::new(5),
            Command::Kv(WriteBatch::new().put("gems", "0")),
        )
        .sure();
    assert!(
        matches!(
            state
                .apply(Version::new(6), Command::Script(spend(4)))
                .sure(),
            Outcome::Aborted(Abort::Watched(Stale::Written { .. }))
        ),
        "rewritten with the value it held"
    );
    let _later = state
        .apply(
            Version::new(7),
            Command::Kv(WriteBatch::new().put("other", "z")),
        )
        .sure();
    assert!(
        matches!(
            state
                .apply(Version::new(8), Command::Script(spend(4)))
                .sure(),
            Outcome::Aborted(Abort::Watched(Stale::Unreadable(_)))
        ),
        "the watched version is behind the horizon"
    );
}

/// A watched key that another transaction holds keeps the script waiting
/// rather than aborting it, and a script's own failure comes after a
/// stale watch.
#[test]
fn a_stale_watch_comes_before_a_failure() {
    let mut state = state();
    let script = Script::new()
        .add("c", 1)
        .append("x", "!")
        .watching(Watch::new(Version::new(1), [b"a".to_vec()]));
    let outcome = state.apply(Version::new(3), Command::Script(script)).sure();
    assert!(
        matches!(outcome, Outcome::Aborted(Abort::Watched(Stale::Written { ref key, .. })) if key == b"a"),
        "a was written at 2: {outcome:?}"
    );
}

#[test]
fn a_script_waits_for_a_prepared_transaction_on_its_keys() {
    use crate::across::{Deadline, Primary, TxnId};
    use crate::command::two_phase::{Part, Prepare};

    let mut state = state();
    let writes_c = Transaction::new(
        Version::new(2),
        ReadSet::default(),
        WriteBatch::new().put("c", "x"),
    );
    let part = Part::new(SpaceId::DEFAULT, writes_c);
    let primary = Primary::new(SpaceId::DEFAULT, "c");
    let prepare = Prepare::alone(TxnId::new(1), primary, Deadline::from_millis(100), part).unwrap();
    assert!(state.is_new(&prepare), "not seen yet");
    assert_eq!(
        state
            .apply(Version::new(3), Command::Prepare(prepare.clone()))
            .sure(),
        Outcome::Prepared {
            version: Version::new(2),
            moments: Moments::past(Deadline::ZERO)
        },
        "prepared"
    );
    assert!(!state.is_new(&prepare), "held");
    for (version, script) in [
        (4, Script::new().get("c")),
        (5, Script::new().append("c", "!").add("c", 1)),
    ] {
        let outcome = state
            .apply(Version::new(version), Command::Script(script))
            .sure();
        assert!(
            matches!(outcome, Outcome::Aborted(Abort::Locked { ref key, .. }) if key == b"c"),
            "{version}: held, even a read and even one that would fail: {outcome:?}"
        );
    }
    assert_eq!(
        state
            .apply(Version::new(6), Command::Script(Script::new().add("a", 1)))
            .sure(),
        Outcome::Ran {
            at: Version::new(6),
            answers: vec![Answer::Integer(10)],
        },
        "another key"
    );
}

#[test]
fn every_key_lists_the_versions_it_still_reads() {
    let state = state();
    let all: Vec<Record<'_>> = state.all_versions().map(Sure::sure).collect();
    let listed: Vec<&[u8]> = all.iter().map(|(key, _)| &**key).collect();
    assert_eq!(
        listed,
        [b"a".as_slice(), b"b", b"c"],
        "in key order, b's removal too"
    );
    for (key, versions) in all {
        assert_eq!(
            state.versions(&key).sure(),
            Some(versions),
            "as versions() gives"
        );
    }
}

/// A state on pages in a new store in `dir`.
fn paged(dir: &std::path::Path, kept: u64) -> PagedState {
    let tree = Paged::open(dir).unwrap();
    PagedState::on(tree, retention(kept))
}

/// Everything a state reads: every key's versions and its encoding.
fn everything<M: Medium>(state: &KvStateOn<M>) -> (Vec<(Vec<u8>, Versions)>, Vec<u8>) {
    let versions = state
        .all_versions()
        .map(|record| {
            let (key, versions) = record.unwrap();
            (key.into_owned(), versions.into_owned())
        })
        .collect();
    let mut encoded = Vec::new();
    state.encode(&mut encoded).unwrap();
    (versions, encoded)
}

/// What is noted alike on every medium: that a key changed, wherever its
/// versions are.
fn gist(noted: Noted<'_>) -> String {
    if let Noted::Key(key, _) | Noted::Wrote(key) = noted {
        format!("changed {key:?}")
    } else {
        format!("{noted:?}")
    }
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 64, ..ProptestConfig::default() })]

    /// A state on pages decides, reads, sweeps and splits as one in
    /// memory that applies the same commands.
    #[test]
    fn a_state_on_pages_matches_one_in_memory(
        kept in 1..5_u64,
        gaps in proptest::collection::vec(1..3_u64, 24),
        steps in proptest::collection::vec(step(), 24),
        at in any::<u8>(),
    ) {
        let dir = tempfile::tempdir().unwrap();
        let mut memory = KvState::new(retention(kept));
        let mut pages = paged(dir.path(), kept);
        let mut version = 0_u64;
        for (gap, step) in gaps.into_iter().zip(steps) {
            version = version.checked_add(gap).unwrap();
            let command = match step {
                Step::Batch(writes) => Command::Kv(batch(&writes)),
                Step::Txn { behind, reads, scan, writes } => {
                    let read_at = memory.version().get().saturating_sub(behind);
                    let range = scan.map(|(start, end)| KeyRange::new(Included(&[start]), Excluded(&[end])));
                    let read_set = ReadSet::new(reads.iter().map(|key| vec![*key]).collect(), range.into_iter().collect());
                    transaction(read_at, read_set, batch(&writes))
                }
            };
            let (mut in_memory, mut on_pages) = (BTreeSet::new(), BTreeSet::new());
            let expected = memory.apply_noting(Version::new(version), Deadline::ZERO, command.clone(), |noted| in_memory.extend([gist(noted)])).sure();
            let outcome = pages.apply_noting(Version::new(version), Deadline::ZERO, command, |noted| on_pages.extend([gist(noted)])).unwrap();
            prop_assert_eq!(outcome, expected, "decision at {}", version);
            prop_assert_eq!(on_pages, in_memory, "noted at {}", version);
            prop_assert_eq!(everything(&pages), everything(&memory), "state at {}", version);
            prop_assert_eq!(pages.footprint().unwrap(), memory.footprint().sure(), "footprint at {}", version);
            prop_assert_eq!(pages.middle().unwrap(), memory.middle().sure(), "middle at {}", version);
            for read in memory.horizon().get()..=memory.version().get() {
                let at = Version::new(read);
                let expected: Vec<Entry<'_>> = memory.view(at).unwrap().range(Unbounded, Unbounded).map(Sure::sure).collect();
                let read: Vec<Entry<'_>> = pages.view(at).unwrap().range(Unbounded, Unbounded).map(Result::unwrap).collect();
                prop_assert_eq!(read, expected, "view at {}", at);
            }
        }
        let right_dir = tempfile::tempdir().unwrap();
        let right_tree = Paged::open(right_dir.path()).unwrap();
        let right_pages = pages.split_off(&[at], right_tree).unwrap();
        let right_memory = memory.split_off(&[at], Memory::default()).sure();
        prop_assert_eq!(everything(&pages), everything(&memory), "left half");
        prop_assert_eq!(everything(&right_pages), everything(&right_memory), "right half");
        prop_assert_eq!(pages.footprint().unwrap(), memory.footprint().sure(), "left footprint");
        prop_assert_eq!(right_pages.footprint().unwrap(), right_memory.footprint().sure(), "right footprint");
        prop_assert_eq!(pages.middle().unwrap(), memory.middle().sure(), "left middle");
        prop_assert_eq!(right_pages.middle().unwrap(), right_memory.middle().sure(), "right middle");
    }
}

/// Sweeping and splitting go a batch of keys at a time: more keys than a
/// batch all go.
#[test]
fn a_state_on_pages_sweeps_and_splits_many_keys() {
    let dir = tempfile::tempdir().unwrap();
    let mut pages = paged(dir.path(), 1);
    let mut memory = KvState::new(retention(1));
    let keys = 2_500_u32;
    let write = (0..keys).fold(WriteBatch::new(), |batch, key| {
        batch.put(key.to_be_bytes(), [1])
    });
    let remove = (0..keys).fold(WriteBatch::new(), |batch, key| {
        batch.delete(key.to_be_bytes())
    });
    for (version, command) in [(1, write.clone()), (2, remove), (3, write)]
        .map(|(version, batch)| (Version::new(version), Command::Kv(batch)))
    {
        assert_eq!(
            pages.apply(version, command.clone()).unwrap(),
            memory.apply(version, command).sure(),
            "at {version}"
        );
        assert_eq!(everything(&pages), everything(&memory), "at {version}");
    }
    // Past the window the removals are swept.
    let later = Command::Kv(WriteBatch::new().put("z", "1"));
    for version in [Version::new(10), Version::new(20)] {
        let _swept = pages.apply(version, later.clone()).unwrap();
        let _same = memory.apply(version, later.clone()).sure();
    }
    assert_eq!(everything(&pages), everything(&memory), "swept");
    let right_dir = tempfile::tempdir().unwrap();
    let right_tree = Paged::open(right_dir.path()).unwrap();
    let at = 1_000_u32.to_be_bytes();
    let right = pages.split_off(&at, right_tree).unwrap();
    let right_memory = memory.split_off(&at, Memory::default()).sure();
    assert_eq!(everything(&pages), everything(&memory), "left");
    assert_eq!(everything(&right), everything(&right_memory), "right");
    assert_eq!(right.len().unwrap(), 1_501, "the keys from 1000 on, and z");
}

/// A state fits a span only when every key it keeps is in it.
#[test]
fn a_state_fits_a_span_only_with_every_key_in_it() {
    use crate::span::{End, Span, Spans};
    let mut state = KvState::default();
    let _put = state
        .apply(
            Version::new(1),
            Command::Kv(WriteBatch::new().put("b", "1")),
        )
        .sure();
    let fits = |start: &str| {
        state
            .fits(&Spans::from(&Span::new(start, End::Unbounded).unwrap()))
            .sure()
    };
    assert!(fits("a"), "b is after a");
    assert!(!fits("c"), "b is before c");
}

#[test]
fn a_batch_lasts_unless_a_value_it_sets_expires() {
    let lasting = WriteBatch::new().put("a", "1").delete("b");
    assert!(lasting.lasts(), "sets and removes");
    let expiring = lasting.put_for("c", "1", crate::Lifetime::Until(Deadline::from_millis(9)));
    assert!(!expiring.lasts(), "a value that expires");
}

/// A state on either medium splits into a medium of the other kind as it
/// splits into one of its own.
#[test]
fn a_state_splits_into_a_medium_of_the_other_kind() {
    let tree = |dir: &tempfile::TempDir| Paged::open(dir.path()).unwrap();
    let write = (0_u8..40).fold(WriteBatch::new(), |batch, key| batch.put([key], [key]));
    let mut whole = KvState::new(retention(2));
    let _put = whole
        .apply(Version::new(1), Command::Kv(write.clone()))
        .sure();
    let mut left = KvState::new(retention(2));
    let _same = left
        .apply(Version::new(1), Command::Kv(write.clone()))
        .sure();
    let right = left.split_off(&[17], Memory::default()).sure();
    let (left, right) = (everything(&left), everything(&right));
    let dirs = [tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap()];
    let kinds: [(AnyMedium, AnyMedium, &str); 2] = [
        (
            Memory::default().into(),
            tree(&dirs[0]).into(),
            "memory into pages",
        ),
        (
            tree(&dirs[1]).into(),
            Memory::default().into(),
            "pages into memory",
        ),
    ];
    for (keys, into, why) in kinds {
        let mut state = KvStateOn::on(keys, retention(2));
        let _put = state
            .apply(Version::new(1), Command::Kv(write.clone()))
            .unwrap();
        let split = state.split_off(&[17], into).unwrap();
        assert_eq!(everything(&state), left, "{why}: left");
        assert_eq!(everything(&split), right, "{why}: right");
        assert_eq!(state.get(&[3]).unwrap().as_deref(), Some(&[3][..]), "{why}");
        assert_eq!(
            split.get(&[30]).unwrap().as_deref(),
            Some(&[30][..]),
            "{why}"
        );
    }
    assert_eq!(
        everything(&whole.into_medium::<AnyMedium>()).0.len(),
        40,
        "moved as it is"
    );
}

/// A state moved onto [`AnyMedium`] reads the keys it kept, on pages as
/// in memory.
#[test]
fn a_state_on_any_medium_reads_what_it_kept() {
    let dir = tempfile::tempdir().unwrap();
    let mut on_pages = paged(dir.path(), 2);
    let write = WriteBatch::new().put("a", "1").put("b", "2");
    let _put = on_pages
        .apply(Version::new(1), Command::Kv(write.clone()))
        .unwrap();
    let mut in_memory = KvState::new(retention(2));
    let _same = in_memory.apply(Version::new(1), Command::Kv(write)).sure();
    let expected = everything(&in_memory);
    let copy = in_memory.clone();
    let states: [(KvStateOn<AnyMedium>, &str); 2] = [
        (on_pages.into_medium(), "pages"),
        (in_memory.into_medium(), "memory"),
    ];
    for (state, why) in states {
        assert_eq!(
            state.get(b"b").unwrap().as_deref(),
            Some(&b"2"[..]),
            "{why}"
        );
        assert!(state.versions(b"a").unwrap().is_some(), "{why}");
        assert_eq!((state.count(), state.has_pages()), (2, why == "pages"));
        assert_eq!(everything(&state), expected, "{why}");
        assert_eq!(state.to_memory().unwrap(), copy, "{why}: copied");
        let latest = state.latest();
        assert_eq!(
            latest.count_stored(Unbounded, Unbounded).unwrap(),
            2,
            "{why}"
        );
        assert_eq!(
            latest.count_stored(Excluded(b"a"), Unbounded).unwrap(),
            1,
            "{why}: from a key on"
        );
        assert_eq!(
            latest
                .nth_stored(Unbounded, Unbounded, 1)
                .unwrap()
                .as_deref(),
            Some(&b"b"[..]),
            "{why}: ranked"
        );
    }
}

#[test]
fn a_shared_state_keeps_what_it_held_while_the_other_changes() {
    let mut in_memory = KvState::new(retention(2));
    let _put = in_memory
        .apply(
            Version::new(1),
            Command::Kv(WriteBatch::new().put("a", "1")),
        )
        .sure();
    let mut state: KvStateOn<AnyMedium> = in_memory.into_medium();
    let shared = state.share();
    let _changed = state
        .apply(
            Version::new(2),
            Command::Kv(WriteBatch::new().put("a", "2")),
        )
        .unwrap();
    assert_eq!(shared.version(), Version::new(1));
    assert_eq!(shared.get(b"a").unwrap().as_deref(), Some(&b"1"[..]));
    assert_eq!(state.get(b"a").unwrap().as_deref(), Some(&b"2"[..]));
    let dir = tempfile::tempdir().unwrap();
    let on_pages: KvStateOn<AnyMedium> = paged(dir.path(), 2).into_medium();
    assert!(
        on_pages.share_in_memory().is_none(),
        "in memory alone, not in pages"
    );
}

#[test]
fn a_shared_state_forgets_as_the_other_does() {
    let put = |state: &mut KvStateOn<AnyMedium>, version, key: &str| {
        let batch = WriteBatch::new().put(key, "1");
        let _put = state.apply(Version::new(version), Command::Kv(batch));
    };
    let mut state: KvStateOn<AnyMedium> = KvState::new(retention(2)).into_medium();
    for (version, key) in (1..).zip(["a", "b", "a", "b"]) {
        put(&mut state, version, key);
    }
    let mut shared = state.share();
    assert!(
        matches!(shared.due, super::medium::Due::Known(_)),
        "which are due is known"
    );
    for version in 5..12 {
        put(&mut state, version, "c");
        put(&mut shared, version, "c");
        assert_eq!(everything(&shared), everything(&state), "at {version}");
    }
}

/// Checkpoints the pages of `state` with its head as meta.
fn checkpoint<M: Medium>(state: &mut KvStateOn<M>)
where
    M::Error: std::fmt::Debug,
{
    let mut head = Vec::new();
    state.encode_head(&mut head).unwrap();
    if let Some(refresh) = state.refresh() {
        let adopted = state.adopt(refresh.run().unwrap()).unwrap();
        assert!(matches!(adopted, Adopted::Taken(_)), "nothing came between");
    }
    let mut checkpoints = state.checkpoints().unwrap();
    let written = checkpoints
        .freeze(head, &oleaph_graph::Partitions::default())
        .unwrap()
        .unwrap()
        .write()
        .unwrap();
    checkpoints.install(written).unwrap();
}

/// The chunks a checkpoint cuts, one after another.
fn cut_checkpoint(checkpoint: &KvStateOn<PagedCheckpoint>, cut: Cut) -> Vec<Vec<u8>> {
    let mut chunks = Vec::new();
    let mut after = None;
    // Bounded, so that cuts that do not go on fail instead of growing.
    for _ in 0..10_000 {
        let Some((bytes, last)) = checkpoint.chunk_after(cut, after.as_deref()).unwrap() else {
            return chunks;
        };
        chunks.push(bytes);
        after = Some(last);
    }
    panic!("the chunks do not end")
}

/// Each medium tells where it keeps its keys.
#[test]
fn media_tell_where_they_keep_their_keys() {
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(KvState::default().keeping(), Keeping::InMemory, "memory");
    assert_eq!(
        paged(&dir.path().join("paged"), 1).keeping(),
        Keeping::InPages,
        "pages"
    );
    let any = |keys| KvStateOn::on(keys, retention(1)).keeping();
    assert_eq!(
        any(AnyMedium::default()),
        Keeping::InMemory,
        "any, in memory"
    );
    let tree = Paged::open(dir.path()).unwrap();
    let mut strata = KvStateOn::on(AnyMedium::from(tree), retention(1));
    assert_eq!(strata.keeping(), Keeping::InPages, "any, in strata");
    let _step = strata
        .restrata(Layering::new(&Spans::default(), Budget::STEP))
        .unwrap();
    assert_eq!(strata.keeping(), Keeping::InMemory, "told to in memory");
}

/// Keys on pages, whichever medium holds them, give their checkpoint.
#[test]
fn any_medium_on_pages_gives_its_checkpoint() {
    let dir = tempfile::tempdir().unwrap();
    let tree = Paged::open(dir.path()).unwrap();
    let mut state = KvStateOn::on(AnyMedium::from(tree), retention(2));
    assert!(state.checkpointed_keys().unwrap().is_none(), "none yet");
    let _put = state
        .apply(
            Version::new(1),
            Command::Kv(WriteBatch::new().put("a", "1").put("b", "2")),
        )
        .unwrap();
    checkpoint(&mut state);
    let keys = state.checkpointed_keys().unwrap().unwrap();
    let taken = KvStateOn::reopen(&mut Reader::new(keys.meta()), keys.clone()).unwrap();
    assert_eq!(taken.get(b"b").unwrap().as_deref(), Some(b"2".as_slice()));
    let memory = KvStateOn::on(AnyMedium::default(), retention(2));
    assert!(
        memory.checkpointed_keys().unwrap().is_none(),
        "memory has none"
    );
}

/// A checkpoint of a state on pages cuts the chunks the state cut when it
/// was taken, however the state goes on.
#[test]
fn a_checkpoint_cuts_the_chunks_the_state_cut_then() {
    let dir = tempfile::tempdir().unwrap();
    let mut pages = paged(dir.path(), 2);
    assert!(pages.checkpointed_keys().unwrap().is_none(), "none yet");
    let cut = Cut::new(
        NonZeroU64::new(256).unwrap(),
        NonZeroU64::new(1024).unwrap(),
    );
    let write = |from: u16, value: u8| {
        (from..from.saturating_add(300)).fold(WriteBatch::new(), |batch, key| {
            batch.put(key.to_be_bytes(), [value; 9])
        })
    };
    let _put = pages
        .apply(Version::new(1), Command::Kv(write(0, 1)))
        .unwrap();
    let _again = pages
        .apply(Version::new(2), Command::Kv(write(100, 2)))
        .unwrap();
    checkpoint(&mut pages);
    let then = pages.to_memory().unwrap();
    let expected: Vec<Vec<u8>> = then
        .chunks(cut)
        .map(|chunk| {
            let mut bytes = Vec::new();
            chunk.sure().encode(&mut bytes).unwrap();
            bytes
        })
        .collect();
    assert!(expected.len() > 2, "several chunks");
    let keys = pages.checkpointed_keys().unwrap().unwrap();
    let mut head = Vec::new();
    then.encode_head(&mut head).unwrap();
    assert_eq!(keys.meta(), head, "the meta it was given");
    let taken = KvStateOn::reopen(&mut Reader::new(keys.meta()), keys.clone()).unwrap();
    assert_eq!(taken.version(), Version::new(2), "as of its head");
    let _later = pages
        .apply(Version::new(3), Command::Kv(write(50, 3)))
        .unwrap();
    checkpoint(&mut pages);
    assert_eq!(cut_checkpoint(&taken, cut), expected, "as it was");
    let (mut encoded, mut want) = (Vec::new(), Vec::new());
    taken.encode(&mut encoded).unwrap();
    then.encode(&mut want).unwrap();
    assert_eq!(encoded, want, "it encodes as it was");
    assert_eq!(
        taken.footprint().unwrap(),
        then.footprint().sure(),
        "its footprint as it was"
    );
    assert_eq!(
        taken.middle().unwrap(),
        then.middle().sure(),
        "its middle as it was"
    );
    for key in [0_u16, 75, 150, 299, 400, 1000] {
        let key = key.to_be_bytes();
        assert_eq!(
            taken.versions(&key).unwrap(),
            then.versions(&key).unwrap(),
            "{key:?}"
        );
    }
    let newer = pages.checkpointed_keys().unwrap().unwrap();
    let now = KvStateOn::reopen(&mut Reader::new(newer.meta()), newer.clone()).unwrap();
    assert_eq!(now.version(), Version::new(3), "the newest");
    assert_ne!(cut_checkpoint(&now, cut), expected, "what changed since");
}

mod erasure;
mod expiry;
mod fielded;
mod handover;
mod lanes;
mod leading;
mod usage;

#[test]
fn a_clear_removes_what_the_state_holds_of_its_members() {
    use crate::command::script::{Members, Op};

    let mut state = KvState::default();
    let write = WriteBatch::new()
        .put("f", "before")
        .put("h\0a", "1")
        .put("h\0b", "2")
        .put("h", "2")
        .delete("h\0b")
        .put("g", "after");
    let _written = state.apply(Version::new(1), Command::Kv(write)).sure();
    let _removed = state
        .apply(
            Version::new(2),
            Command::Kv(WriteBatch::new().delete("h\0a")),
        )
        .sure();
    let _again = state
        .apply(
            Version::new(3),
            Command::Kv(WriteBatch::new().put("h\0c", "3")),
        )
        .sure();
    let members = Members::new("h");
    let outcome = state
        .apply(
            Version::new(4),
            Command::Script(Script::new().then(Op::Clear { members })),
        )
        .sure();
    assert_eq!(
        outcome,
        Outcome::Ran {
            at: Version::new(4),
            answers: vec![Answer::Integer(1)],
        }
    );
    let left: Vec<Vec<u8>> = state
        .iter()
        .map(|entry| entry.sure().0.into_owned())
        .collect();
    assert_eq!(
        left,
        [b"f".to_vec(), b"g".to_vec()],
        "only what lies outside"
    );
}

#[test]
fn a_vertex_waits_for_a_prepared_part_that_read_a_list_it_joins() {
    use crate::across::{Primary, TxnId};
    use crate::command::two_phase::{Part, Prepare};
    use oleaph_graph::{Change, EdgeIntents, Roster, Sightings, Vgp};
    let mut state = KvState::default();
    let adding = |vgp| Change::AddNode {
        vgp: Vgp::new(vgp),
        labels: Vec::new(),
    };
    assert_eq!(state.blocks_addition(&adding(2)), None);
    let all = Roster::new(None, Vgp::new(1)..=Vgp::new(3), Roster::MOST);
    let seen = Sightings::default().listing(all, &[]);
    let nothing = Transaction::new(Version::ZERO, ReadSet::default(), WriteBatch::new());
    let part =
        Part::new(SpaceId::DEFAULT, nothing).changing(EdgeIntents::default().having_seen(seen));
    let primary = Primary::new(SpaceId::DEFAULT, "p");
    let prepare = Prepare::alone(TxnId::new(1), primary, Deadline::from_millis(9), part).unwrap();
    let listed = prepare.listed().unwrap();
    // As the shard's graph, which this state lacks, would let it.
    let moments = (Deadline::from_millis(1), Deadline::MAX);
    state.locks.lock(prepare, listed, moments);
    assert!(state.blocks_addition(&adding(2)).is_some());
    assert_eq!(state.blocks_addition(&adding(4)), None, "not in the list");
}

#[test]
fn a_clear_waits_for_a_prepared_transaction_on_a_member() {
    use crate::across::{Deadline, Primary, TxnId};
    use crate::command::script::{Members, Op};
    use crate::command::two_phase::{Part, Prepare};

    let mut state = KvState::default();
    let writes = Transaction::new(
        Version::new(0),
        ReadSet::default(),
        WriteBatch::new().put("h\0new", "x"),
    );
    let part = Part::new(SpaceId::DEFAULT, writes);
    let primary = Primary::new(SpaceId::DEFAULT, "h\0new");
    let prepare = Prepare::alone(TxnId::new(1), primary, Deadline::from_millis(100), part).unwrap();
    let _prepared = state
        .apply(Version::new(1), Command::Prepare(prepare))
        .sure();
    let members = Members::new("h");
    let outcome = state
        .apply(
            Version::new(2),
            Command::Script(Script::new().then(Op::Clear { members })),
        )
        .sure();
    assert!(
        matches!(outcome, Outcome::Aborted(Abort::Locked { ref key, .. }) if key == b"h\0new"),
        "a member it may clear is held: {outcome:?}"
    );
}

/// A bound on a one-byte key, from what a strategy drew.
fn one_byte_bound(drawn: Option<(bool, u8)>) -> Bound<Vec<u8>> {
    match drawn {
        None => Unbounded,
        Some((true, byte)) => Included(vec![byte]),
        Some((false, byte)) => Excluded(vec![byte]),
    }
}

proptest! {
    /// Counting the stored keys of a span, and finding the one at a rank,
    /// read what a walk of them reads: at the newest version from the
    /// medium's tally, at older ones by walking.
    #[test]
    fn counts_and_ranks_read_as_a_walk_does(
        batches in prop::collection::vec(prop::collection::btree_map(0_u8..24, any::<bool>(), 1..12), 1..8),
        start in proptest::option::of((any::<bool>(), 0_u8..26)),
        end in proptest::option::of((any::<bool>(), 0_u8..26)),
    ) {
        let mut state = KvState::default();
        for (version, batch) in (1_u64..).zip(&batches) {
            let batch = batch.iter().fold(WriteBatch::new(), |batch, (&key, &put)| {
                if put { batch.put(vec![key], "v") } else { batch.delete(vec![key]) }
            });
            let _outcome = state.apply(Version::new(version), Command::Kv(batch));
        }
        let (start, end) = (one_byte_bound(start), one_byte_bound(end));
        let (start, end) = (start.as_ref().map(Vec::as_slice), end.as_ref().map(Vec::as_slice));
        for version in 1..=u64::try_from(batches.len()).unwrap() {
            let view = state.view(Version::new(version)).unwrap();
            let walked: Vec<Vec<u8>> = view
                .stored_range(start, end)
                .map(|record| record.sure().0.into_owned())
                .collect();
            prop_assert_eq!(view.count_stored(start, end).sure(), u64::try_from(walked.len()).unwrap());
            for index in 0..=walked.len() {
                let found = view.nth_stored(start, end, u64::try_from(index).unwrap()).sure();
                prop_assert_eq!(found.map(Cow::into_owned), walked.get(index).cloned(), "#{} at {}", index, version);
            }
        }
    }
}

/// A start and an end.
type Bounds<'a> = (Bound<&'a [u8]>, Bound<&'a [u8]>);

#[test]
fn pages_count_and_rank_as_memory_does() {
    let dir = tempfile::tempdir().unwrap();
    let (mut memory, mut pages) = (KvState::default(), paged(dir.path(), 16));
    let batches = [
        WriteBatch::new()
            .put("a", "1")
            .put("b", "2")
            .put("c", "3")
            .put("d", "4"),
        WriteBatch::new().delete("b").put("e", "5"),
        WriteBatch::new().delete("e").put("b", "6").delete("c"),
    ];
    for (version, batch) in (1_u64..).zip(batches) {
        let _memory = memory.apply(Version::new(version), Command::Kv(batch.clone()));
        let _pages = pages.apply(Version::new(version), Command::Kv(batch));
    }
    let bounds: [Bounds<'_>; 3] = [
        (Unbounded, Unbounded),
        (Excluded(b"a"), Included(b"d")),
        (Included(b"b"), Excluded(b"d")),
    ];
    for (start, end) in bounds {
        let (memory, pages) = (memory.latest(), pages.latest());
        let count = memory.count_stored(start, end).sure();
        assert_eq!(pages.count_stored(start, end).unwrap(), count);
        for index in 0..=count {
            assert_eq!(
                pages.nth_stored(start, end, index).unwrap(),
                memory.nth_stored(start, end, index).sure()
            );
        }
    }
    assert_eq!(memory.latest().count_stored(Unbounded, Unbounded).sure(), 3);
    assert_eq!(
        memory
            .latest()
            .nth_stored(Excluded(b"a"), Unbounded, 1)
            .sure(),
        Some(Cow::Borrowed(&b"d"[..]))
    );
}

#[test]
fn a_key_written_on_every_version_is_swept_in_steps_alike_after_a_restore() {
    let mut state = KvState::new(retention(64));
    let put = |state: &mut KvState, version: u64| {
        let batch = WriteBatch::new().put("hot", version.to_string());
        let _put = state
            .apply(Version::new(version), Command::Kv(batch))
            .sure();
    };
    let mut longest = 0;
    for version in 1..=300 {
        put(&mut state, version);
        let mut history = Vec::new();
        let versions = state.versions(b"hot").sure().unwrap();
        versions.encode(&mut history).unwrap();
        let kept: u32 = Reader::new(&history).read().unwrap();
        longest = longest.max(kept);
    }
    assert!((64..=73).contains(&longest), "an eighth late: {longest}");
    let mut encoded = Vec::new();
    state.encode(&mut encoded).unwrap();
    let mut restored = KvState::decode(&mut Reader::new(&encoded)).unwrap();
    for version in 301..=400 {
        put(&mut state, version);
        put(&mut restored, version);
        assert_eq!(
            state.versions(b"hot").sure(),
            restored.versions(b"hot").sure(),
            "at {version}"
        );
    }
    assert!(
        state.view(Version::new(400 - 65)).is_err(),
        "behind the horizon, kept or not"
    );
}
