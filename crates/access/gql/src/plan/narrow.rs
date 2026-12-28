//! Rows made few on their way: what no later step reads is dropped, and
//! those alike from then on go on as one.
//!
//! Paths that meet in a vertex go the same ways from there. When all that
//! is asked of them is how many they are, or which vertices they come to,
//! one row does for all of them, and a query takes as long as the graph is
//! large, not as there are paths in it.

use std::collections::BTreeSet;

use super::early::{mentions, reads};
use super::expr::Expr;
use super::{Landing, Reach, Repeats, Slot, Step};

/// `steps`, with a [`Step::Alike`] before each that makes many rows of one
/// where rows may be alike by then, if what looks at all of them in the end
/// takes one for several.
pub(super) fn narrow(steps: Vec<Step>) -> Vec<Step> {
    let mut mentioned = BTreeSet::new();
    let mut out = Vec::with_capacity(steps.len());
    let mut run = Vec::new();
    for mut step in steps {
        mentions(&mut step, &mut mentioned);
        if step.is_by_row() {
            run.push(step);
            continue;
        }
        let run = std::mem::take(&mut run);
        if let Step::Fold { times, .. } = &mut step {
            // One that no other rows have, from the first step on.
            let fresh = mentioned.last().map_or(Slot::FIRST, |last| last.next());
            let _is_new = mentioned.insert(fresh);
            *times = fresh;
            out.extend(narrowed(run, Some(fresh)));
        } else if matches!(step, Step::Project(_, Repeats::Dropped)) {
            out.extend(narrowed(run, None));
        } else {
            out.extend(run);
        }
        out.push(step);
    }
    out.extend(run);
    out
}

/// `run`, whose rows are taken one for several with how many they are in
/// `times`.
fn narrowed(mut run: Vec<Step>, times: Option<Slot>) -> Vec<Step> {
    let ahead = live(&mut run);
    let mut out = Vec::with_capacity(run.len());
    let mut held = Held::default();
    for (mut step, live) in run.into_iter().zip(ahead) {
        if is_widening(&step)
            && let Some(live) = live
            && held.has_more_than(&live)
        {
            let of = held.only(&live);
            out.push(Step::Alike { of, times });
        }
        if let Step::Project(columns, _) = &mut step {
            let times = times.map(|slot| (slot, Expr::Bound(slot)));
            columns.extend(times);
        }
        held.add(&mut step);
        out.push(step);
    }
    out
}

/// The places that are read from each step of `run` on; `None` when all
/// may be.
fn live(run: &mut [Step]) -> Vec<Option<BTreeSet<Slot>>> {
    let mut live: Option<BTreeSet<Slot>> = None;
    let mut all = Vec::with_capacity(run.len());
    for step in run.iter_mut().rev() {
        if let Step::Project(columns, _) = step {
            let read = live.insert(BTreeSet::new());
            for (_, value) in columns {
                reads(value, read);
            }
        } else if let Some(live) = &mut live {
            mentions(step, live);
        }
        all.push(live.clone());
    }
    all.reverse();
    all
}

/// Whether `step` may make many rows of one, at the cost of a read.
const fn is_widening(step: &Step) -> bool {
    matches!(
        step,
        Step::Scan(..)
            | Step::Lookup(..)
            | Step::Hop(_)
            | Step::Along(..)
            | Step::Near(..)
            | Step::Unnest { .. }
            | Step::Optional(_)
            | Step::Pair { .. }
            | Step::Each { .. }
            | Step::Fixpoint(_)
    )
}

/// The places that rows on their way hold something in.
#[derive(Default)]
struct Held {
    /// What rows that are alike in all else may differ in.
    apart: BTreeSet<Slot>,
    /// The edges of single hops: few rows differ in one alone.
    edges: BTreeSet<Slot>,
}

impl Held {
    /// Whether rows may differ in what is not `live`.
    fn has_more_than(&self, live: &BTreeSet<Slot>) -> bool {
        !self.apart.is_subset(live)
    }

