//! Patterns gone through from the vertex or the edge that is found the
//! soonest.
//!
//! The planner writes a pattern from one end to the other. A hop leads as
//! well from where it comes to back to where it set out from, so any vertex
//! that single hops lead to can be the first, or any edge that one of them
//! takes, with both its ends.

use std::collections::BTreeSet;

use super::{Clues, extent, labeled};
use crate::plan::early::mentions;
use crate::plan::{Along, Asked, Hop, Landing, Listed, Lookup, Reach, Slot, Step, Taken};

/// What a pattern begins with.
#[derive(Debug)]
pub(super) enum Start {
    /// The vertex in a place.
    Vertex(Slot),
    /// The edge of a hop, which an index tells of.
    Edge(Box<(Hop, Lookup)>),
}

/// What `steps`, a scan and what follows it, are to begin with, where that is
/// better than the scan's vertex.
pub(super) fn better(steps: &[Step], clues: &Clues<'_>) -> Option<Start> {
    let Some((Step::Scan(first, listed), rest)) = steps.split_first() else {
        return None;
    };
    let own = clues.access(*first, *listed).extent();
    let mut reached = BTreeSet::from([*first]);
    let mut best = (own, None);
    for step in rest.iter().take(length(rest)) {
        let Step::Hop(hop) = step else { continue };
        if !reached.contains(&hop.from) {
            continue;
        }
        if let Some(lookup) = by_edge(hop, clues)
            && extent(&lookup) < best.0
        {
            best = (
                extent(&lookup),
                Some(Start::Edge(Box::new((hop.clone(), lookup)))),
            );
        }
        let Some((_, to)) = single(step) else {
            continue;
        };
        let _new = reached.insert(to);
        let other = clues.access(to, Listed::Every).extent();
        if other < best.0 {
            best = (other, Some(Start::Vertex(to)));
        }
    }
    best.1
}

/// The best look into an index for the edge that `hop` takes, if it takes one
/// of a label.
fn by_edge(hop: &Hop, clues: &Clues<'_>) -> Option<Lookup> {
    let (Taken::Of(label), Reach::One, Some(edge)) = (&hop.taken, &hop.reach, hop.edge) else {
        return None;
    };
    if hop.along == Along::Neither {
        return None;
    }
    clues.lookup(edge.filled()?, (*label).into())
}

/// `steps`, a scan and what follows it, from `start` on, to which single hops
/// lead.
pub(super) fn from(steps: Vec<Step>, start: Start) -> Vec<Step> {
    match start {
        Start::Vertex(slot) => from_vertex(steps, slot),
        Start::Edge(found) => {
            let (hop, lookup) = *found;
            let mut steps = from_vertex(steps, hop.from);
            // The hop goes on from that vertex as it did.
            steps.retain(|step| !matches!(step, Step::Hop(other) if *other == hop));
            if let Some(first) = steps.first_mut() {
                *first = Step::Along(hop, lookup);
            }
            steps
        }
    }
}

/// As [`from`], from the vertex in `slot` on.
fn from_vertex(mut steps: Vec<Step>, slot: Slot) -> Vec<Step> {
    let many = steps.get(1..).map_or(0, length).saturating_add(1);
    let after = steps.split_off(many);
    let mut ahead = Vec::with_capacity(many);
    let mut first = None;
    for step in steps {
        if let Step::Scan(scanned, listed) = step {
            first = Some(scanned);
            if let Listed::With(label) = listed {
                ahead.push(labeled(scanned, label));
            }
        } else if let Step::Filter(conditions) = step {
            let each = conditions.into_iter();
            ahead.extend(each.map(|condition| Step::Filter(vec![condition])));
        } else {
            ahead.push(step);
        }
    }
    turn(&mut ahead, slot, first);
    let mut out = vec![Step::Scan(slot, Listed::Every)];
    while !ahead.is_empty() {
        let at = next(&mut ahead);
        out.push(ahead.remove(at));
    }
    out.extend(after);
    out
}

