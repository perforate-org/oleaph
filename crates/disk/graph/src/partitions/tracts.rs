//! The tracts a shard holds, each a run of partitions in one graph.

use std::collections::BTreeMap;
use std::ops::{Bound, RangeInclusive};
use std::sync::Arc;

use lara_graph::memory::Memory;

use crate::id::{Tract, Vgp};
use crate::partitions::Error;
use crate::partitions::tract::TractGraph;

/// Tracts of which no two have a partition in common, by their first
/// partitions. Copies share them until one of them changes one.
#[derive(Debug, Clone)]
pub(super) struct Tracts<M: Memory> {
    held: BTreeMap<Vgp, Arc<TractGraph<M>>>,
    /// The partitions that are the shard's, held yet or not: a tract made for
    /// one of them takes in those around it too.
    cover: Cover,
}

/// The partitions that are a shard's, in runs, ascending.
#[derive(Debug, Clone)]
struct Cover(Vec<Tract>);

impl Cover {
    /// `runs`, ascending, none of which touches another.
    const fn of(runs: Vec<Tract>) -> Self {
        Self(runs)
    }

    /// The run that `vgp` is in, or `vgp` alone where it is not the shard's.
    fn around(&self, vgp: Vgp) -> Tract {
        let run = self.0.iter().find(|run| run.contains(vgp));
        run.copied().unwrap_or_else(|| Tract::of(vgp))
    }

    /// Takes out the partitions from `at` on.
    fn split_off(&mut self, at: Vgp) -> Self {
        let (mut before, mut from) = (Vec::new(), Vec::new());
        for run in std::mem::take(&mut self.0) {
            if let Some([one, other]) = run.cut(at) {
                before.push(one);
                from.push(other);
            } else if run.first() < at {
                before.push(run);
            } else {
                from.push(run);
            }
        }
        self.0 = before;
        Self(from)
    }
}

impl<M: Memory> Default for Tracts<M> {
    fn default() -> Self {
        Self {
            held: BTreeMap::new(),
            cover: Cover::of(vec![Tract::EVERY]),
        }
    }
}

impl<M: Memory + PartialEq> PartialEq for Tracts<M> {
    fn eq(&self, other: &Self) -> bool {
        // What is the shard's follows from the keys it holds.
        self.held == other.held
    }
}

impl<M: Memory> Tracts<M> {
    /// Has `cover` be all the partitions that are the shard's.
    pub(super) fn cover(&mut self, cover: Vec<Tract>) {
        self.cover = Cover::of(cover);
    }

    /// The tract that `vgp` is in, if one held is.
    pub(super) fn get(&self, vgp: Vgp) -> Option<&TractGraph<M>> {
        let (_, held) = self.held.range(..=vgp).next_back()?;
        held.tract().contains(vgp).then_some(&**held)
    }

    /// `tract`, if it is held as it is.
    pub(super) fn exactly(&self, tract: Tract) -> Option<&TractGraph<M>> {
        self.get(tract.first()).filter(|held| held.tract() == tract)
    }

    /// Each held, ascending.
    pub(super) fn iter(&self) -> impl Iterator<Item = &TractGraph<M>> {
        self.held.values().map(|held| &**held)
    }

    /// Those that have one of `vgps`, ascending.
    pub(super) fn among(
        &self,
        vgps: &RangeInclusive<Vgp>,
    ) -> impl Iterator<Item = &TractGraph<M>> + use<'_, M> {
        let (first, last) = (*vgps.start(), *vgps.end());
        // The one before may go on into them.
        let from = self.get(first).map_or(first, |held| held.tract().first());
        let held = self.held.range(from..=last.max(from));
        let held = held.map(|(_, held)| &**held);
        held.filter(move |held| held.tract().first() <= last)
    }

    /// The most partitions around `vgp` that a new tract may have: those of
    /// the shard that no other has, or `vgp` alone where it is not the shard's.
    pub(super) fn around(&self, vgp: Vgp) -> Tract {
        let cover = self.cover.around(vgp);
        let before = self.held.range(..vgp).next_back();
        let first = before.and_then(|(_, held)| held.tract().last().next());
        let after = (Bound::Excluded(vgp), Bound::Unbounded);
        let after = self.held.range(after).next();
        let last = after.and_then(|(at, _)| at.before());
        let first = first.unwrap_or(Vgp::FIRST).max(cover.first());
        let last = last.map_or_else(|| cover.last(), |last| last.min(cover.last()));
        Tract::new(first, last).unwrap_or_else(|| Tract::of(vgp))
    }

    /// Holds `graph`.
    ///
    /// # Errors
    ///
    /// [`Error::Held`] when another has one of its partitions.
    pub(super) fn insert(&mut self, graph: TractGraph<M>) -> Result<(), Error> {
        let tract = graph.tract();
        if let Some(held) = self.among(&tract.vgps()).next() {
            return Err(Error::Held(held.tract().first().max(tract.first())));
        }
        let _none = self.held.insert(tract.first(), Arc::new(graph));
        Ok(())
    }
}

