//! The edges of a vertex taken in the order that an index has them in, where
//! only the first few rows by that order are wanted.
//!
//! `MATCH (u)-[e:WROTE]->(p) … ORDER BY e.at DESC LIMIT 10` reads ten edges of
//! a vertex and no more, however many it has, and the next ones only if
//! conditions leave some of these out. The vertices whose texts go best with some
//! words are taken so of the index of the words, and only where these are too few,
//! the others.

mod near;

use std::collections::BTreeSet;

use lara_graph::NodeLabel;
use oleaph_data::PropertyId;

use self::near::Near;
use super::{beside, labeled, property_of};
use crate::catalog::Catalog;
use crate::catalog::index::readable::Readable;
use crate::catalog::source::Clause;
use crate::plan::early::mentions;
use crate::plan::expr::{Expr, Order, is_down, reads};
use crate::plan::{
    Along, Best, Hop, Leading, Listed, Lookup, Paging, Reading, Repeats, Score, Slot, Step, Worded,
};

/// The most rows that are looked for so: more take more than one page of an
/// index for a vertex that has as many edges.
const MOST: usize = 1 << 10;

/// How many of the rows that a sort has put in order `after`, the steps that
/// follow it, look at, if not all.
pub(crate) fn first_of(after: &[Step]) -> Option<usize> {
    // These make one row of each, in the same order.
    let is_even = |step: &&Step| matches!(step, Step::Let(..) | Step::Project(_, Repeats::Kept));
    after.iter().find(|step| !is_even(step)).and_then(sliced)
}

/// How many rows `step` looks at, if it is one that takes some by number.
pub(crate) fn sliced(step: &Step) -> Option<usize> {
    let number = |expr: &Expr| {
        let Expr::Constant(value) = expr else {
            return None;
        };
        usize::try_from(value.as_i128()?).ok()
    };
    if let Step::Slice { skip, most } = step {
        let skip = skip.as_ref().map_or(Some(0), number)?;
        skip.checked_add(number(most.as_ref()?)?)
    } else {
        None
    }
}

/// `steps`, where the first few rows of each sort by a property of an edge are
/// found by an index in `catalog`, if it has one that is of the edges of each
/// vertex.
pub(in crate::plan) fn ranked(mut steps: Vec<Step>, catalog: &Catalog) -> Vec<Step> {
    let mut mentioned = BTreeSet::new();
    for step in &mut steps {
        mentions(step, &mut mentioned);
    }
    let next = mentioned.last().map_or(Slot::FIRST, |last| last.next());
    Ranks { catalog, next }.within(steps)
}

/// What is known where steps are looked through for sorts.
struct Ranks<'c> {
    catalog: &'c Catalog,
    /// The first place that no row has anything in.
    next: Slot,
}

/// A hop whose edges an index has in the order of a sort.
struct Ranked {
    /// The place of the hop among the steps, and that of the sort.
    hop: usize,
    sort: usize,
    reading: Reading,
    order: Order,
    most: usize,
}

/// Vertices that indexes have in the order of a sort by how well their texts go
/// with some words.
struct Fitting {
    /// The place of what finds them among the steps, and that of the sort.
    at: usize,
    sort: usize,
    worded: Worded,
    /// The label that these are to have.
    label: Option<NodeLabel>,
    most: usize,
}

/// What finds the vertices whose texts go with some words.
struct Found {
    /// Its place among the steps.
    at: usize,
    worded: Worded,
    /// Those that it lists though they have none of the words, if it does.
    others: Option<Listed>,
}