    /// Those that are `live`: the only ones held from here on.
    fn only(&mut self, live: &BTreeSet<Slot>) -> Vec<Slot> {
        self.apart.retain(|slot| live.contains(slot));
        self.edges.retain(|slot| live.contains(slot));
        self.apart.union(&self.edges).copied().collect()
    }

    /// Adds what `step` fills.
    fn add(&mut self, step: &mut Step) {
        if matches!(step, Step::Project(..)) {
            *self = Self::default();
            self.apart.extend(step.places());
        } else if let Step::Hop(hop) | Step::Near(hop, _) = step
            && hop.reach == Reach::One
        {
            self.edges.extend(hop.edge.and_then(Landing::filled));
            self.apart.extend(hop.to.filled());
        } else if let Step::Along(hop, _) = step {
            self.edges.extend(hop.edge.and_then(Landing::filled));
            self.apart
                .extend(hop.to.filled().into_iter().chain([hop.from]));
        } else {
            mentions(step, &mut self.apart);
        }
    }
}
#[cfg(test)]
mod tests {
    use super::narrow;
    use crate::plan::expr::Expr;
    use crate::plan::{
        Along, Branch, Hop, Landing, Listed, Reach, Repeats, Slot, Step, Taken, Walks,
    };

    /// The place `at`.
    fn slot(at: usize) -> Slot {
        std::iter::successors(Some(Slot::FIRST), |slot| Some(slot.next()))
            .nth(at)
            .unwrap()
    }

    fn scan(at: usize) -> Step {
        Step::Scan(slot(at), Listed::Every)
    }

    fn hop(from: usize, to: usize, edge: Option<usize>, reach: Reach) -> Step {
        Step::Hop(Hop {
            from: slot(from),
            to: Landing::Fill(slot(to)),
            edge: edge.map(|edge| Landing::Fill(slot(edge))),
            along: Along::Out,
            taken: Taken::None,
            reach,
            closing: Vec::new(),
        })
    }

    fn one(from: usize, to: usize) -> Step {
        hop(from, to, None, Reach::One)
    }

    fn many() -> Reach {
        Reach::Many(Walks {
            least: 1,
            most: Some(2),
            edges: Repeats::Kept,
            near: None,
            far: None,
            walk: None,
        })
    }

    fn project(of: &[usize], repeats: Repeats) -> Step {
        let columns = of.iter().map(|at| (slot(*at), Expr::Bound(slot(*at))));
        Step::Project(columns.collect(), repeats)
    }

    /// Those of `of`, and one row of those alike.
    fn distinct(of: &[usize]) -> [Step; 2] {
        [Repeats::Kept, Repeats::Dropped].map(|repeats| project(of, repeats))
    }

    fn fold() -> Step {
        Step::Fold {
            by: Vec::new(),
            sets: None,
            folds: Vec::new(),
            times: slot(0),
        }
    }

    /// Each step that makes rows alike one: its place, and what it keeps.
    fn alike(steps: &[Step]) -> Vec<(usize, Vec<usize>)> {
        let steps = steps.iter().enumerate();
        let alike = steps.filter_map(|(at, step)| {
            let Step::Alike { of, .. } = step else {
                return None;
            };
            Some((at, of.iter().map(|slot| slot.get()).collect()))
        });
        alike.collect()
    }

    /// As [`alike`], of `steps` and then the vertices `of` told apart.
    fn before_distinct(
        steps: impl IntoIterator<Item = Step>,
        of: &[usize],
    ) -> Vec<(usize, Vec<usize>)> {
        alike(&narrow(steps.into_iter().chain(distinct(of)).collect()))
    }

    #[test]
    fn what_no_later_step_reads_is_dropped_before_the_next_hop() {
        let path = || [scan(0), one(0, 1), one(1, 2), one(2, 3)];
        assert_eq!(before_distinct(path(), &[3]), [(2, vec![1]), (4, vec![2])]);
        assert_eq!(before_distinct(path(), &[0, 3]), [(3, vec![0, 2])]);
        assert_eq!(before_distinct(path(), &[0, 1, 2, 3]), []);
    }

