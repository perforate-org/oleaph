//! Vertices looked up by their ids, where a query says which it means.
//!
//! `MATCH (a) WHERE ELEMENT_ID(a) = $id` is planned as a look at every
//! vertex there is and then a condition. An id says where its vertex is, so
//! one read does. Of a hop to such a vertex, only the edges between the two
//! are read, which neither the other edges of a vertex slow down nor a change
//! to them outruns.

use std::collections::BTreeSet;

use leaph_gql::ast::CmpOp;

use super::early::reads;
use super::expr::{Expr, Function, Labels};
use super::{Along, Hop, Landing, Listed, Reach, Slot, Step};

/// `steps`, with a [`Step::Seek`] for each [`Step::Scan`] of which only the
/// vertex of an id is kept, that the rows before it have, and each hop to one
/// told where it leads before.
///
/// The condition stays: a vertex is only found sooner.
pub(super) fn seek(steps: Vec<Step>) -> Vec<Step> {
    within(steps, &BTreeSet::new(), &[])
}

/// As [`seek`], of a list of steps whose rows begin with something in the
/// places of `outer`, and are kept only where each of `after` is true.
fn within(steps: Vec<Step>, outer: &BTreeSet<Slot>, after: &[&Expr]) -> Vec<Step> {
    let mut held = outer.clone();
    let mut out = Vec::with_capacity(steps.len());
    let mut ahead = steps.into_iter();
    while let Some(mut step) = ahead.next() {
        let met = met(ahead.as_slice(), after);
        // What one side of a pair finds goes on in the pair as it is.
        let goes_on: &[&Expr] = if matches!(step, Step::Pair { .. }) {
            &met
        } else {
            &[]
        };
        for list in step.within() {
            *list = within(std::mem::take(list), &held, goes_on);
        }
        let places = step.places();
        if let Step::Scan(slot, listed) = step
            && let Some(id) = wanted(&met, slot, &held)
        {
            out.extend(found(slot, listed, id));
        } else if let Step::Hop(hop) = step {
            let to = if let (Landing::Fill(slot), Reach::One) = (hop.to, &hop.reach) {
                wanted(&met, slot, &held).map(|id| (slot, id))
            } else {
                None
            };
            out.extend(led(hop, to));
        } else {
            out.push(step);
        }
        held.extend(places);
    }
    out
}

/// What is true of each row that is left after `steps`, and then after
/// `after`, as it was before them.
fn met<'a>(steps: &'a [Step], after: &[&'a Expr]) -> Vec<&'a Expr> {
    let mut met = Vec::new();
    for step in steps {
        match step {
            Step::Filter(conditions) => met.extend(conditions),
            // These add to a row, or drop it.
            Step::Scan(..)
            | Step::Hop(_)
            | Step::Let(..)
            | Step::Unnest { .. }
            | Step::DistinctEdges(_)
            | Step::Pair { .. } => {}
            // Past these it is another row, or may be there whatever comes.
            Step::Seek(..)
            | Step::Optional(_)
            | Step::Each { .. }
            | Step::Fold { .. }
            | Step::Alike { .. }
            | Step::Project(..)
            | Step::Sort(_)
            | Step::Slice { .. }
            | Step::Combine { .. }
            | Step::Change(_)
            | Step::Merge(..) => return met,
        }
    }
    met.extend(after);
    met
}

/// Finds the vertex of `id` for `slot`, if it is one of `listed`.
fn found(slot: Slot, listed: Listed, id: Expr) -> Vec<Step> {
    match listed {
        Listed::Every => vec![Step::Seek(slot, id)],
        Listed::With(label) => {
            let labels = Labels::Is(Some(label), None);
            let labeled = Expr::Labeled(Box::new(Expr::Bound(slot)), labels);
            vec![Step::Seek(slot, id), Step::Filter(vec![labeled])]
        }
        Listed::None => vec![Step::Scan(slot, listed)],
    }
}

/// `hop`, to the vertex of the id `to` if it says one, which `hop` was to
/// put in a place. It sets out from where the edges leave if both ends are
/// known: they are kept there.
fn led(mut hop: Hop, to: Option<(Slot, Expr)>) -> impl Iterator<Item = Step> {
    let known = to.map(|(slot, id)| {
        hop.to = Landing::Meet(slot);
        Step::Let(slot, Expr::Apply(Function::VertexOf, vec![id]))
    });
    if let (Landing::Meet(slot), Along::In, Reach::One) = (hop.to, hop.along, &hop.reach) {
        hop.to = Landing::Meet(std::mem::replace(&mut hop.from, slot));
        hop.along = Along::Out;
    }
    known.into_iter().chain([Step::Hop(hop)])
}

/// The id that the vertex in `slot` has where all of `met` is true, if that
/// says one that is made of what is `held` by then.
fn wanted(met: &[&Expr], slot: Slot, held: &BTreeSet<Slot>) -> Option<Expr> {
    let mut ids = met.iter().flat_map(|all| ids(all, slot));
    ids.find(|id| {
        let mut read = BTreeSet::new();
        reads(&mut id.clone(), &mut read);
        read.is_subset(held)
    })
}

/// What the id of the vertex in `slot` equals wherever `condition` is true.
fn ids(condition: &Expr, slot: Slot) -> Vec<Expr> {
    if let Expr::And(both) = condition {
        both.iter().flat_map(|one| ids(one, slot)).collect()
    } else if let Expr::Apply(Function::Compare(CmpOp::Eq), sides) = condition
        && let [one, other] = sides.as_slice()
    {
        [(one, other), (other, one)]
            .into_iter()
            .filter(|(of, _)| is_id_of(of, slot))
            .map(|(_, id)| id.clone())
            .collect()
    } else {
        Vec::new()
    }
}

/// Whether `expr` is the id of the vertex in `slot`.
fn is_id_of(expr: &Expr, slot: Slot) -> bool {
    matches!(expr, Expr::Apply(Function::ElementId, of) if *of == [Expr::Bound(slot)])
}
