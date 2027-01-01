//! Counting the stored keys of a span, and finding the one at a rank.

use super::*;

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