/// What to read of `index` for as much as `lookup` finds, if there is one, and
/// all of it in the order of the values under `key`; `None` where another index
/// is the better help, for it leaves edges out that this does not.
fn turned(index: Readable, lookup: Option<&Lookup>, key: PropertyId) -> Option<Reading> {
    let lookup = match lookup {
        Some(lookup) => Some(lookup.reading()?),
        None => None,
    };
    let lookup = lookup.as_ref();
    let (known, by) = lookup.map_or_else(Default::default, |lookup| {
        let parts = lookup.index.by().parts();
        let known: Vec<_> = parts.zip(&lookup.alike).collect();
        (known, lookup.by.clone())
    });
    // What is only of some has none of the others in any order.
    let is_whole =
        index.among(Clause::clone) == lookup.and_then(|lookup| lookup.index.among(Clause::clone));
    let next = |of: &Readable| of.by().parts().nth(known.len())?.property();
    let is_by_key = lookup.is_none_or(|lookup| next(&lookup.index) == Some(key));
    if !is_whole || next(&index) != Some(key) || !(by.is_empty() || is_by_key) {
        return None;
    }
    let first = index.by().parts().take(known.len());
    let first = first.map(|part| {
        let value = known.iter().find(|(of, _)| *of == part);
        value.map(|(_, value)| (*value).clone())
    });
    let alike = first.collect::<Option<Vec<_>>>()?;
    Some(Reading { index, alike, by })
}

