//! What was done to a graph, as a [`Past`](super::Past) keeps it: in few
//! bytes each, as a shard that adds many edges at once keeps hundreds of
//! thousands of them.
//!
//! The newest are kept as they came. Once they are enough, they become a
//! [`Run`], and once enough runs of a size lie side by side, those become one:
//! a read of a vertex then looks into few, and into none that ends before what
//! it looks for.

mod run;

use std::sync::Arc;

use self::run::{Run, Thing};
use super::Done;
use crate::id::{GlobalVertexId, Vgp};

/// How many things are kept as they came, at most.
const YOUNG: usize = 128;

/// How many runs of a size become one.
const FAN: usize = 8;

/// How many things a run of the newest holds, one made of [`FAN`] such, and
/// one made of as many of those, which grows no more: it takes less than a
/// millisecond to make.
const SIZES: [usize; 3] = [YOUNG, 1024, 8192];

/// Things done, each with its version and its vertex: they come in order, and
/// the oldest go first.
///
/// A clone costs little, however many it holds.
#[derive(Debug, Clone, Default)]
pub(super) struct Kept {
    /// Those before `young`, the oldest first.
    runs: Vec<Arc<Run>>,
    /// About how many bytes the runs take.
    size: usize,
    /// The newest, in the order they were done.
    young: Vec<Thing>,
}

/// The size of a run of `len` things: the last of [`SIZES`] it has.
fn size(len: usize) -> Option<usize> {
    SIZES.into_iter().rev().find(|size| len >= *size)
}

impl Kept {
    /// Keeps that `done` was done at `vertex` by `version`, the newest.
    pub(super) fn push(&mut self, version: u64, vertex: GlobalVertexId, done: &Done) {
        self.young.push((vertex, version, *done));
        if self.young.len() >= YOUNG {
            self.settle();
        }
    }

    /// Makes a run of the newest.
    fn settle(&mut self) {
        let young = std::mem::take(&mut self.young);
        self.keep(young);
        // What they become may complete the next size.
        for _ in SIZES {
            let Some(alike) = self.alike() else {
                break;
            };
            let runs = self.runs.split_off(alike);
            let things: Vec<Thing> = runs.iter().flat_map(|run| run.all()).collect();
            self.size = self.runs.iter().map(|run| run.size()).sum();
            self.keep(things);
        }
    }

    /// Keeps `things` in a run after the others.
    fn keep(&mut self, things: Vec<Thing>) {
        if let Some(run) = Run::of(things) {
            self.size = self.size.saturating_add(run.size());
            self.runs.push(Arc::new(run));
        }
    }

    /// Where the runs begin that are to become one, if some are.
    fn alike(&self) -> Option<usize> {
        let first = self.runs.len().checked_sub(FAN)?;
        let mut last = self.runs.get(first..)?.iter().map(|run| size(run.len()));
        let one = last.next().filter(|one| *one != size(usize::MAX))?;
        last.all(|other| other == one).then_some(first)
    }

    /// The version of the newest.
    pub(super) fn newest(&self) -> Option<u64> {
        let young = self.young.last().map(|(_, version, _)| *version);
        young.or_else(|| self.runs.last().map(|run| run.newest()))
    }

    /// Lets go of those done up to the version `horizon`, once none lies beside
    /// them that was done later, and of the oldest while they take more than
    /// `most` bytes: the newest version of those it let go of.
    pub(super) fn forget(&mut self, horizon: u64, most: usize) -> Option<u64> {
        let mut left = self.size;
        let gone = |run: &&Arc<Run>| {
            let goes = left > most || run.newest() <= horizon;
            left = left.saturating_sub(run.size());
            goes
        };
        let gone = self.runs.iter().take_while(gone).count();
        let last = self.runs.drain(..gone).next_back();
        if last.is_some() {
            self.size = self.runs.iter().map(|run| run.size()).sum();
        }
        if self.newest() <= Some(horizon) {
            self.young = Vec::new();
        }
        last.map(|run| run.newest())
    }

    /// What was done past the version `until`: of each vertex, the newest
    /// first.
    pub(super) fn latest(&self, until: u64) -> impl Iterator<Item = Thing> {
        let runs = self.past(until).iter().rev();
        let settled = runs.flat_map(|run| run.all().into_iter().rev());
        let all = self.young.iter().rev().copied().chain(settled);
        all.filter(move |(_, version, _)| *version > until)
    }

    /// What was done by the versions past `until`, the newest few.
    pub(super) fn newest_past(&self, until: u64) -> impl Iterator<Item = Thing> {
        let young = self.young.iter().rev().copied();
        let young = young.take_while(move |(_, version, _)| *version > until);
        let settled = self.past(until).iter().flat_map(|run| run.all());
        young.chain(settled.filter(move |(_, version, _)| *version > until))
    }

    /// What was done at `vertex` past the version `until`, the oldest first,
    /// each with its version.
    pub(super) fn at(
        &self,
        vertex: GlobalVertexId,
        until: u64,
    ) -> impl Iterator<Item = (u64, Done)> {
        let settled = self.past(until).iter().flat_map(move |run| run.at(vertex));
        let young = self.young.iter().copied();
        let young = young.filter(move |(there, ..)| *there == vertex);
        settled
            .chain(young)
            .map(|(_, version, done)| (version, done))
            .filter(move |(version, _)| *version > until)
    }

