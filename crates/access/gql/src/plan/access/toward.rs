//! Hops of which an index tells beforehand where they lead.
//!
//! `MATCH (a {id: 1})-->(m)<--(b {id: 2})` is gone through from one end, and
//! its last hop comes to all that point to a vertex between, of which one is
//! the other end. That one is looked up first, so that the hop has only to
//! see whether it leads there, and the hop before it, whether the two ends
//! have that vertex between them.

use std::collections::BTreeSet;

use super::seek::met;
use super::{Access, Clues, Extent, Reads};
use crate::catalog::Catalog;
use crate::plan::early::mentions;
use crate::plan::{Along, Hop, Landing, Listed, Reach, Slot, Step, Taken, Untold};

/// `steps`, in which each hop to the one vertex that one of the indexes
/// tells of, by what the rows have before it, goes [toward](Hop::toward) that.
/// No place from `free` on is in use.
pub(in crate::plan) fn toward(
    mut steps: Vec<Step>,
    indexes: (&Catalog, Reads),
    free: Slot,
) -> Vec<Step> {
    let mut used = BTreeSet::from([free]);
    for step in &mut steps {
        mentions(step, &mut used);
    }
    let free = used.last().map_or(free, |last| last.next());
    Aimed { indexes, free }.within(steps, &BTreeSet::new())
}

/// What finds out where hops lead.
struct Aimed<'c> {
    /// The indexes, and what reads what they go by.
    indexes: (&'c Catalog, Reads),
    /// The first place that is not in use.
    free: Slot,
}

impl Aimed<'_> {
    /// As [`toward`], of a list of steps whose rows begin with something in
    /// the places of `outer`.
    fn within(&mut self, steps: Vec<Step>, outer: &BTreeSet<Slot>) -> Vec<Step> {
        let mut held = outer.clone();
        let mut out = Vec::with_capacity(steps.len());
        let mut ahead = steps.into_iter();
        while let Some(mut step) = ahead.next() {
            // Another query to combine with begins as this one did.
            let is_other = matches!(step, Step::Combine { .. });
            let began = if is_other { outer } else { &held };
            for list in step.within() {
                *list = self.within(std::mem::take(list), began);
            }
            if let Step::Hop(hop) = &mut step
                && let Some(lookup) = self.lookup(hop, ahead.as_slice(), &held)
            {
                hop.toward = Some(self.free);
                self.free = self.free.next();
                let at = soonest(&out, lookup.clone());
                out.insert(at, lookup);
            }
            step.holds(&mut held);
            out.push(step);
        }
        out
    }

    /// The look into an index for the one vertex that `hop` may come to, by
    /// what `after` wants of it and the places `held` have.
    fn lookup(&self, hop: &Hop, after: &[Step], held: &BTreeSet<Slot>) -> Option<Step> {
        let Hop {
            to: Landing::Fill(to),
            along: Along::Out | Along::In,
            taken: Taken::Of(_),
            reach: Reach::One,
            ..
        } = *hop
        else {
            return None;
        };
        let clues = Clues {
            indexes: self.indexes,
            held,
            met: &met(after, &[]),
            scores: &[],
        };
        match clues.access(to, Listed::Every) {
            access @ Access::Lookup(..) if access.extent() != Extent::One => None,
            Access::Lookup(label, lookup) => {
                Some(Step::Lookup(self.free, label, lookup, Untold::Later))
            }
            Access::Id(_) | Access::Worded(_) | Access::Listed(_) => None,
        }
    }
}

/// Where in `steps` `lookup` can go the soonest: before the hops that lead to
/// where it is wanted, but after what it reads.
fn soonest(steps: &[Step], mut lookup: Step) -> usize {
    let mut read = BTreeSet::new();
    mentions(&mut lookup, &mut read);
    let fills = |hop: &Hop| {
        let edge = hop.edge.and_then(Landing::filled);
        let mut fills = hop.to.filled().into_iter().chain(edge);
        fills.any(|slot| read.contains(&slot))
    };
    let mut soonest = steps.len();
    for (at, step) in steps.iter().enumerate().rev() {
        if let Step::Hop(hop) = step
            && hop.reach == Reach::One
            && !fills(hop)
        {
            soonest = at;
        } else if !matches!(step, Step::Filter(_) | Step::DistinctEdges(_)) {
            break;
        }
    }
    soonest
}

#[cfg(test)]
mod tests {
    use lara_graph::EdgeLabel;

    use super::soonest;
    use crate::plan::expr::Expr;
    use crate::plan::{
        Along, Chosen, Hop, Landing, Listed, Measure, Once, Reach, Slot, Step, Taken, Told, Walks,
    };

    /// The place `at`.
    fn slot(at: usize) -> Slot {
        std::iter::successors(Some(Slot::FIRST), |slot| Some(slot.next()))
            .nth(at)
            .unwrap()
    }

    /// What reads the place `at`.
    fn reading(at: usize) -> Step {
        Step::Filter(vec![Expr::Bound(slot(at))])
    }

    /// A hop from `from` to `to`, by an edge in the place after the ninth
    /// from there.
    fn hop(from: usize, to: usize, reach: Reach) -> Step {
        Step::Hop(Hop {
            from: slot(from),
            to: Landing::Fill(slot(to)),
            edge: Some(Landing::Fill(slot(to.saturating_add(10)))),
            along: Along::Out,
            taken: Taken::Of(EdgeLabel::new(3)),
            reach,
            closing: Vec::new(),
            toward: None,
        })
    }

    #[test]
    fn what_a_hop_leads_toward_is_looked_up_before_all_that_do_not_tell_of_it() {
        let scan = |at| Step::Scan(slot(at), Listed::Every);
        let one = |from, to| hop(from, to, Reach::One);
        let many = Reach::Many(Box::new(Walks {
            least: 1,
            most: Some(2),
            once: Once::Nothing,
            chosen: Chosen::All,
            measure: Measure::Length,
            asked: Vec::new(),
            told: Told::Each,
            near: None,
            far: None,
            walk: None,
        }));
        let hops = [scan(8), scan(0), one(0, 1), one(1, 2)];
        assert_eq!(soonest(&hops, reading(9)), 2, "nothing tells of it");
        assert_eq!(soonest(&hops, reading(1)), 3, "the first hop finds it");
        assert_eq!(soonest(&hops, reading(11)), 3, "or its edge");
        assert_eq!(soonest(&hops, reading(2)), 4, "the last hop finds it");
        let filtered = [scan(8), scan(0), one(0, 1), reading(1), one(1, 2)];
        assert_eq!(soonest(&filtered, reading(9)), 2, "a condition is passed");
        let walked = [scan(8), scan(0), hop(0, 1, many), one(1, 2)];
        assert_eq!(soonest(&walked, reading(9)), 3, "a walk may make few rows");
        let scanned = [scan(8), one(8, 0), scan(0), one(0, 1)];
        assert_eq!(soonest(&scanned, reading(9)), 3, "so may a scan");
    }
}
