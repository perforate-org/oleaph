//! Hops that are told what the hops after them want of where they lead.
//!
//! In `(a)-->(b)-->(c)-->(a)` the second hop makes a row for each path of two
//! edges, and the third drops those from whose end no edge leads back: nearly
//! all of them, in most graphs. Told of it, the second makes none of those.

use crate::plan::{Closing, Hop, Landing, Reach, Slot, Step, Taken};

/// `steps`, in which each hop to a new vertex, also of the steps within, is
/// told of the edges that those after it want between that vertex and others.
pub(super) fn closing(mut steps: Vec<Step>) -> Vec<Step> {
    tell(&mut steps);
    steps
}

fn tell(mut steps: &mut [Step]) {
    while let Some((step, after)) = steps.split_first_mut() {
        if let Step::Hop(Hop {
            to: Landing::Fill(to),
            reach: Reach::One,
            closing,
            ..
        }) = step
        {
            *closing = wanted(*to, after);
        }
        step.within().into_iter().for_each(|within| tell(within));
        steps = after;
    }
}

/// The edges at the vertex in `slot` that the first of `steps` want, as far as
/// a row without them comes to nothing and is missed by no other.
fn wanted(slot: Slot, steps: &[Step]) -> Vec<Closing> {
    let is_passed = |step: &&Step| {
        matches!(
            step,
            Step::Hop(_)
                | Step::Filter(_)
                | Step::Let(..)
                | Step::DistinctEdges(_)
                | Step::DistinctNodes(..)
                | Step::Alike { .. }
        )
    };
    let passed = steps.iter().take_while(is_passed);
    let closing = passed.filter_map(|step| {
        if let Step::Hop(hop) = step {
            between(hop, slot)
        } else {
            None
        }
    });
    closing.collect()
}

/// What `hop` wants of the vertex in `slot`, if it takes one edge between that
/// and another vertex that is there by then.
fn between(hop: &Hop, slot: Slot) -> Option<Closing> {
    let Hop {
        from,
        to,
        taken: Taken::Of(label),
        reach: Reach::One,
        along,
        toward,
        ..
    } = *hop
    else {
        return None;
    };
    let to = match to {
        Landing::Meet(to) => to,
        Landing::Fill(_) => toward?,
    };
    let (with, along) = match (from == slot, to == slot) {
        (true, false) => (to, along.back()),
        (false, true) => (from, along),
        _ => return None,
    };
    Some(Closing { with, along, label })
}

#[cfg(test)]
mod tests {
    use lara_graph::EdgeLabel;

    use super::{Closing, Hop, Landing, Reach, Slot, Step, Taken, closing};
    use crate::plan::{Along, Branch, Chosen, Measure, Once, Told, Walks};

    const LABEL: EdgeLabel = EdgeLabel::new(1);

    fn slot(at: usize) -> Slot {
        (0..at).fold(Slot::FIRST, |slot, _| slot.next())
    }

    fn hop(from: usize, to: Landing, along: Along) -> Hop {
        Hop {
            from: slot(from),
            to,
            edge: None,
            along,
            taken: Taken::Of(LABEL),
            reach: Reach::One,
            closing: Vec::new(),
            toward: None,
        }
    }

    fn on(from: usize, to: usize) -> Step {
        Step::Hop(hop(from, Landing::Fill(slot(to)), Along::Out))
    }

    fn back(from: usize, to: usize, along: Along) -> Step {
        Step::Hop(hop(from, Landing::Meet(slot(to)), along))
    }

    fn many() -> Reach {
        Reach::Many(Box::new(Walks {
            least: 1,
            most: None,
            once: Once::Edges,
            chosen: Chosen::All,
            measure: Measure::Length,
            asked: Vec::new(),
            told: Told::Each,
            near: None,
            far: None,
            walk: None,
        }))
    }

    /// What each hop of `steps` is told.
    fn told(steps: Vec<Step>) -> Vec<Vec<Closing>> {
        let hops = closing(steps).into_iter().filter_map(|step| {
            if let Step::Hop(hop) = step {
                Some(hop.closing)
            } else {
                None
            }
        });
        hops.collect()
    }

    fn with(at: usize, along: Along) -> Closing {
        Closing {
            with: slot(at),
            along,
            label: LABEL,
        }
    }

    #[test]
    fn a_hop_is_told_of_the_edge_that_closes_a_circle_whichever_way_it_goes() {
        for (last, wanted) in [
            (back(2, 0, Along::Out), Along::In),
            (back(2, 0, Along::In), Along::Out),
            (back(2, 0, Along::Either), Along::Either),
            (back(2, 0, Along::Neither), Along::Neither),
            (back(0, 2, Along::Out), Along::Out),
            (back(0, 2, Along::In), Along::In),
        ] {
            let told = told(vec![on(0, 1), on(1, 2), last]);
            assert_eq!(told, [vec![], vec![with(0, wanted)], vec![]]);
        }
    }

    #[test]
    fn a_hop_is_told_of_all_edges_until_a_step_that_may_miss_its_rows() {
        let slots = vec![slot(0)];
        let passed = [
            Step::Filter(Vec::new()),
            Step::DistinctEdges(slots.clone()),
            Step::Alike {
                of: slots,
                times: None,
            },
        ];
        for between in passed {
            let steps = vec![
                on(1, 2),
                between,
                back(2, 0, Along::Out),
                on(2, 3),
                back(1, 2, Along::In),
            ];
            let all = vec![with(0, Along::In), with(1, Along::In)];
            assert_eq!(told(steps), [all, vec![], vec![], vec![]]);
        }
        let first = Step::Slice {
            skip: None,
            most: None,
        };
        let steps = vec![on(1, 2), first, back(2, 0, Along::Out)];
        assert_eq!(told(steps), [[], []]);
    }

    #[test]
    fn only_one_edge_of_a_label_to_another_vertex_closes_a_circle() {
        let once = hop(2, Landing::Meet(slot(0)), Along::Out);
        let far = Hop {
            reach: many(),
            ..once.clone()
        };
        let any = Hop {
            taken: Taken::None,
            ..once
        };
        for last in [
            Step::Hop(far),
            Step::Hop(any),
            back(2, 2, Along::Out),
            back(1, 0, Along::Out),
        ] {
            assert_eq!(told(vec![on(1, 2), last]), [[], []]);
        }
        let walks = Step::Hop(Hop {
            reach: many(),
            ..hop(1, Landing::Fill(slot(2)), Along::Out)
        });
        assert_eq!(told(vec![walks, back(2, 0, Along::Out)]), [[], []]);
    }

    #[test]
    fn hops_within_a_step_are_told_too() {
        let told = closing(vec![Step::Optional(Branch {
            mark: slot(3),
            steps: vec![on(1, 2), back(2, 0, Along::Out)],
        })]);
        let Some(Step::Optional(Branch { steps, .. })) = told.first() else {
            panic!("it is the step it was")
        };
        let Some(Step::Hop(hop)) = steps.first() else {
            panic!("it is the step it was")
        };
        assert_eq!(hop.closing, [with(0, Along::In)]);
    }
}
