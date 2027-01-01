//! Vertices whose vectors are nearest to something, taken of an index of these where only the
//! first few are wanted.

use std::collections::BTreeSet;
use std::sync::Arc;

use lara_graph::NodeLabel;
use leaph_gql::postgres::PostgresFunction;
use oleaph_data::{Likeness, Reading, Shape};

use super::{MOST, came_from, first_of};
use crate::catalog::Catalog;
use crate::catalog::index::Nearing;
use crate::plan::access::{apart, compared_alone, property_of};
use crate::plan::expr::{Expr, Function, is_down, reads_outside};
use crate::plan::looking::{Closest, Labeled};
use crate::plan::{Around, Leading, Listed, Slot, Step};

/// How many more an index is asked for than are wanted. Of two vertices that are about as
/// far it may tell of either first, so that it is asked again where the last that it told
/// of is about as far as the last that is wanted: seldom, if some are between them.
const SPARE: usize = 8;

/// Vertices that an index has in the order of a sort by how far their vectors are from
/// something.
pub(super) struct Near {
    /// The place of what lists them among the steps, and that of the sort.
    at: usize,
    sort: usize,
    /// The places of steps between the two that go before both, the last first.
    apart: Vec<usize>,
    closest: Closest,
    most: usize,
}

/// How far a vector is from another, as an index of vectors that are near by that tells.
fn farness(function: Function) -> Option<Likeness> {
    let by = [
        (PostgresFunction::Euclidean, Likeness::Euclidean),
        (PostgresFunction::CosineDistance, Likeness::Cosine),
        (PostgresFunction::NegativeInner, Likeness::Dot),
    ];
    let mut by = by.into_iter();
    let found = by.find(|(how, _)| function == Function::Postgres(*how))?;
    Some(found.1)
}

/// What a row has before the vertices are found that are near to something.
struct Known {
    /// Places that steps before fill.
    held: BTreeSet<Slot>,
    /// Places that the vertex and the steps after it fill, or read. All others are
    /// filled outside of these steps.
    later: BTreeSet<Slot>,
}

impl Known {
    /// What it has of steps `ahead`, where a vertex and the steps after it are to follow.
    fn of<'s>(ahead: impl Iterator<Item = &'s Step>, (vertex, after): (Slot, &[&Step])) -> Self {
        let mut held = BTreeSet::new();
        for step in ahead {
            step.holds(&mut held);
        }
        // What is read past one of these is worked out of what was there before.
        let after = after
            .iter()
            .filter(|step| !matches!(step, Step::Project(..)));
        let later = after.flat_map(|step| step.places());
        Self {
            held,
            later: later.chain([vertex]).collect(),
        }
    }

    /// Whether it has what is in all of these `places`.
    fn has_all(&self, places: &BTreeSet<Slot>) -> bool {
        let is_known = |place| self.held.contains(place) || !self.later.contains(place);
        places.iter().all(is_known)
    }
}

/// Whether `step` puts one row at most, the same for all, beside each.
fn is_one_apart(step: &Step) -> bool {
    let Step::Beside(beside) = step else {
        return false;
    };
    let is_same = matches!(beside.around, Around::Nothing) && beside.on.is_empty();
    is_same && beside.then.is_empty() && is_one(&beside.steps)
}

/// Whether `steps` make one row at most of one.
fn is_one(steps: &[Step]) -> bool {
    steps.iter().fold(true, |is_one, step| {
        if let Step::Fold { by, sets, .. } = step
            && by.is_empty()
            && sets.is_none()
        {
            return true;
        }
        let keeps = if let Step::Each { steps: within, .. } = step {
            self::is_one(within)
        } else {
            matches!(
                step,
                Step::Filter(_)
                    | Step::Let(..)
                    | Step::Project(..)
                    | Step::Sort(_)
                    | Step::Slice { .. }
            )
        };
        is_one && keeps
    })
}

impl Near {
    /// The vertices that the step at `sort` of `steps` puts in order first by how far their
    /// vectors are from something, the nearest first, where `catalog` has an index of these. What
    /// comes after them goes to `rest`.
    pub(super) fn of(
        catalog: &Catalog,
        (steps, sort): (&[Step], usize),
        rest: Slot,
    ) -> Option<Self> {
        let (before, after) = steps.split_at_checked(sort)?;
        let (Step::Sort(keys), after) = after.split_first()? else {
            return None;
        };
        let most = first_of(after).filter(|most| (1..=MOST).contains(most))?;
        let (key, order) = keys.first()?;
        // Those without a vector come last, with the others that the index has not.
        if is_down(*order) || order.has_nulls_first() {
            return None;
        }
        let mut key = key.clone();
        let mut apart = Vec::new();
        for (at, step) in before.iter().enumerate().rev() {
            if is_one_apart(step) {
                apart.push(at);
                continue;
            }
            if !step.is_by_row() || matches!(step, Step::Alike { .. }) {
                return None;
            }
            if let Step::Scan(vertex, Listed::With(label)) = step
                && let Some(far) = far(catalog, &key, (*vertex, *label))
            {
                let first = u32::try_from(most.saturating_add(SPARE)).unwrap_or(u32::MAX);
                let closest = closest((before, at), &apart, (*vertex, far), (first, rest))?;
                return Some(Self {
                    at,
                    sort,
                    apart,
                    closest,
                    most,
                });
            }
            key = before_step(key, step)?;
        }
        None
    }