    #[test]
    fn rows_stay_apart_for_whoever_wants_them_all() {
        let steps = vec![scan(0), one(0, 1), one(1, 2), project(&[2], Repeats::Kept)];
        assert_eq!(alike(&narrow(steps.clone())), []);
        let slice = Step::Slice {
            skip: None,
            most: None,
        };
        let sliced = steps.into_iter().chain([slice]).collect();
        assert_eq!(alike(&narrow(sliced)), []);
    }

    #[test]
    fn an_edge_alone_tells_few_rows_apart() {
        let after = |reach: Reach, of: &[usize]| {
            before_distinct([scan(0), hop(0, 1, Some(4), reach), one(1, 2)], of)
        };
        assert_eq!(after(Reach::One, &[0, 2]), []);
        assert_eq!(after(many(), &[0, 2]), [(2, vec![0, 1])]);
        // It is kept beside the others, or dropped with them.
        assert_eq!(after(Reach::One, &[4, 2]), [(2, vec![1, 4])]);
        assert_eq!(after(Reach::One, &[2]), [(2, vec![1])]);
    }

    #[test]
    fn each_step_that_makes_many_rows_makes_them_of_few() {
        let branch = || Branch {
            mark: slot(7),
            steps: vec![one(1, 2)],
        };
        let each = Step::Each {
            steps: vec![one(1, 2)],
            fills: vec![slot(2)],
            unmatched: crate::plan::Unmatched::Dropped,
        };
        let unnest = Step::Unnest {
            entry: slot(2),
            list: Expr::Bound(slot(1)),
            number: None,
            unnested: crate::plan::Unnested::Kept,
        };
        let pair = Step::Pair {
            left: branch(),
            right: branch(),
            fills: vec![slot(2)],
        };
        for step in [
            scan(2),
            one(1, 2),
            unnest,
            Step::Optional(branch()),
            pair,
            each,
        ] {
            let shown = format!("{step:?}");
            let found = before_distinct([scan(0), one(0, 1), step], &[1, 2]);
            assert_eq!(found, [(2, vec![1])], "{shown}");
        }
        let filter = Step::Filter(vec![Expr::Bound(slot(1))]);
        assert_eq!(before_distinct([scan(0), one(0, 1), filter], &[1]), []);
    }

    #[test]
    fn a_projection_begins_anew() {
        // The place 0 is another variable after it.
        let renamed = Step::Project(vec![(slot(0), Expr::Bound(slot(1)))], Repeats::Kept);
        let steps = [scan(0), one(0, 1), renamed, one(0, 1), one(1, 2)];
        assert_eq!(before_distinct(steps, &[2]), [(4, vec![1])]);
        let same = [scan(0), one(0, 1), project(&[1], Repeats::Kept), one(1, 2)];
        assert_eq!(before_distinct(same, &[1, 2]), []);
    }

    #[test]
    fn a_row_keeps_how_many_it_stands_for_until_they_are_folded() {
        let renamed = Step::Project(vec![(slot(0), Expr::Bound(slot(2)))], Repeats::Kept);
        let path = [scan(0), one(0, 1), one(1, 2), renamed];
        let twice = path
            .clone()
            .into_iter()
            .chain([fold()])
            .chain(path)
            .chain([fold()]);
        let steps = narrow(twice.collect());
        assert_eq!(alike(&steps), [(2, vec![1]), (8, vec![1])]);
        // No other place is that of the number.
        for (half, own) in steps.chunks(6).zip([3, 4]) {
            let [
                ..,
                Step::Alike { times, .. },
                Step::Hop(_),
                Step::Project(columns, _),
                Step::Fold { times: folded, .. },
            ] = half
            else {
                panic!("{half:?}");
            };
            assert_eq!((*times, *folded), (Some(slot(own)), slot(own)));
            assert_eq!(columns.last(), Some(&(slot(own), Expr::Bound(slot(own)))));
        }
    }
}
