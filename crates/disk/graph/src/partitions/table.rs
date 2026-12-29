//! Values by partition, whose copies share them.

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
    /// The blocks, up to the last that holds anything. Each is full.
    blocks: Vec<Option<Arc<Block<P>>>>,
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
            blocks: Vec::new(),
            count: 0,
        }
    }
}

/// The block that `vgp` lies in, and its place there.
fn place(vgp: Vgp) -> (usize, usize) {
    let number = usize::from(vgp.get());
    (number >> BLOCK.ilog2(), number % BLOCK)
}

/// The partition at `number`.
fn numbered(number: usize) -> Option<Vgp> {
    let number = u16::try_from(number).ok();
    number.map(Vgp::new)
}

impl<P> Table<P> {
    /// How many it holds.
    pub(super) const fn len(&self) -> usize {
        self.count
    }

    /// The value of `vgp`, if it holds one.
    pub(super) fn get(&self, vgp: Vgp) -> Option<&P> {
        let (block, within) = place(vgp);
        let block = self.blocks.get(block)?.as_deref()?;
        block.get(within)?.as_deref()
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
        let (first, last) = (vgps.start().get(), vgps.end().get());
        let (first, last) = (usize::from(first), usize::from(last));
        let (skipped, _) = place(*vgps.start());
        let blocks = (0_usize..).step_by(BLOCK).zip(&self.blocks);
        let blocks = blocks.skip(skipped);
        let blocks = blocks.take_while(move |(from, _)| *from <= last);
        let values = blocks.filter_map(|(from, block)| Some((from, block.as_deref()?)));
        let values = values.flat_map(|(from, block)| (from..).zip(block));
        let values = values.filter(move |(number, _)| (first..=last).contains(number));
        values.filter_map(|(number, value)| Some((numbered(number)?, value.as_deref()?)))
    }

    /// All the values, by their partitions ascending.
    pub(super) fn iter(&self) -> impl Iterator<Item = (Vgp, &P)> + use<'_, P> {
        self.range(&(Vgp::new(0)..=Vgp::new(Vgp::COUNT.saturating_sub(1))))
    }

    /// Where the value of `vgp` goes, in a block that no copy shares.
    fn slot(&mut self, vgp: Vgp) -> Option<&mut Option<Arc<P>>> {
        let (block, within) = place(vgp);
        if self.blocks.len() <= block {
            self.blocks.resize(block.checked_add(1)?, None);
        }
        let block = self.blocks.get_mut(block)?;
        let block = block.get_or_insert_with(|| Arc::new(vec![None; BLOCK]));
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
        self.share(vgp, Arc::new(value));
    }

    /// As [`Self::insert`], of a value that others may have too.
    fn share(&mut self, vgp: Vgp, value: Arc<P>) {
        let before = self.slot(vgp).map(|slot| slot.replace(value));
        if matches!(before, Some(None)) {
            self.count = self.count.saturating_add(1);
        }
    }

    /// Takes the value of `vgp` out, if it holds one.
    pub(super) fn remove(&mut self, vgp: Vgp) -> Option<P> {
        self.unshare(vgp).map(Arc::unwrap_or_clone)
    }

    fn unshare(&mut self, vgp: Vgp) -> Option<Arc<P>> {
        if !self.has(vgp) {
            return None;
        }
        let value = self.slot(vgp)?.take()?;
        self.count = self.count.saturating_sub(1);
        Some(value)
    }

    /// Has the value that `other` holds of `vgp`, if it holds one, be here
    /// too.
    pub(super) fn copy_from(&mut self, other: &Self, vgp: Vgp) {
        let (block, within) = place(vgp);
        let block = other.blocks.get(block).and_then(Option::as_deref);
        let value = block.and_then(|block| block.get(within)?.clone());
        if let Some(value) = value {
            self.share(vgp, value);
        }
    }

    /// Takes the values from `at` on out.
    pub(super) fn split_off(&mut self, at: Vgp) -> Self {
        let last = Vgp::new(Vgp::COUNT.saturating_sub(1));
        let from: Vec<_> = self.range(&(at..=last)).map(|(vgp, _)| vgp).collect();
        let mut split = Self::default();
        for vgp in from {
            if let Some(value) = self.unshare(vgp) {
                split.share(vgp, value);
            }
        }
        split
    }

    /// Takes all the values of `other`, in place of its own.
    pub(super) fn take_in(&mut self, mut other: Self) {
        let vgps: Vec<_> = other.iter().map(|(vgp, _)| vgp).collect();
        for vgp in vgps {
            if let Some(value) = other.unshare(vgp) {
                self.share(vgp, value);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use proptest::prelude::*;

    use super::{Table, Vgp};

    type Model = BTreeMap<u16, u8>;

    #[derive(Debug, Clone)]
    enum Op {
        Insert(u16, u8),
        Change(u16, u8),
        Remove(u16),
        CopyFrom(u16),
        SplitOff(u16),
        TakeIn(Vec<(u16, u8)>),
    }

    /// Some partitions, of several blocks and near the ends of them.
    fn vgp() -> impl Strategy<Value = u16> {
        prop_oneof![120..136_u16, 0..4_u16, 16_380..16_384_u16]
    }

    fn op() -> impl Strategy<Value = Op> {
        let one = || (vgp(), any::<u8>());
        prop_oneof![
            4 => one().prop_map(|(vgp, value)| Op::Insert(vgp, value)),
            4 => one().prop_map(|(vgp, value)| Op::Change(vgp, value)),
            2 => vgp().prop_map(Op::Remove),
            1 => vgp().prop_map(Op::CopyFrom),
            1 => vgp().prop_map(Op::SplitOff),
            1 => prop::collection::vec(one(), 0..4).prop_map(Op::TakeIn),
        ]
    }

    fn all(table: &Table<u8>) -> Model {
        assert_eq!(table.len(), table.iter().count());
        table
            .iter()
            .map(|(vgp, value)| (vgp.get(), *value))
            .collect()
    }

    fn table(values: impl IntoIterator<Item = (u16, u8)>) -> Table<u8> {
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
            let (mut old, mut was) = (held.clone(), model.clone());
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
                    Op::CopyFrom(vgp) => {
                        held.copy_from(&old, Vgp::new(vgp));
                        model.extend(was.get(&vgp).map(|value| (vgp, *value)));
                    }
                    Op::SplitOff(vgp) => {
                        let split = held.split_off(Vgp::new(vgp));
                        prop_assert_eq!(all(&split), model.split_off(&vgp));
                    }
                    Op::TakeIn(more) => {
                        held.take_in(table(more.iter().copied()));
                        model.extend(more);
                    }
                }
                prop_assert_eq!(all(&held), model.clone());
                prop_assert_eq!(all(&before.0), before.1.clone(), "a copy stays as it was");
                (old, was) = before;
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
