//! Values by numbers that lie close together, whose clones share them.

use std::ops::RangeInclusive;
use std::sync::Arc;

use lara_graph::NodeId;

use crate::id::GlobalVertexId;
use crate::partitions::memory::Aside;

/// How many values a block has, and how many blocks a page.
const EACH: usize = 1 << 8;

/// A value with one to spare, which says that there is none.
pub(super) trait Spared: Copy + PartialEq + Send + Sync + 'static {
    /// The value that none has.
    const NONE: Self;
}

impl Spared for NodeId {
    // A graph holds one node fewer than there are numbers.
    const NONE: Self = Self::new(u32::MAX);
}

impl Spared for GlobalVertexId {
    const NONE: Self = Self::NOWHERE;
}

type Block<T> = [T; EACH];
type Page<T> = [Option<Arc<Block<T>>>; EACH];

/// Values by number, in blocks that clones share until one of them changes
/// one, as they do a graph's pages. Numbers with no value near them take no
/// room.
#[derive(Debug, Clone)]
pub(super) struct Dense<T: Send + Sync + 'static> {
    pages: Aside<Option<Arc<Page<T>>>>,
}

impl<T: Send + Sync + 'static> Default for Dense<T> {
    fn default() -> Self {
        Self {
            pages: Aside::default(),
        }
    }
}

/// The page of `number`, the block in it, and its place there.
fn place(number: u32) -> [usize; 3] {
    let number = usize::try_from(number).unwrap_or(usize::MAX);
    let block = number.div_euclid(EACH);
    [
        block.div_euclid(EACH),
        block.rem_euclid(EACH),
        number.rem_euclid(EACH),
    ]
}

impl<T: Spared> Dense<T> {
    /// The value of `number`, if it has one.
    pub(super) fn get(&self, number: u32) -> Option<T> {
        let [page, block, within] = place(number);
        let block = self.pages.get(page)?.as_ref()?.get(block)?.as_ref()?;
        block.get(within).copied().filter(|value| *value != T::NONE)
    }

    /// Has `value` be that of `number`.
    pub(super) fn insert(&mut self, number: u32, value: T) {
        let [page, block, within] = place(number);
        if self.pages.len() <= page {
            self.pages.resize(page.saturating_add(1), None);
        }
        if let Some(page) = self.pages.get_mut(page)
            && let page = page.get_or_insert_with(|| Arc::new([const { None }; EACH]))
            && let Some(block) = Arc::make_mut(page).get_mut(block)
            && let block = block.get_or_insert_with(|| Arc::new([T::NONE; EACH]))
            && let Some(at) = Arc::make_mut(block).get_mut(within)
        {
            *at = value;
        }
    }

    /// Takes the value of `number` away, if it has one.
    pub(super) fn remove(&mut self, number: u32) {
        if self.get(number).is_some() {
            self.insert(number, T::NONE);
        }
    }

    /// The values of `numbers`, ascending.
    pub(super) fn range(
        &self,
        numbers: RangeInclusive<u32>,
    ) -> impl Iterator<Item = (u32, T)> + use<'_, T> {
        let ([first, ..], [last, ..]) = (place(*numbers.start()), place(*numbers.end()));
        let pages = self.pages.iter().enumerate();
        let pages = pages.take(last.saturating_add(1)).skip(first);
        let blocks = pages.filter_map(|(at, page)| Some((at, page.as_deref()?)));
        let blocks = blocks.flat_map(|(at, page)| {
            page.iter()
                .enumerate()
                .filter_map(move |(within, block)| Some((at, within, block.as_deref()?)))
        });
        let values = blocks.flat_map(|(page, block, values)| {
            let before = page.saturating_mul(EACH).saturating_add(block);
            let from = u32::try_from(before.saturating_mul(EACH)).unwrap_or(u32::MAX);
            (from..).zip(values.iter().copied())
        });
        values.filter(move |(number, value)| numbers.contains(number) && *value != T::NONE)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use proptest::collection::vec;
    use proptest::prelude::*;

    use super::*;

    /// Numbers within a block, across blocks and across pages, and the last.
    fn number() -> impl Strategy<Value = u32> {
        prop_oneof![
            0..4_u32,
            250..260_u32,
            65_530..65_540_u32,
            196_600..196_620_u32,
        ]
    }

    proptest! {
        #[test]
        fn it_holds_what_a_map_does(
            changes in vec((number(), any::<Option<u16>>()), 0..60),
            at in 0..60_usize,
            range in (number(), number()),
        ) {
            let mut dense = Dense::default();
            let mut model = BTreeMap::new();
            let mut before = (dense.clone(), model.clone());
            for (turn, (number, value)) in changes.into_iter().enumerate() {
                if turn == at {
                    before = (dense.clone(), model.clone());
                }
                if let Some(value) = value {
                    let node = NodeId::new(value.into());
                    dense.insert(number, node);
                    let _old = model.insert(number, node);
                } else {
                    dense.remove(number);
                    let _old = model.remove(&number);
                }
                prop_assert_eq!(dense.get(number), model.get(&number).copied());
            }
            let (from, to) = (range.0.min(range.1), range.0.max(range.1));
            let same = |kept: &Dense<NodeId>, map: &BTreeMap<u32, NodeId>| {
                let own = |(number, node): (&u32, &NodeId)| (*number, *node);
                kept.range(0..=u32::MAX).eq(map.iter().map(own))
                    && kept.range(from..=to).eq(map.range(from..=to).map(own))
            };
            prop_assert!(same(&dense, &model), "{:?} is not {:?}", dense, model);
            prop_assert!(same(&before.0, &before.1), "a copy: {:?}", before);
        }
    }
}