    /// `steps`, with those vertices taken a few at a time.
    pub(super) fn led(self, mut steps: Vec<Step>) -> Vec<Step> {
        let after = steps.split_off(self.sort);
        let Some(Step::Sort(by)) = after.first() else {
            return steps;
        };
        let mut at = self.at;
        for apart in self.apart.into_iter().rev() {
            // Those that went before are out of the way: each comes from where it was.
            let step = steps.remove(apart);
            steps.insert(at, step);
            at = at.saturating_add(1);
        }
        let inner = steps.split_off(at.saturating_add(1));
        let more = Step::Closest(Box::new(self.closest));
        let Step::Closest(closest) = &more else {
            return steps;
        };
        let leading = Leading {
            rest: closest.rest,
            more: vec![more.clone()],
            steps: inner,
            by: by.clone(),
            most: self.most,
        };
        let _scan = steps.pop();
        steps.extend([more, Step::Leading(Box::new(leading))]);
        steps.extend(after);
        steps
    }
}

/// What finds the vertices that the one at `at` of `steps` lists, by an index of how `far` each
/// is, where the steps in the places `apart` go before it; `None` where what they are to be near
/// to is not known by then.
fn closest(
    (steps, at): (&[Step], usize),
    apart: &[usize],
    (vertex, (nearing, shape, to)): (Slot, (Nearing, Shape, Expr)),
    (first, rest): (u32, Slot),
) -> Option<Closest> {
    let ahead = steps.iter().take(at);
    // From each of many, more would be read of the index than there are vertices.
    if ahead.clone().any(|step| matches!(step, Step::Scan(..))) {
        return None;
    }
    let moved = apart.iter().filter_map(|place| steps.get(*place));
    let inner = steps.iter().enumerate().skip(at.saturating_add(1));
    let inner = inner.filter(|(place, _)| !apart.contains(place));
    let inner: Vec<_> = inner.map(|(_, step)| step).collect();
    let known = Known::of(ahead.chain(moved), (vertex, &inner));
    known.has_all(&reads_outside(&to)).then(|| Closest {
        vertex,
        among: told_by(&inner, (vertex, &nearing), &known),
        index: nearing.index,
        shape,
        to,
        first,
        rest,
    })
}

/// The index that has the vertices with `label` in the order of `key`, and what
/// they are then to be near to, if `key` is how far the vector of the one in
/// `vertex` is from something.
fn far(
    catalog: &Catalog,
    key: &Expr,
    (vertex, label): (Slot, NodeLabel),
) -> Option<(Nearing, Shape, Expr)> {
    let Expr::Apply(function, of) = key else {
        return None;
    };
    let likeness = farness(*function)?;
    let [one, other] = of.as_slice() else {
        return None;
    };
    // It is as far from the one to the other as back.
    let (property, to) = property_of(one, vertex)
        .map(|property| (property, other))
        .or_else(|| Some((property_of(other, vertex)?, one)))?;
    catalog.every_index().find_map(|(id, index)| {
        let nearing = index.nearing(id)?;
        let Reading::Vector(shape) = nearing.reading else {
            return None;
        };
        let is_it = nearing.label == label
            && index.text() == Some(property)
            && shape.likeness() == likeness;
        is_it.then(|| (nearing, shape, to.clone()))
    })
}

/// Which vertices the index `nearing` is to tell of, those that go into `vertex`: of
/// what `steps` ask of them by what is `known` before, all that it says itself.
fn told_by(steps: &[&Step], (vertex, nearing): (Slot, &Nearing), known: &Known) -> Labeled {
    let mut told = Labeled {
        label: nearing.label,
        whose: Vec::new(),
        beside: Arc::clone(&nearing.beside),
    };
    // After that a place may hold something else.
    let steps = steps
        .iter()
        .take_while(|step| !matches!(step, Step::Project(..)));
    for step in steps {
        let Step::Filter(conditions) = step else {
            continue;
        };
        for condition in conditions
            .iter()
            .flat_map(|one| apart(std::slice::from_ref(one)))
        {
            let mut read = reads_outside(condition);
            let _was = read.remove(&vertex);
            let alone = Labeled {
                whose: vec![condition.clone()],
                ..told.clone()
            };
            if known.has_all(&read) && compared_alone(&alone, vertex).is_some() {
                told.whose.push(condition.clone());
            }
        }
    }
    told
}

/// What `expr` was before `step`; `None` where it reads something that `step` makes and
/// that is not computed of a row alone.
fn before_step(mut expr: Expr, step: &Step) -> Option<Expr> {
    if let Expr::Bound(slot) = expr {
        return came_from(Expr::Bound(slot), step);
    }
    for child in expr.children() {
        *child = before_step(child.clone(), step)?;
    }
    Some(expr)
}
