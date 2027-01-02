//! How overlays pile up where a disk takes long for each merge.

use std::collections::BTreeMap;
use std::iter;

use super::{Load, MOST, Plan, plan};

/// A merge under way.
struct Under {
    /// The overlays it is of, by name.
    names: Vec<u32>,
    /// How many pages it has still to write.
    left: u64,
    plan: Plan,
}

/// A space, and the merges under way of it.
#[derive(Default)]
struct Pile {
    base: u64,
    /// The overlays by name, oldest first, each with its pages. One squashed of
    /// some goes by the name of the oldest.
    overlays: BTreeMap<u32, u64>,
    under: Vec<Under>,
}

impl Pile {
    fn load(&self, (name, pages): (&u32, &u64)) -> Load {
        if self.under.iter().any(|merge| merge.names.contains(name)) {
            Load::Claimed
        } else {
            Load::Free(*pages)
        }
    }

    /// Begins the next merge, if one is due.
    fn begin(&mut self) -> Option<()> {
        let loads: Vec<Load> = self.overlays.iter().map(|each| self.load(each)).collect();
        let plan = plan(self.base, &loads)?;
        let (run, old) = match &plan {
            Plan::Fold(count) => (0..*count, self.base),
            Plan::Squash(run) => (run.clone(), 0),
        };
        let of = self.overlays.iter().skip(run.start).take(run.len());
        let (names, pages): (Vec<u32>, Vec<u64>) = of.unzip();
        let left = pages.into_iter().fold(old, u64::saturating_add);
        self.under.push(Under { names, left, plan });
        Some(())
    }

    /// The disk writes `most` pages, as many of each merge under way.
    fn write(&mut self, most: u64) {
        let share = most.div_ceil(u64::try_from(self.under.len()).unwrap().max(1));
        for merge in &mut self.under {
            merge.left = merge.left.saturating_sub(share);
        }
        let done: Vec<Under> = self.under.extract_if(.., |merge| merge.left == 0).collect();
        for merge in done {
            self.install(&merge);
        }
    }

    fn install(&mut self, merge: &Under) {
        let of = merge.names.iter().map(|name| self.overlays.remove(name));
        let sum = of.map(Option::unwrap).fold(0, u64::saturating_add);
        match merge.plan {
            Plan::Fold(_) => self.base = self.base.saturating_add(sum),
            Plan::Squash(_) => drop(self.overlays.insert(merge.names[0], sum)),
        }
    }
}

#[test]
fn overlays_stay_few_while_a_large_base_is_folded() {
    let mut pile = Pile::default();
    let mut most = 0;
    // A checkpoint of 100 pages a step, on a disk that writes a dozen times
    // that: it keeps up.
    for name in 0..3000 {
        let _new = pile.overlays.insert(name, 100);
        let _begun = iter::from_fn(|| pile.begin()).count();
        pile.write(1200);
        most = most.max(pile.overlays.len());
    }
    assert!(most <= 2 * MOST, "{most}");
    // They hold half as many pages as the base as a fold of them begins, and as
    // many as the base as it ends.
    assert!(pile.base >= 150_000, "half is in the base: {}", pile.base);
}
