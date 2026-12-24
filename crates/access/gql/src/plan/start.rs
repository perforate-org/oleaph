//! Patterns gone through from the vertex that is found the soonest.
//!
//! The planner writes a pattern from one end to the other. A hop leads as
//! well from where it comes to back to where it set out from, so any vertex
//! that single hops lead to can be the first.

use std::collections::BTreeSet;

use super::access::{Clues, Extent, labeled};
use super::early::mentions;
use super::{Along, Hop, Landing, Listed, Reach, Slot, Step};

/// The vertex that `steps`, a scan and what follows it, are to begin with,
/// where that is another than the scan's.
pub(super) fn better(steps: &[Step], clues: &Clues<'_>) -> Option<Slot> {
    let Some((Step::Scan(first, listed), rest)) = steps.split_first() else {
        return None;
    };
    let extent = clues.access(*first, *listed).extent();
    // From one vertex on, a hop reads the edges of one.
    if extent <= Extent::One || *listed == Listed::None {
        return None;
    }
    let mut reached = BTreeSet::from([*first]);
    let mut best = (extent, None);
    for step in rest.iter().take(length(rest)) {
        let Some((_, to)) = single(step).filter(|(from, _)| reached.contains(from)) else {
            continue;
        };
        let _new = reached.insert(to);
        let other = clues.access(to, Listed::Every).extent();
        if other < best.0 {
            best = (other, Some(to));
        }
    }
    best.1
}

/// `steps`, a scan and what follows it, from the vertex in `slot` on, to
/// which single hops lead.
pub(super) fn from(mut steps: Vec<Step>, slot: Slot) -> Vec<Step> {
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
            Step::Hop(_) | Step::Filter(_) | Step::DistinctEdges(_)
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
    while Some(at) != first {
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
    }
    fills
}
