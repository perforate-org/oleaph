//! Values by partition, whose copies share them.

use std::collections::BTreeMap;
use std::ops::RangeInclusive;
use std::sync::Arc;

use crate::id::Vgp;

/// How many partitions lie in one block.
const BLOCK: usize = 1 << 7;

/// The values of partitions one after another, each shared by itself.
type Block<P> = Vec<Option<Arc<P>>>;

/// Values by partition. A clone costs a reference count for each block, and
/// a change after it copies the one value and which others its block has.
#[derive(Debug)]
pub(super) struct Table<P> {
    /// The blocks that hold anything, or did, by their numbers. Each is full.
    blocks: BTreeMap<u32, Arc<Block<P>>>,
    /// How many values there are.
    count: usize,
}

impl<P> Clone for Table<P> {
    fn clone(&self) -> Self {
        Self {
            blocks: self.blocks.clone(),
            count: self.count,
        }
    }
}

impl<P> Default for Table<P> {
    fn default() -> Self {
        Self {
            blocks: BTreeMap::new(),
            count: 0,
        }
    }
}

/// The block that `vgp` lies in, and its place there.
fn place(vgp: Vgp) -> (u32, usize) {
    let number = vgp.get();
    let within = usize::try_from(number).unwrap_or(0) % BLOCK;
    (number >> BLOCK.ilog2(), within)
}

/// The partition at each place of block `block`.
fn partitions(block: u32) -> impl Iterator<Item = Vgp> {
    (block << BLOCK.ilog2()..).map(Vgp::new)
}

impl<P> Table<P> {
    /// How many it holds.
    pub(super) const fn len(&self) -> usize {
        self.count
    }

    /// The value of `vgp`, if it holds one.
    pub(super) fn get(&self, vgp: Vgp) -> Option<&P> {
        let (block, within) = place(vgp);
        self.blocks.get(&block)?.get(within)?.as_deref()
    }

    /// Whether it holds a value of `vgp`.
    pub(super) fn has(&self, vgp: Vgp) -> bool {
        self.get(vgp).is_some()
    }

    /// The values of `vgps`, ascending.
    pub(super) fn range(
        &self,
        vgps: &RangeInclusive<Vgp>,
    ) -> impl Iterator<Item = (Vgp, &P)> + use<'_, P> {
        let vgps = vgps.clone();
        let ((first, _), (last, _)) = (place(*vgps.start()), place(*vgps.end()));
        // None, for a range that ends before it starts.
        let blocks = self.blocks.range(first..=last.max(first));
        let values = blocks.flat_map(|(number, block)| partitions(*number).zip(&**block));
        let values = values.filter(move |(vgp, _)| vgps.contains(vgp));
        values.filter_map(|(vgp, value)| Some((vgp, value.as_deref()?)))
    }

    /// All the values, by their partitions ascending.
    pub(super) fn iter(&self) -> impl Iterator<Item = (Vgp, &P)> + use<'_, P> {
        self.range(&(Vgp::FIRST..=Vgp::NOWHERE))
    }

    /// Where the value of `vgp` goes, in a block that no copy shares.
    fn slot(&mut self, vgp: Vgp) -> Option<&mut Option<Arc<P>>> {
        let (block, within) = place(vgp);
        let block = self.blocks.entry(block);
        let block = block.or_insert_with(|| Arc::new(vec![None; BLOCK]));
        Arc::make_mut(block).get_mut(within)
    }
}

impl<P: Clone> Table<P> {
    /// The value of `vgp`, to change: a copy of its own, if others share it.
    pub(super) fn get_mut(&mut self, vgp: Vgp) -> Option<&mut P> {
        if !self.has(vgp) {
            return None;
        }
        self.slot(vgp)?.as_mut().map(Arc::make_mut)
    }

    /// Has `value` be that of `vgp`, in place of any other.
    pub(super) fn insert(&mut self, vgp: Vgp, value: P) {
        let before = self.slot(vgp).map(|slot| slot.replace(Arc::new(value)));
        if matches!(before, Some(None)) {
            self.count = self.count.saturating_add(1);
        }
    }

    /// Takes the value of `vgp` out, if it holds one.
    pub(super) fn remove(&mut self, vgp: Vgp) -> Option<P> {
        if !self.has(vgp) {
            return None;
        }
        let value = self.slot(vgp)?.take()?;
        self.count = self.count.saturating_sub(1);
        Some(Arc::unwrap_or_clone(value))
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use proptest::prelude::*;

    use super::{Table, Vgp};

    type Model = BTreeMap<u32, u8>;

    #[derive(Debug, Clone)]
    enum Op {
        Insert(u32, u8),
        Change(u32, u8),
        Remove(u32),
    }

    /// Some partitions, of several blocks and near the ends of them.
    fn vgp() -> impl Strategy<Value = u32> {
        prop_oneof![
            120..136_u32,
            0..4_u32,
            Vgp::LAST.get().saturating_sub(3)..=Vgp::LAST.get(),
        ]
    }

    fn op() -> impl Strategy<Value = Op> {
        let one = || (vgp(), any::<u8>());
        prop_oneof![
            4 => one().prop_map(|(vgp, value)| Op::Insert(vgp, value)),
            4 => one().prop_map(|(vgp, value)| Op::Change(vgp, value)),
            2 => vgp().prop_map(Op::Remove),
        ]
    }

    fn all(table: &Table<u8>) -> Model {
        assert_eq!(table.len(), table.iter().count());
        table
            .iter()
            .map(|(vgp, value)| (vgp.get(), *value))
            .collect()
    }

    fn table(values: impl IntoIterator<Item = (u32, u8)>) -> Table<u8> {
        let mut table = Table::default();
        for (vgp, value) in values {
            table.insert(Vgp::new(vgp), value);
        }
        table
    }

    proptest! {
        #[test]
        fn it_holds_what_a_btree_map_does(ops in prop::collection::vec(op(), 0..64)) {
            let mut held = Table::default();
            let mut model = Model::new();
            for op in ops {
                let before = (held.clone(), model.clone());
                match op {
                    Op::Insert(vgp, value) => {
                        held.insert(Vgp::new(vgp), value);
                        let _before = model.insert(vgp, value);
                    }
                    Op::Change(vgp, value) => {
                        let there = held.get_mut(Vgp::new(vgp)).map(|kept| *kept = value);
                        let wanted = model.get_mut(&vgp).map(|kept| *kept = value);
                        prop_assert_eq!(there, wanted);
                    }
                    Op::Remove(vgp) => {
                        prop_assert_eq!(held.remove(Vgp::new(vgp)), model.remove(&vgp));
                    }
                }
                prop_assert_eq!(all(&held), model.clone());
                prop_assert_eq!(all(&before.0), before.1.clone(), "a copy stays as it was");
            }
        }

        #[test]
        fn a_range_is_part_of_all(values in prop::collection::btree_map(vgp(), 0..9_u8, 0..20), ends in (vgp(), vgp())) {
            let held = table(values.clone());
            let (first, last) = (ends.0.min(ends.1), ends.0.max(ends.1));
            let range = held.range(&(Vgp::new(first)..=Vgp::new(last)));
            let range: Model = range.map(|(vgp, value)| (vgp.get(), *value)).collect();
            let wanted: Model = values.range(first..=last).map(|(vgp, value)| (*vgp, *value)).collect();
            prop_assert_eq!(range, wanted);
            prop_assert!(!held.has(Vgp::new(77)));
        }
    }
}