    /// The runs that hold something done past the version `until`.
    fn past(&self, until: u64) -> &[Arc<Run>] {
        let first = self.runs.partition_point(|run| run.newest() <= until);
        self.runs.get(first..).unwrap_or_default()
    }

    /// Splits off what was done in the partitions from `at` on.
    pub(super) fn split_off(&mut self, at: Vgp) -> Self {
        let (mut left, mut right) = (Self::default(), Self::default());
        let halves = |things: Vec<Thing>| -> (Vec<Thing>, Vec<Thing>) {
            things
                .into_iter()
                .partition(|(vertex, ..)| vertex.vgp() < at)
        };
        for run in &self.runs {
            let (before, after) = halves(run.all());
            left.keep(before);
            right.keep(after);
        }
        let (before, after) = halves(std::mem::take(&mut self.young));
        left.young = before;
        right.young = after;
        *self = left;
        right
    }
}

#[cfg(test)]
mod tests {
    use lara_graph::{Direction, EdgeLabel, NodeId};
    use proptest::prelude::*;

    use super::super::done::tests::{done, vertex};
    use super::*;
    use crate::partitions::removal::Side;

    /// All of it past `until`, by vertex, and those of each the newest first.
    fn latest(kept: &Kept, until: u64) -> Vec<Thing> {
        let mut all: Vec<Thing> = kept.latest(until).collect();
        all.sort_by_key(|(vertex, ..)| *vertex);
        all
    }

    /// The same of `list`, whose oldest are first.
    fn listed(list: &[Thing], until: u64) -> Vec<Thing> {
        let past = list.iter().rev().filter(|(_, version, _)| *version > until);
        let mut past: Vec<Thing> = past.copied().collect();
        past.sort_by_key(|(vertex, ..)| *vertex);
        past
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(48))]

        /// It holds what a list of the same things does, as they come, as the
        /// oldest go, and as it is split.
        #[test]
        fn it_holds_what_a_list_does(
            rounds in proptest::collection::vec(
                (proptest::collection::vec((vertex(), done()), 0..1500), 0_u64..4),
                1..4,
            ),
            border in 0_u32..4,
        ) {
            let (mut kept, mut list, mut version) = (Kept::default(), Vec::new(), 0_u64);
            let mut horizon = 0;
            for (things, behind) in rounds {
                for (at, (vertex, done)) in things.into_iter().enumerate() {
                    version = version.saturating_add(u64::from(at.is_multiple_of(3)));
                    kept.push(version, vertex, &done);
                    list.push((vertex, version, done));
                }
                horizon = horizon.max(version.saturating_sub(behind.saturating_mul(80)));
                let lost = kept.forget(horizon, usize::MAX);
                prop_assert!(lost <= Some(horizon), "nothing past the horizon went");

                for until in [horizon, version.saturating_sub(9).max(horizon)] {
                    prop_assert_eq!(latest(&kept, until), listed(&list, until));
                    let few = list.iter().filter(|(_, by, _)| *by > until);
                    prop_assert_eq!(kept.newest_past(until).count(), few.count());
                    for (vertex, ..) in list.iter().take(9) {
                        let there = list.iter().filter(|(there, by, _)| there == vertex && *by > until);
                        let there = there.map(|(_, by, done)| (*by, *done));
                        let held = kept.at(*vertex, until);
                        prop_assert!(held.eq(there));
                    }
                }
                let newest = list.last().map(|(_, by, _)| *by);
                prop_assert_eq!(kept.newest(), newest.filter(|newest| *newest > horizon));
                prop_assert_eq!(kept.size, kept.runs.iter().map(|run| run.size()).sum::<usize>());
            }
            let border = Vgp::new(border);
            let right = kept.split_off(border);
            let (before, after): (Vec<Thing>, Vec<Thing>) =
                list.iter().partition(|(vertex, ..)| vertex.vgp() < border);
            prop_assert_eq!(latest(&kept, horizon), listed(&before, horizon));
            prop_assert_eq!(latest(&right, horizon), listed(&after, horizon));
        }
    }

    #[test]
    fn runs_become_one_until_they_are_grown() {
        let mut kept = Kept::default();
        let mut lens = Vec::new();
        let [young, more, grown] = SIZES;
        for at in 0..9 * grown + 2 * more + 3 * young {
            let node = u32::try_from(at * 7 % 100_000).unwrap();
            let vertex = GlobalVertexId::new(Vgp::new(3), NodeId::new(node));
            let step = Side::new(EdgeLabel::new(1), Direction::Outgoing, vertex);
            kept.push(u64::try_from(at >> 8).unwrap(), vertex, &Done::Added(step));
            lens = kept.runs.iter().map(|run| run.len()).collect();
            assert!(lens.len() < 9 + 2 * FAN, "{lens:?}");
        }
        assert_eq!(lens[..9], [grown; 9], "those grow no more");
        assert_eq!(lens[9..], [more, more, young, young, young]);
        let held: usize = lens.iter().sum();
        let bytes = kept.size.div_euclid(held);
        assert!((6..12).contains(&bytes), "{bytes} for each");
        let (first, whole) = (kept.runs[0].newest(), kept.size);
        assert_eq!(kept.forget(0, whole), None, "it takes no more than that");
        assert_eq!(kept.forget(0, whole - 1), Some(first), "the oldest go");
    }
}