impl Ranks<'_> {
    /// `steps` and those within them.
    fn within(&mut self, mut steps: Vec<Step>) -> Vec<Step> {
        for list in steps.iter_mut().flat_map(Step::within) {
            *list = self.within(std::mem::take(list));
        }
        // From the last on, so that the places of those before stay.
        for sort in (0..steps.len()).rev() {
            if let Some(ranked) = self.found(&steps, sort) {
                steps = self.led(steps, ranked);
            } else if let Some(fitting) = self.fitting(&steps, sort) {
                steps = fitting.led(steps);
            } else if let Some(near) = Near::of(self.catalog, (&steps, sort), self.next) {
                let _rest = self.fresh();
                steps = near.led(steps);
            }
        }
        steps
    }

    /// The hop that takes the edges by whose property the step at `sort` puts
    /// rows in order first.
    fn found(&self, steps: &[Step], sort: usize) -> Option<Ranked> {
        let (before, rest) = steps.split_at_checked(sort)?;
        let (Step::Sort(keys), after) = rest.split_first()? else {
            return None;
        };
        let most = first_of(after).filter(|most| (1..=MOST).contains(most))?;
        let (key, order) = keys.first()?;
        let mut key = key.clone();
        for (at, step) in before.iter().enumerate().rev() {
            if !step.is_by_row() || matches!(step, Step::Alike { .. }) {
                return None;
            }
            if let Some(reading) = self.ordered(step, &key) {
                // From all vertices, more would be read of the index than
                // there are edges to leave out.
                let is_scan = |earlier: &Step| matches!(earlier, Step::Scan(..));
                let is_wide = before.iter().take(at).any(is_scan);
                return (!is_wide).then_some(Ranked {
                    hop: at,
                    sort,
                    reading,
                    order: *order,
                    most,
                });
            }
            key = came_from(key, step)?;
        }
        None
    }

    /// The vertices that the step at `sort` puts in order first by how well their
    /// texts go with some words, the best first.
    fn fitting(&mut self, steps: &[Step], sort: usize) -> Option<Fitting> {
        let (before, rest) = steps.split_at_checked(sort)?;
        let (Step::Sort(keys), after) = rest.split_first()? else {
            return None;
        };
        let most = first_of(after).filter(|most| (1..=MOST).contains(most))?;
        let (key, order) = keys.first()?;
        if !is_down(*order) {
            return None;
        }
        let mut key = key.clone();
        for (at, step) in before.iter().enumerate().rev() {
            if !step.is_by_row() || matches!(step, Step::Alike { .. }) {
                return None;
            }
            if let Some(found) = found(before, at, &key) {
                let is_scan = |earlier: &Step| matches!(earlier, Step::Scan(..));
                let is_wide = before.iter().take(found.at).any(is_scan);
                return (!is_wide).then(|| self.taken(found, sort, most));
            }
            key = came_from(key, step)?;
        }
        None
    }

    /// `found`, the first `most` of which the step at `sort` keeps.
    fn taken(&mut self, found: Found, sort: usize, most: usize) -> Fitting {
        let Found {
            at,
            mut worded,
            others,
        } = found;
        worded.best = Some(Best {
            first: u32::try_from(most).unwrap_or(u32::MAX),
            rest: self.fresh(),
            others,
        });
        Fitting {
            at,
            sort,
            label: others.and_then(Listed::label),
            worded,
            most,
        }
    }

    /// What to read of an index that has the edges `step` takes in the order of
    /// `key`, if that is a property of theirs.
    fn ordered(&self, step: &Step, key: &Expr) -> Option<Reading> {
        let (hop, by) = if let Step::Near(hop, lookup) = step {
            (hop, Some(lookup))
        } else if let Step::Hop(hop) = step {
            (hop, None)
        } else {
            return None;
        };
        let (edge, carriers) = beside(hop)?;
        let key = property_of(key, edge)?;
        let mut indexes = self.catalog.readable(carriers);
        indexes.find_map(|index| turned(index, by, key))
    }

    /// `steps`, with the hop of `ranked` a page at a time.
    fn led(&mut self, mut steps: Vec<Step>, ranked: Ranked) -> Vec<Step> {
        let after = steps.split_off(ranked.sort);
        let mut inner = steps.split_off(ranked.hop.saturating_add(1));
        let Some(Step::Hop(hop) | Step::Near(hop, _)) = steps.pop() else {
            return steps;
        };
        let Some(Step::Sort(by)) = after.first() else {
            return steps;
        };
        let rest = self.fresh();
        let paging = Paging {
            order: ranked.order,
            first: u32::try_from(ranked.most).unwrap_or(u32::MAX),
            rest,
        };
        let known = self.known(&hop, &mut inner);
        let page = Step::Page(hop, ranked.reading, paging);
        let more: Vec<_> = std::iter::once(page).chain(known).collect();
        steps.extend(more.iter().cloned());
        steps.push(Step::Leading(Box::new(Leading {
            more,
            rest,
            steps: inner,
            by: by.clone(),
            most: ranked.most,
        })));
        steps.extend(after);
        steps
    }

    /// A step for each property of the edge of `hop` that `steps` read, which
    /// then have it from there: it is where the edge leaves, and they go on
    /// where it leads.
    fn known(&mut self, hop: &Hop, steps: &mut [Step]) -> Vec<Step> {
        let Some((edge, _)) = beside(hop).filter(|_| hop.along == Along::Out) else {
            return Vec::new();
        };
        let mut read: Vec<(Slot, Expr)> = Vec::new();
        for step in steps {
            for expr in step.exprs() {
                self.lift(expr, edge, &mut read);
            }
            if matches!(step, Step::Project(..)) {
                // Its rows are others.
                break;
            }
        }
        let read = read.into_iter();
        read.map(|(slot, value)| Step::Let(slot, value)).collect()
    }

    /// Has `expr` read each property of the edge in `edge` from a place in
    /// `read`.
    fn lift(&mut self, expr: &mut Expr, edge: Slot, read: &mut Vec<(Slot, Expr)>) {
        if property_of(expr, edge).is_some() {
            let known = read.iter().find(|(_, value)| value == expr);
            let known = known.map(|(slot, _)| *slot);
            let slot = known.unwrap_or_else(|| self.fresh());
            if known.is_none() {
                read.push((slot, expr.clone()));
            }
            *expr = Expr::Bound(slot);
            return;
        }
        for child in expr.children() {
            self.lift(child, edge, read);
        }
    }

    /// A place that no row has anything in.
    const fn fresh(&mut self) -> Slot {
        let slot = self.next;
        self.next = slot.next();
        slot
    }
}

