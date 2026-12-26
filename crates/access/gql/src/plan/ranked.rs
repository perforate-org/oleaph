//! The edges of a vertex taken in the order that an index has them in, where
//! only the first few rows by that order are wanted.
//!
//! `MATCH (u)-[e:WROTE]->(p) … ORDER BY e.at DESC LIMIT 10` reads ten edges of
//! a vertex and no more, however many it has, and the next ones only if
//! conditions leave some of these out.

use std::collections::BTreeSet;

use oleaph_data::PropertyId;

use super::access::{beside, property_of};
use super::early::mentions;
use super::expr::{Expr, Order};
use super::{Along, Hop, Leading, Lookup, Paging, Repeats, Slot, Step};
use crate::catalog::Catalog;
use crate::catalog::index::readable::Readable;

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
pub(super) fn ranked(mut steps: Vec<Step>, catalog: &Catalog) -> Vec<Step> {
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
    lookup: Lookup,
    order: Order,
    most: usize,
}

/// The look into `index` that finds as much as `lookup`, if there is one, and
/// all of it in the order of the values under `key`; `None` where another index
/// is the better help, for it leaves edges out that this does not.
fn turned(index: Readable, lookup: Option<&Lookup>, key: PropertyId) -> Option<Lookup> {
    let (known, by) = lookup.map_or_else(Default::default, |lookup| {
        let properties = lookup.index.by().properties();
        let known: Vec<_> = properties.zip(&lookup.alike).collect();
        (known, lookup.by.clone())
    });
    let next = |of: &Readable| of.by().properties().nth(known.len());
    let is_by_key = lookup.is_none_or(|lookup| next(&lookup.index) == Some(key));
    if next(&index) != Some(key) || !(by.is_empty() || is_by_key) {
        return None;
    }
    let first = index.by().properties().take(known.len());
    let first = first.map(|property| {
        let value = known.iter().find(|(of, _)| *of == property);
        value.map(|(_, value)| (*value).clone())
    });
    let alike = first.collect::<Option<Vec<_>>>()?;
    Some(Lookup { index, alike, by })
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
            if let Some(lookup) = self.ordered(step, &key) {
                // From all vertices, more would be read of the index than
                // there are edges to leave out.
                let is_scan = |earlier: &Step| matches!(earlier, Step::Scan(..));
                let is_wide = before.iter().take(at).any(is_scan);
                return (!is_wide).then_some(Ranked {
                    hop: at,
                    sort,
                    lookup,
                    order: *order,
                    most,
                });
            }
            key = came_from(key, step)?;
        }
        None
    }

    /// The look into an index that has the edges `step` takes in the order of
    /// `key`, if that is a property of theirs.
    fn ordered(&self, step: &Step, key: &Expr) -> Option<Lookup> {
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
        let page = Step::Page(hop, ranked.lookup, paging);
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
