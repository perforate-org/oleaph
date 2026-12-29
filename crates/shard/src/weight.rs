//! How much a shard holds, its keys and its graph together, and where that
//! halves.

use std::borrow::Cow;

use oleaph_graph::Partitions;
use oleaph_storage::group::{Slot, slot, whole};
use oleaph_storage::{Footprint, KvStateOn, Medium};

/// What a shard holds: its keys, and the bytes each partition of its graph
/// takes, in the order of the slots they go with, among the keys.
#[derive(Debug)]
pub(crate) struct Weight<'s, M> {
    kv: &'s KvStateOn<M>,
    partitions: Vec<(Slot, u64)>,
}

impl<'s, M: Medium> Weight<'s, M> {
    /// What a shard with the keys of `kv` and the graph `graph` holds.
    pub(crate) fn of(kv: &'s KvStateOn<M>, graph: &Partitions) -> Self {
        let partitions = graph
            .footprints()
            .filter_map(|(vgp, bytes)| Some((Slot::new(vgp.get())?, bytes)))
            .collect();
        Self { kv, partitions }
    }

    /// The bytes of it all.
    pub(crate) fn footprint(&self) -> Result<Footprint, M::Error> {
        let graph = self
            .partitions
            .iter()
            .fold(0_u64, |sum, (_, bytes)| sum.saturating_add(*bytes));
        Ok(self.kv.footprint()?.saturating_add(Footprint::new(graph)))
    }

    /// The key to split the shard at so that what it holds is cut in two
    /// halves as nearly even as whole keys and partitions allow, as
    /// [`KvStateOn::middle`] cuts its keys: past the key or partition with
    /// which those up to it take half. A partition stays with the keys of
    /// its slot, and the keys of a slot together. `None` when no split
    /// leaves both sides something.
    pub(crate) fn middle(&self) -> Result<Option<Vec<u8>>, M::Error> {
        if self.partitions.is_empty() {
            return Ok(self.kv.middle()?.map(Cow::into_owned));
        }
        // Half rounded up, so an even cut is taken at once.
        let half = self.footprint()?.bytes().div_ceil(2);
        let mut before = 0_u64;
        for (slot, bytes) in &self.partitions {
            let start = slot.start();
            // The key up to where the partition begins with which half is
            // reached, if `graph` bytes of partitions come before it.
            let reached = |graph: u64| -> Result<_, M::Error> {
                let key = self.kv.reaching(half.saturating_sub(graph))?;
                Ok(key.filter(|key| key.as_ref() <= start.as_slice()))
            };
            if let Some(key) = reached(before)? {
                return self.past(&key);
            }
            before = before.saturating_add(*bytes);
            if before >= half || reached(before)?.is_some() {
                return self.around(*slot);
            }
        }
        let Some(key) = self.kv.reaching(half.saturating_sub(before))? else {
            return Ok(None);
        };
        self.past(&key)
    }

    /// The first place past `key` to split at.
    fn past(&self, key: &[u8]) -> Result<Option<Vec<u8>>, M::Error> {
        if let Some(slot) = slot(key) {
            return self.around(slot);
        }
        let mut slots = self.partitions.iter().map(|(slot, _)| *slot);
        let following = slots.find(|slot| slot.start().as_slice() >= key);
        // The key where a slot starts is of no slot, but no split takes it
        // from the slot's partition.
        if let Some(slot) = following.filter(|slot| slot.start().as_slice() == key) {
            return self.around(slot);
        }
        let next = self.kv.after(key)?;
        let partition = following.map(Slot::start);
        let at = match (next.as_deref(), &partition) {
            (Some(next), Some(start)) if next >= start.as_slice() => start.as_slice(),
            (Some(next), _) => whole(next).unwrap_or(next),
            (None, Some(start)) => start.as_slice(),
            (None, None) => key,
        };
        Ok(self.holds_before(at)?.then(|| at.to_vec()))
    }

