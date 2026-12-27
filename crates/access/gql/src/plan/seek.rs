//! Vertices looked up by their ids, where a query says which it means.
//!
//! `MATCH (a) WHERE ELEMENT_ID(a) = $id` is planned as a look at every
//! vertex there is and then a condition. An id says where its vertex is, so
//! one read does. Of a hop to such a vertex, only the edges between the two
//! are read, which neither the other edges of a vertex slow down nor a change
//! to them outruns.
//!
//! Where an index tells of the vertices that a condition wants, those are
//! read of it, and so are the edges of a vertex. A pattern is gone through
//! from the vertex, or the edge, that is found the soonest ([`start`]).

use std::collections::BTreeSet;

use super::access::{Access, Clues, labeled};
use super::expr::{Expr, Function};
use super::{Along, Hop, Landing, Listed, Reach, Slot, Step, start};
use crate::catalog::Catalog;

/// `steps`, with a [`Step::Seek`] for each [`Step::Scan`] of which only the
/// vertex of an id is kept, that the rows before it have, a [`Step::Lookup`]
/// where an index in `catalog` tells of those that are, and each hop to one told
/// where it leads before.
///
/// The condition stays: a vertex is only found sooner.
pub(super) fn seek(steps: Vec<Step>, catalog: &Catalog) -> Vec<Step> {
    within(steps, catalog, &BTreeSet::new(), &[])
}

/// As [`seek`], of a list of steps whose rows begin with something in the
/// places of `outer`, and are kept only where each of `after` is true.
fn within(
    steps: Vec<Step>,
    catalog: &Catalog,
    outer: &BTreeSet<Slot>,
    after: &[&Expr],
) -> Vec<Step> {
    let mut held = outer.clone();
    let mut out = Vec::with_capacity(steps.len());
    let mut ahead = steps.into_iter();
    while let Some(mut step) = ahead.next() {
        if matches!(step, Step::Scan(..)) {
            let all: Vec<_> = std::iter::once(step).chain(ahead).collect();
            let met = met(all.get(1..).unwrap_or_default(), after);
            let clues = Clues {
                catalog,
                held: &held,
                met: &met,
            };
            let better = start::better(&all, &clues);
            ahead = match better {
                Some(better) => start::from(all, better),
                None => all,
            }
            .into_iter();
            step = match ahead.next() {
                Some(first) => first,
                None => return out,
            };
        }
        let met = met(ahead.as_slice(), after);
        let clues = Clues {
            catalog,
            held: &held,
            met: &met,
        };
        // What one side of a pair finds goes on in the pair as it is.
        let goes_on: &[&Expr] = if matches!(step, Step::Pair { .. }) {
            &met
        } else {
            &[]
        };
        for list in step.within() {
            *list = within(std::mem::take(list), catalog, &held, goes_on);
        }
        let places = step.places();
        if let Step::Scan(slot, listed) = step {
            out.extend(found(slot, listed, clues.access(slot, listed)));
        } else if let Step::Hop(hop) = step {
            let to = if let (Landing::Fill(slot), Reach::One) = (hop.to, &hop.reach) {
                clues.id(slot).map(|id| (slot, id))
            } else {
                None
            };
            if to.is_none()
                && let Some(lookup) = clues.near(&hop)
            {
                out.push(Step::Near(hop, lookup));
            } else {
                out.extend(led(hop, to));
            }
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
            | Step::Near(..)
            | Step::Page(..)
            | Step::Let(..)
            | Step::Unnest { .. }
            | Step::DistinctEdges(_)
            | Step::Pair { .. } => {}
            // Past these it is another row, or may be there whatever comes.
            Step::Seek(..)
            | Step::Lookup(..)
            | Step::Along(..)
            | Step::Leading(_)
            | Step::Optional(_)
            | Step::Each { .. }
            | Step::Beside(_)
            | Step::Fixpoint(_)
            | Step::Fold { .. }
            | Step::Alike { .. }
            | Step::Project(..)
            | Step::Window(_)
            | Step::Sort(_)
            | Step::Slice { .. }
            | Step::Combine { .. }
            | Step::Aside(_)
            | Step::Current
            | Step::Change(_)
            | Step::Merge(..) => return met,
        }
    }
    met.extend(after);
    met
}

/// Finds the vertices for `slot` that are among `listed` by `access`.
fn found(slot: Slot, listed: Listed, access: Access) -> Vec<Step> {
    let (step, told) = match access {
        Access::Id(id) => (Step::Seek(slot, id), None),
        Access::Lookup(label, lookup) => (Step::Lookup(slot, label, lookup), Some(label)),
        Access::Listed(fewer) => return vec![Step::Scan(slot, fewer)],
    };
    match listed {
        Listed::With(label) if told != Some(label) => {
            vec![step, labeled(slot, label)]
        }
        Listed::With(_) | Listed::Every | Listed::None => vec![step],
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

#[cfg(test)]
mod tests {
    use leaph_gql::Value;
    use leaph_gql::ast::CmpOp;
    use oleaph_data::PropertyId;

    use super::seek;
    use crate::catalog::index::{Phase, Sharing};
    use crate::catalog::{Catalog, Named};
    use crate::plan::access::labeled;
    use crate::plan::expr::{Expr, Function, Property};
    use crate::plan::{Listed, Slot, Step};

    #[test]
    fn the_label_that_an_index_is_of_is_not_asked_for_again() {
        let [person, admin] = ["Person", "Admin"].map(|name| name.parse().unwrap());
        let names = [&person, &admin].map(|name| Named::NodeLabel(Clone::clone(name)));
        let known = Catalog::default().learn(&names).unwrap();
        let [person, admin] = [person, admin].map(|name| known.node_label(&name).unwrap());
        let age = PropertyId::new(1);
        let index = "i".parse().unwrap();
        let made = known.index(&index, (person, age), Sharing::Many);
        let (building, id) = made.unwrap();
        let catalog = building.advance(id, Phase::Ready).unwrap();
        let slot = Slot::FIRST;
        let property = Property {
            name: "age".into(),
            number: Some(age),
        };
        let has = Expr::Property(Box::new(Expr::Bound(slot)), property);
        let five = Expr::Constant(Value::Int64(5));
        let is_five = Expr::Apply(Function::Compare(CmpOp::Eq), vec![has, five]);
        let steps = |listed, more: Vec<Step>| {
            let scan = [Step::Scan(slot, Listed::With(listed))];
            let steps = scan.into_iter().chain(more);
            let steps = steps.chain([Step::Filter(vec![is_five.clone()])]);
            seek(steps.collect(), &catalog)
        };
        let own = steps(person, Vec::new());
        assert!(matches!(
            own.as_slice(),
            [Step::Lookup(..), Step::Filter(_)]
        ));
        // That of another label is.
        let other = steps(admin, vec![labeled(slot, person)]);
        assert!(matches!(
            other.as_slice(),
            [
                Step::Lookup(..),
                Step::Filter(_),
                Step::Filter(_),
                Step::Filter(_)
            ]
        ));
    }
}