impl Fitting {
    /// `steps`, with those vertices taken a few at a time.
    fn led(self, mut steps: Vec<Step>) -> Vec<Step> {
        let after = steps.split_off(self.sort);
        let mut inner = steps.split_off(self.at.saturating_add(1));
        let (Some(Step::Sort(by)), Some(best)) = (after.first(), &self.worded.best) else {
            return steps;
        };
        let given = self.worded.score.slot;
        inner.retain(|step| !step.gives(given));
        if let Some(label) = self.label {
            inner.insert(0, labeled(self.worded.vertex, label));
        }
        let leading = Leading {
            more: vec![Step::Worded(Box::new(self.worded.clone()))],
            rest: best.rest,
            steps: inner,
            by: by.clone(),
            most: self.most,
        };
        let _scan = steps.pop();
        steps.push(Step::Worded(Box::new(self.worded)));
        steps.push(Step::Leading(Box::new(leading)));
        steps.extend(after);
        steps
    }
}

/// What gives rows the score `key` at the step at `at` of `steps`, if that does
/// or the vertices are listed before.
fn found(steps: &[Step], at: usize, key: &Expr) -> Option<Found> {
    let (before, rest) = steps.split_at_checked(at)?;
    let step = rest.first()?;
    if let Step::Worded(worded) = step {
        let is_it = *key == Expr::Bound(worded.score.slot);
        return is_it.then(|| Found {
            at,
            worded: (**worded).clone(),
            others: None,
        });
    }
    if let Step::Score(score) = step {
        let is_it = *key == Expr::Bound(score.slot);
        return is_it.then(|| scanned(before, score)).flatten();
    }
    None
}

/// Where `steps` list the vertices that `score` is of, if the words are known by
/// then.
fn scanned(steps: &[Step], score: &Score) -> Option<Found> {
    let mut read = BTreeSet::new();
    reads(&mut score.words.clone(), &mut read);
    for (at, step) in steps.iter().enumerate().rev() {
        if step.places().iter().any(|filled| read.contains(filled)) {
            return None;
        }
        if let Step::Scan(vertex, listed) = step
            && score.of == Expr::Bound(*vertex)
        {
            let worded = Worded {
                vertex: *vertex,
                score: score.among(listed.label().into_iter()),
                best: None,
            };
            return (*listed != Listed::None).then_some(Found {
                at,
                worded,
                others: Some(*listed),
            });
        }
    }
    None
}

/// What `key`, a place or a property of what is in one, was before `step`;
/// `None` when it was neither.
fn came_from(key: Expr, step: &Step) -> Option<Expr> {
    if let Expr::Property(of, property) = key {
        let of = came_from(*of, step)?;
        return Some(Expr::Property(Box::new(of), property));
    }
    let Expr::Bound(slot) = key else {
        return None;
    };
    if let Step::Project(columns, _) = step {
        let column = columns.iter().find(|(filled, _)| *filled == slot);
        return column.map(|(_, value)| value.clone());
    }
    if let Step::Let(filled, value) = step
        && *filled == slot
    {
        return Some(value.clone());
    }
    Some(key)
}

#[cfg(test)]
mod tests {
    use leaph_gql::Value;
    use oleaph_data::PropertyId;

    use super::turned;
    use crate::catalog::index::Sharing;
    use crate::plan::access::tests::look;
    use crate::plan::expr::Expr;

    /// The number that `expr` is.
    fn number(expr: &Expr) -> i64 {
        let Expr::Constant(Value::Int64(number)) = expr else {
            panic!("{expr:?} was not asked for");
        };
        *number
    }

    #[test]
    fn another_index_is_looked_into_for_the_same_values() {
        let known = look(&[1, 2], Sharing::Many, &[10, 20]);
        let into = |properties: &[u16], key| {
            let other = look(properties, Sharing::Many, &[]).index;
            let found = turned(other, Some(&known), PropertyId::new(key))?;
            let values = found.alike.iter().map(number);
            Some(values.collect::<Vec<_>>())
        };
        assert_eq!(into(&[2, 1, 3], 3), Some(vec![20, 10]));
        assert_eq!(into(&[2, 1, 3], 4), None, "it is not in that order");
        assert_eq!(into(&[2, 3, 1], 3), None, "it has more than was asked for");
        assert_eq!(into(&[1, 4, 3], 3), None, "nothing is known of `4`");
    }
}