/// How many of `steps`, from the first, go on through one pattern, in any
/// order that has what each of them reads.
fn length(steps: &[Step]) -> usize {
    let is_part = |step: &&Step| {
        matches!(
            step,
            Step::Hop(_) | Step::Filter(_) | Step::DistinctEdges(_) | Step::DistinctNodes(..)
        )
    };
    steps.iter().take_while(is_part).count()
}

/// Where `step` leads from and to, if it is a hop of one edge to a vertex
/// that is new.
const fn single(step: &Step) -> Option<(Slot, Slot)> {
    if let Step::Hop(Hop {
        from,
        to: Landing::Fill(to),
        reach: Reach::One,
        ..
    }) = step
    {
        Some((*from, *to))
    } else {
        None
    }
}

/// Turns the hops of `steps` round that lead to `slot` from `first`.
fn turn(steps: &mut [Step], slot: Slot, first: Option<Slot>) {
    let mut at = slot;
    // Each of them is turned once at most.
    for _ in 0..steps.len() {
        if Some(at) == first {
            return;
        }
        let leads = |step: &&mut Step| single(step).is_some_and(|(_, to)| to == at);
        let Some(Step::Hop(hop)) = steps.iter_mut().find(leads) else {
            return;
        };
        hop.to = Landing::Fill(std::mem::replace(&mut hop.from, at));
        hop.along = match hop.along {
            Along::Out => Along::In,
            Along::In => Along::Out,
            Along::Either => Along::Either,
            Along::Neither => Along::Neither,
        };
        at = match hop.to {
            Landing::Fill(before) | Landing::Meet(before) => before,
        };
    }
}

/// The place in `steps` of the one to go on with: the first that reads
/// nothing which another is still to fill, but a hop only when there is
/// nothing else, as it may make many rows of one.
fn next(steps: &mut [Step]) -> usize {
    let to_come: BTreeSet<_> = steps.iter().flat_map(fills).collect();
    let mut hop = None;
    for (at, step) in steps.iter_mut().enumerate() {
        let mut read = BTreeSet::new();
        mentions(step, &mut read);
        for own in fills(step) {
            let _was = read.remove(&own);
        }
        if !read.is_disjoint(&to_come) {
            continue;
        }
        if !matches!(step, Step::Hop(_)) {
            return at;
        }
        hop = hop.or(Some(at));
    }
    // One of them led to the others before, and one does now.
    hop.unwrap_or(0)
}

/// The places that `step` fills, if it is a hop.
fn fills(step: &Step) -> Vec<Slot> {
    let Step::Hop(hop) = step else {
        return Vec::new();
    };
    let mut fills = Vec::new();
    fills.extend(hop.to.filled());
    fills.extend(hop.edge.and_then(Landing::filled));
    if let Reach::Many(walks) = &hop.reach {
        fills.extend([walks.near, walks.far, walks.walk].into_iter().flatten());
        fills.extend(walks.asked.iter().flat_map(Asked::places));
    }
    fills
}

#[cfg(test)]
mod tests {
    use lara_graph::{EdgeLabel, NodeLabel};

    use super::next;
    use crate::plan::access::labeled;
    use crate::plan::{Along, Hop, Landing, Reach, Slot, Step, Taken};

    #[test]
    fn what_drops_rows_goes_before_a_hop_once_it_has_what_it_reads() {
        let first = Slot::FIRST;
        let second = first.next();
        let hop = Step::Hop(Hop {
            from: first,
            to: Landing::Fill(second),
            edge: None,
            along: Along::Out,
            taken: Taken::Of(EdgeLabel::new(1)),
            reach: Reach::One,
            closing: Vec::new(),
            toward: None,
        });
        let of = |slot| labeled(slot, NodeLabel::new(1));
        assert_eq!(next(&mut [hop.clone(), of(first)]), 1);
        assert_eq!(next(&mut [hop.clone(), of(second)]), 0, "it is to come");
        assert_eq!(next(&mut [of(second), hop]), 1);
    }
}
