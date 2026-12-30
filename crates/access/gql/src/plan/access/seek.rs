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

use super::{Access, Clues, Reads, labeled, start};
use crate::catalog::Catalog;
use crate::plan::expr::{Expr, Function, Labels};
use crate::plan::{Along, Hop, Landing, Listed, Reach, Score, Slot, Step, Untold, Worded};

/// `steps`, with a [`Step::Seek`] for each [`Step::Scan`] of which only the
/// vertex of an id is kept, that the rows before it have, a [`Step::Lookup`]
/// where one of the indexes, read by what is beside them, tells of those that are, or
/// a [`Step::Worded`] where one of words does, and each hop to one told where it leads
/// before.
///
/// The condition stays: a vertex is only found sooner.
pub(in crate::plan) fn seek(steps: Vec<Step>, indexes: (&Catalog, Reads)) -> Vec<Step> {
    within(steps, indexes, &BTreeSet::new(), &[])
}

/// As [`seek`], of a list of steps whose rows begin with something in the
/// places of `outer`, and are kept only where each of `after` is true.
fn within(
    steps: Vec<Step>,
    indexes: (&Catalog, Reads),
    outer: &BTreeSet<Slot>,
    after: &[&Expr],
) -> Vec<Step> {
    let mut held = outer.clone();
    let mut out = Vec::with_capacity(steps.len());
    let mut ahead = steps.into_iter();
    while let Some(mut step) = ahead.next() {
        if matches!(step, Step::Scan(..)) {
            let all: Vec<_> = std::iter::once(step).chain(ahead).collect();
            let rest = all.get(1..).unwrap_or_default();
            let met = met(rest, after);
            let clues = Clues {
                indexes,
                held: &held,
                met: &met,
                scores: &scores(rest),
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
            indexes,
            held: &held,
            met: &met,
            scores: &scores(ahead.as_slice()),
        };
        // What one side of a pair finds goes on in the pair as it is.
        let goes_on: &[&Expr] = if matches!(step, Step::Pair { .. }) {
            &met
        } else {
            &[]
        };
        // Another query to combine with begins as this one did.
        let is_other = matches!(step, Step::Combine { .. });
        let began = if is_other { outer } else { &held };
        for list in step.within() {
            *list = within(std::mem::take(list), indexes, began, goes_on);
        }
        let mut then = held.clone();
        step.holds(&mut then);
        if let Step::Scan(slot, listed) = step {
            let access = clues.access(slot, listed);
            if let Access::Worded(score) = &access {
                let left = ahead.filter(|later| !later.gives(score.slot));
                ahead = left.collect::<Vec<_>>().into_iter();
            }
            out.extend(found(slot, listed, access));
        } else if let Step::Hop(hop) = step {
            if let Some((at, slot, listed)) = scanned(&out)
                && goes_anywhere(&hop, slot, listed)
            {
                out.truncate(at);
                out.extend(anywhere(hop, slot, listed));
                held = then;
                continue;
            }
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
        held = then;
    }
    out
}

/// Where the last of `steps` look at all vertices that are listed, whether or
/// not they say again what label those carry.
fn scanned(steps: &[Step]) -> Option<(usize, Slot, Listed)> {
    let (steps, told) = match steps {
        [before @ .., Step::Filter(told)] => (before, told.as_slice()),
        all => (all, [].as_slice()),
    };
    let [before @ .., Step::Scan(slot, listed)] = steps else {
        return None;
    };
    let said = listed.label().map(|label| Labels::Is(Some(label), None));
    let is_told = |fact: &Expr| {
        matches!(fact, Expr::Labeled(of, labels)
            if **of == Expr::Bound(*slot) && Some(labels) == said.as_ref())
    };
    told.iter()
        .all(is_told)
        .then_some((before.len(), *slot, *listed))
}

/// Whether `hop` looks for the shortest walks to every vertex in `slot`, which
/// are all those that are `listed`.
fn goes_anywhere(hop: &Hop, slot: Slot, listed: Listed) -> bool {
    matches!(hop.reach, Reach::Shortest(..))
        && hop.to == Landing::Meet(slot)
        && hop.from != slot
        && listed != Listed::None
}

/// `hop` to whatever vertices it leads to, of which those stay that are
/// `listed`: a look at every vertex, only to ask whether it leads there, is
/// spared.
fn anywhere(hop: Hop, slot: Slot, listed: Listed) -> impl Iterator<Item = Step> {
    let to = Landing::Fill(slot);
    let labeled = listed.label().map(|label| labeled(slot, label));
    std::iter::once(Step::Hop(Hop { to, ..hop })).chain(labeled)
}

/// What is true of each row that is left after `steps`, and then after
/// `after`, as it was before them.
pub(super) fn met<'a>(steps: &'a [Step], after: &[&'a Expr]) -> Vec<&'a Expr> {
    let mut met = Vec::new();
    for step in steps {
        match step {
            Step::Filter(conditions) => met.extend(conditions),
            // These add to a row, or drop it.
            Step::Scan(..)
            | Step::Census(..)
            | Step::Hop(_)
            | Step::Tally(..)
            | Step::Near(..)
            | Step::Page(..)
            | Step::Let(..)
            | Step::Score(_)
            | Step::Unnest { .. }
            | Step::DistinctEdges(_)
            | Step::Draw(..)
            | Step::Pair { .. } => {}
            // Past these it is another row, or may be there whatever comes.
            Step::Seek(..)
            | Step::Lookup(..)
            | Step::Worded(_)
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

/// The scores that `steps` give the rows, one after another.
fn scores(steps: &[Step]) -> Vec<&Score> {
    let ahead = steps.iter().take_while(|step| step.is_by_row());
    let scores = ahead.filter_map(|step| {
        if let Step::Score(score) = step {
            Some(&**score)
        } else {
            None
        }
    });
    scores.collect()
}

/// Finds the vertices for `slot` that are among `listed` by `access`.
fn found(slot: Slot, listed: Listed, access: Access) -> Vec<Step> {
    let (step, told) = match access {
        Access::Id(id) => (Step::Seek(slot, id), None),
        Access::Lookup(label, lookup) => (
            Step::Lookup(slot, label, lookup, Untold::Everywhere),
            Some(label),
        ),
        Access::Worded(score) => {
            let worded = Worded {
                vertex: slot,
                score,
                best: None,
            };
            (Step::Worded(Box::new(worded)), None)
        }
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
    use lara_graph::NodeLabel;
    use leaph_gql::Value;
    use leaph_gql::ast::{CmpOp, SetOp};
    use oleaph_data::PropertyId;

    use super::seek;
    use crate::catalog::index::{Phase, Sharing};
    use crate::catalog::{Catalog, Named};
    use crate::plan::access::labeled;
    use crate::plan::expr::{Expr, Function, Property};
    use crate::plan::{Listed, Repeats, Slot, Step};

    /// A catalog with an index of a label by a property, and these two.
    fn indexed() -> (Catalog, [NodeLabel; 2], Property) {
        let [person, admin] = ["Person", "Admin"].map(|name| name.parse().unwrap());
        let names = [&person, &admin].map(|name| Named::NodeLabel(Clone::clone(name)));
        let known = Catalog::default().learn(&names).unwrap();
        let labels = [person, admin].map(|name| known.node_label(&name).unwrap());
        let age = PropertyId::new(1);
        let index = "i".parse().unwrap();
        let made = known.index(&index, (labels[0], age), Sharing::Many);
        let (building, id) = made.unwrap();
        let property = Property {
            name: "age".into(),
            number: Some(age),
        };
        (
            building.advance(id, Phase::Ready).unwrap(),
            labels,
            property,
        )
    }

    #[test]
    fn the_label_that_an_index_is_of_is_not_asked_for_again() {
        let (catalog, [person, admin], property) = indexed();
        let slot = Slot::FIRST;
        let has = Expr::Property(Box::new(Expr::Bound(slot)), property);
        let five = Expr::Constant(Value::Int64(5));
        let is_five = Expr::Apply(Function::Compare(CmpOp::Eq), vec![has, five]);
        let steps = |listed, more: Vec<Step>| {
            let scan = [Step::Scan(slot, Listed::With(listed))];
            let steps = scan.into_iter().chain(more);
            let steps = steps.chain([Step::Filter(vec![is_five.clone()])]);
            seek(steps.collect(), (&catalog, |_| None))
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

    #[test]
    fn a_place_that_is_used_again_has_nothing_in_it_before_that() {
        let (catalog, [person, _], age) = indexed();
        let first = Slot::FIRST;
        let [second, third] = [first.next(), first.next().next()];
        let scan = |slot| Step::Scan(slot, Listed::With(person));
        let age = |slot| Expr::Property(Box::new(Expr::Bound(slot)), age.clone());
        let alike = |a, b| Expr::Apply(Function::Compare(CmpOp::Eq), vec![age(a), age(b)]);
        let found = |anew| {
            let begun = [first, second, third].map(scan).into_iter().chain([anew]);
            let more = [second, third].map(scan).into_iter();
            let more = more.chain([Step::Filter(vec![alike(second, third)])]);
            let mut steps = seek(begun.chain(more).collect(), (&catalog, |_| None));
            steps.split_off(4)
        };
        let kept = vec![(first, Expr::Bound(first))];
        let combined = Step::Combine {
            how: SetOp::UnionAll,
            with: vec![scan(first)],
            columns: vec![(first, first)],
        };
        for anew in [Step::Project(kept, Repeats::Kept), combined] {
            assert!(matches!(
                found(anew).as_slice(),
                [Step::Scan(..), Step::Lookup(..), Step::Filter(_)]
            ));
        }
        // Another query to combine with begins as the first did, too.
        let other = vec![
            scan(second),
            scan(third),
            Step::Filter(vec![alike(second, third)]),
        ];
        let beside = Step::Combine {
            how: SetOp::UnionAll,
            with: other,
            columns: vec![(first, second)],
        };
        let steps = [first, second, third].map(scan).into_iter();
        let steps = seek(steps.chain([beside]).collect(), (&catalog, |_| None));
        assert!(matches!(
            steps.as_slice(),
            [.., Step::Combine { with, .. }]
                if matches!(with.as_slice(), [Step::Scan(..), Step::Lookup(..), Step::Filter(_)])
        ));
    }
}