impl<M: Memory + Clone> Tracts<M> {
    /// As [`Self::get`], to change.
    pub(super) fn get_mut(&mut self, vgp: Vgp) -> Option<&mut TractGraph<M>> {
        let (_, held) = self.held.range_mut(..=vgp).next_back()?;
        held.tract().contains(vgp).then(|| Arc::make_mut(held))
    }

    /// Each of the tracts, to change.
    #[cfg(feature = "replica")]
    pub(super) fn iter_mut(&mut self) -> impl Iterator<Item = &mut TractGraph<M>> {
        self.held.values_mut().map(Arc::make_mut)
    }

    /// Lets go of the tract that `vgp` is in.
    pub(super) fn remove(&mut self, vgp: Vgp) -> Option<TractGraph<M>> {
        let first = self.get(vgp)?.tract().first();
        self.held.remove(&first).map(Arc::unwrap_or_clone)
    }

    /// Has no tract hold both partitions before `at` and ones from there on.
    ///
    /// # Errors
    ///
    /// As [`TractGraph::cut`]: nothing changes then.
    pub(super) fn cut(&mut self, at: Vgp) -> Result<(), Error>
    where
        M: Default,
    {
        let across = self.get(at).and_then(|held| {
            let sides = held.tract().cut(at)?;
            Some((held.clone(), sides))
        });
        let Some((whole, sides)) = across else {
            return Ok(());
        };
        let first = whole.tract().first();
        let sides = whole.cut(sides)?;
        let _whole = self.held.remove(&first);
        for side in sides.into_iter().flatten() {
            let _none = self.held.insert(side.tract().first(), Arc::new(side));
        }
        Ok(())
    }

    /// Takes out those from `at` on, where they were cut ([`Self::cut`]).
    pub(super) fn split_off(&mut self, at: Vgp) -> Self {
        Self {
            held: self.held.split_off(&at),
            cover: self.cover.split_off(at),
        }
    }
}

#[cfg(test)]
mod tests {
    use lara_graph::Graph;

    use super::*;
    use crate::partitions::memory::SharedMemory;

    fn tract(first: u32, last: u32) -> Tract {
        Tract::new(Vgp::new(first), Vgp::new(last)).unwrap()
    }

    #[test]
    fn what_covers_the_partitions_is_cut_with_them() {
        let runs = vec![tract(0, 3), tract(6, 9), tract(12, 15)];
        for (at, before, from) in [
            (
                8,
                vec![tract(0, 3), tract(6, 7)],
                vec![tract(8, 9), tract(12, 15)],
            ),
            (12, vec![tract(0, 3), tract(6, 9)], vec![tract(12, 15)]),
            (0, vec![], runs.clone()),
        ] {
            let mut cover = Cover::of(runs.clone());
            let gone = cover.split_off(Vgp::new(at));
            assert_eq!((cover.0, gone.0), (before, from), "at {at}");
        }
    }

    #[test]
    fn those_among_some_have_one_of_them() {
        let mut held = Tracts::<SharedMemory>::default();
        let tracts = [tract(0, 3), tract(6, 9), tract(12, 15)];
        for tract in tracts {
            let graph = Graph::init(SharedMemory::default()).unwrap();
            held.insert(TractGraph::new(tract, graph).unwrap()).unwrap();
        }
        let [one, two, three] = tracts;
        for (first, last, some) in [
            (3, 6, vec![one, two]),
            (4, 5, vec![]),
            (4, 13, vec![two, three]),
            (7, 8, vec![two]),
            (10, 12, vec![three]),
            (10, 11, vec![]),
            (8, 1, vec![]),
        ] {
            let among = held.among(&(Vgp::new(first)..=Vgp::new(last)));
            let among: Vec<_> = among.map(TractGraph::tract).collect();
            assert_eq!(among, some, "{first} to {last}");
        }
    }
}