    /// The end of `slot`, or its start when nothing is past its end.
    fn around(&self, slot: Slot) -> Result<Option<Vec<u8>>, M::Error> {
        if let Some(next) = slot.get().checked_add(1).and_then(Slot::new) {
            let end = next.start();
            let held = self.partitions.iter().any(|(other, _)| *other > slot);
            if held || self.kv.after(&end)?.is_some() {
                return Ok(Some(end.to_vec()));
            }
        }
        let start = slot.start();
        Ok(self.holds_before(&start)?.then(|| start.to_vec()))
    }

    /// Whether the shard holds anything before `at`.
    fn holds_before(&self, at: &[u8]) -> Result<bool, M::Error> {
        let first = self.partitions.first();
        let partition = first.is_some_and(|(slot, _)| slot.start().as_slice() < at);
        Ok(partition || self.kv.holds_before(at)?)
    }
}

/// The bytes that `graph` takes, all partitions together.
pub(crate) fn graph_footprint(graph: &Partitions) -> Footprint {
    let bytes = graph.footprints().map(|(_, bytes)| bytes);
    Footprint::new(bytes.fold(0, u64::saturating_add))
}

/// The key to split a shard at so that its graph, `graph`, is cut in two
/// halves as nearly even as whole partitions allow, whatever its keys take.
/// `None` when the graph is of one partition, which no split cuts: another
/// split would only take keys from beside it, again and again.
pub(crate) fn graph_middle(graph: &Partitions) -> Option<Vec<u8>> {
    let half = graph_footprint(graph).bytes().div_ceil(2);
    let mut before = 0_u64;
    let mut partitions = graph.footprints().peekable();
    let mut parted = None;
    while let Some((_, bytes)) = partitions.next() {
        // Nothing is past the last, so the cut stays before it.
        let Some((next, _)) = partitions.peek() else {
            break;
        };
        parted = Slot::new(next.get());
        before = before.saturating_add(bytes);
        if before >= half {
            break;
        }
    }
    Some(parted?.start().to_vec())
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use oleaph_graph::{Change, Vgp};
    use oleaph_storage::group::{Slot, reserved, slot};
    use oleaph_storage::{Command, Sure as _, Version, WriteBatch};
    use proptest::prelude::*;

    use super::graph_middle;
    use crate::reading::Reading;
    use crate::state::ShardState;

    /// What the state is made of: the keys, by their bytes, and the vertices
    /// each partition holds.
    #[derive(Debug, Clone)]
    struct Contents {
        keys: BTreeMap<Vec<u8>, usize>,
        partitions: BTreeMap<u16, usize>,
    }

    /// A few keys before the slots, in them and after them, and a few
    /// partitions, the last slot's among them.
    fn contents() -> impl Strategy<Value = Contents> {
        let slots = || prop_oneof![0_u16..6, Just(Slot::LAST.get())];
        let keys = prop_oneof![
            "[a-f]".prop_map(String::into_bytes),
            Just(vec![0]),
            (slots(), 0_u8..3)
                .prop_map(|(number, own)| { reserved(Slot::new(number).unwrap(), &[own]) }),
        ];
        // A partition takes 16 KiB and more.
        let sizes = prop_oneof![0_usize..100, 0_usize..60_000];
        (
            proptest::collection::btree_map(keys, sizes, 0..8),
            proptest::collection::btree_map(slots(), 1_usize..800, 0..5),
        )
            .prop_map(|(keys, partitions)| Contents { keys, partitions })
    }

    fn state(contents: &Contents) -> ShardState {
        let mut state = ShardState::default();
        let mut version = 0_u64;
        let mut apply = |command| {
            version = version.checked_add(1).unwrap();
            let _applied = state.apply(Version::new(version), command).sure();
        };
        for (key, len) in &contents.keys {
            let batch = WriteBatch::new().put(key.clone(), vec![7; *len]);
            apply(Command::Kv(batch));
        }
        for (vgp, vertices) in &contents.partitions {
            for _ in 0..*vertices {
                apply(Command::Graph(Change::AddNode {
                    vgp: Vgp::new(*vgp),
                    labels: Vec::new(),
                }));
            }
        }
        state
    }

    /// What no split takes apart, by where it begins, with the bytes it
    /// takes: a key of no slot, or a slot with its keys and its partition.
    fn units(contents: &Contents) -> Vec<(Vec<u8>, u64)> {
        let empty = Contents {
            keys: BTreeMap::new(),
            partitions: BTreeMap::new(),
        };
        let alone = |one: &Contents| {
            let state = state(one);
            Reading::from(&state).footprint().sure().bytes()
        };
        let mut units = BTreeMap::<Vec<u8>, u64>::new();
        for (key, len) in &contents.keys {
            let begins = slot(key).map_or_else(|| key.clone(), |slot| slot.start().to_vec());
            let mut one = empty.clone();
            let _none = one.keys.insert(key.clone(), *len);
            let unit = units.entry(begins).or_default();
            *unit = unit.checked_add(alone(&one)).unwrap();
        }
        for (vgp, vertices) in &contents.partitions {
            let mut one = empty.clone();
            let _none = one.partitions.insert(*vgp, *vertices);
            let begins = Slot::new(*vgp).unwrap().start().to_vec();
            let unit = units.entry(begins).or_default();
            *unit = unit.checked_add(alone(&one)).unwrap();
        }
        units.into_iter().collect()
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(128))]

        /// The left half ends with the unit with which half is reached, or
        /// before it when it is the last.
        #[test]
        fn a_shard_halves_between_units(contents in contents()) {
            let state = state(&contents);
            let units = units(&contents);
            let total: u64 = units.iter().map(|(_, bytes)| bytes).sum();
            let reading = Reading::from(&state);
            prop_assert_eq!(reading.footprint().sure().bytes(), total, "all of it is counted");
            let mut taken = 0_u64;
            let reached = units.iter().position(|(_, bytes)| {
                taken = taken.saturating_add(*bytes);
                taken >= total.div_ceil(2)
            });
            let left = units
                .len()
                .checked_sub(1)
                .filter(|others| *others > 0)
                .map(|others| reached.unwrap().saturating_add(1).min(others));
            let cut = reading.middle().sure();
            prop_assume!(!contents.partitions.is_empty());
            let before = cut.map(|at| units.iter().filter(|(begins, _)| *begins < at).count());
            prop_assert_eq!(before, left);
        }
    }

    #[test]
    fn a_key_where_a_slot_starts_stays_with_its_partition() {
        let start = |number| Slot::new(number).unwrap().start().to_vec();
        let contents = Contents {
            keys: [(start(3), 100_000), (b"a".to_vec(), 1)].into(),
            partitions: [(3, 1), (9, 1)].into(),
        };
        let state = state(&contents);
        let cut = Reading::from(&state).middle().sure();
        assert_eq!(cut, Some(start(4)), "past the partition");
    }

    #[test]
    fn a_graph_halves_between_partitions_whatever_the_keys_take() {
        let start = |number| Some(Slot::new(number).unwrap().start().to_vec());
        let cut = |partitions: &[(u16, usize)]| {
            let contents = Contents {
                keys: [(b"a".to_vec(), 100_000), (b"zz".to_vec(), 100_000)].into(),
                partitions: partitions.iter().copied().collect(),
            };
            graph_middle(state(&contents).graph())
        };
        assert_eq!(cut(&[(3, 10), (5, 10), (9, 10), (11, 10)]), start(9));
        assert_eq!(cut(&[(3, 10), (5, 10), (9, 10)]), start(9), "past half");
        assert_eq!(cut(&[(3, 10), (9, 800)]), start(9), "before the last");
        assert_eq!(cut(&[(3, 800), (9, 10)]), start(9), "past the first");
        assert_eq!(cut(&[(3, 800)]), None, "one partition stays whole");
        assert_eq!(cut(&[]), None, "no graph");
    }

    #[test]
    fn a_shard_of_graph_alone_halves_between_partitions() {
        let contents = Contents {
            keys: BTreeMap::new(),
            partitions: [(3, 10), (5, 10), (9, 10), (11, 10)].into(),
        };
        let start = |number| Some(Slot::new(number).unwrap().start().to_vec());
        let four = state(&contents);
        assert_eq!(
            Reading::from(&four).middle().sure(),
            start(6),
            "in two and two"
        );
        let one = state(&Contents {
            partitions: [(3, 10)].into(),
            ..contents
        });
        assert_eq!(Reading::from(&one).middle().sure(), None, "one partition");
    }
}
