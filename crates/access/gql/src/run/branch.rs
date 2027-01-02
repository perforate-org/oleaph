//! What patterns within a pattern find: ones that need not match, and ones
//! that match side by side.

use std::borrow::Borrow;
use std::collections::{BTreeMap, BTreeSet};

use leaph_gql::Value;

use crate::plan::{Slot, Unmatched};
use crate::row::Row;
use crate::run::facts::gathered::{Excess, Gathered};

/// `rows`, each marked in `mark` with its place among them.
pub(super) fn mark(mark: Slot, rows: &[Row]) -> Vec<Row> {
    let marked = (0_u64..).zip(rows);
    marked
        .map(|(at, row)| row.with([(mark, Value::Uint64(at))]))
        .collect()
}

/// The place that `row` came of, which is in `mark`.
fn origin(mark: Slot, row: &Row) -> Option<u64> {
    if let Value::Uint64(mark) = &*row.held(mark).value() {
        Some(*mark)
    } else {
        None
    }
}

/// What of `found` came of each of so `many` rows, by its `mark`; without one they came of the
/// first.
pub(super) fn each(mark: Option<Slot>, found: Vec<Row>, many: usize) -> Vec<Vec<Row>> {
    let mut each = vec![Vec::new(); many];
    for row in found {
        let origin = mark.map_or(Some(0), |mark| origin(mark, &row));
        let place = origin.and_then(|origin| usize::try_from(origin).ok());
        if let Some(rows) = place.and_then(|place| each.get_mut(place)) {
            rows.push(row);
        }
    }
    each
}

/// `row` with each of `found`, whose `fills` it takes, or what becomes of
/// it when there are none.
pub(super) fn beside(
    row: Row,
    found: &[impl Borrow<Row>],
    fills: &[Slot],
    unmatched: Unmatched,
) -> Vec<Row> {
    if found.is_empty() && unmatched == Unmatched::Kept {
        vec![row]
    } else {
        let found = found.iter();
        found
            .map(|other| filled(&row, fills, other.borrow()))
            .collect()
    }
}

/// `row` and what `other` holds in `fills`.
pub(super) fn filled(row: &Row, fills: &[Slot], other: &Row) -> Row {
    let mut row = row.clone();
    for slot in fills {
        row.put(*slot, other.held(*slot).clone());
    }
    row
}

/// A list of `rows`, a record for each of what it holds in the places of
/// `columns`.
pub(super) fn listed<'c>(
    columns: &(impl Iterator<Item = (&'c String, Slot)> + Clone),
    rows: &[Row],
) -> Value {
    let record = |row: &Row| {
        let fields = columns.clone();
        let fields = fields.map(|(name, slot)| (name.clone(), row.held(slot).value().into_owned()));
        Value::Record(fields.collect())
    };
    Value::List(rows.iter().map(record).collect())
}

/// What a branch found for rows, marked with the places of these.
pub(super) struct Marked {
    mark: Slot,
    rows: Vec<Row>,
}

impl Marked {
    /// The rows `found`, with the places they came of in `mark`.
    pub(super) const fn new(mark: Slot, found: Vec<Row>) -> Self {
        Self { mark, rows: found }
    }

    /// The place that `row` came of.
    fn origin(&self, row: &Row) -> Option<u64> {
        origin(self.mark, row)
    }

    /// What was found, and those of `rows`, which it was found for, that
    /// have nothing.
    pub(super) fn or_unmatched(self, rows: Vec<Row>) -> Vec<Row> {
        let (matched, unmatched) = self.apart(rows);
        matched.into_iter().chain(unmatched).collect()
    }

    /// The same, apart from each other.
    pub(super) fn apart(self, rows: Vec<Row>) -> (Vec<Row>, Vec<Row>) {
        let matched: BTreeSet<_> = self
            .rows
            .iter()
            .filter_map(|row| self.origin(row))
            .collect();
        let unmatched = (0_u64..).zip(rows);
        let unmatched = unmatched.filter(|(at, _)| !matched.contains(at));
        let unmatched = unmatched.map(|(_, row)| row).collect();
        (self.rows, unmatched)
    }

    /// Each row of this with each of `right` that came of the same row,
    /// whose `fills` it takes.
    pub(super) fn pair(
        self,
        mut out: Gathered<Row>,
        right: &Self,
        fills: &[Slot],
    ) -> Result<Vec<Row>, Excess> {
        let mut others: BTreeMap<_, Vec<_>> = BTreeMap::new();
        for row in &right.rows {
            others.entry(right.origin(row)).or_default().push(row);
        }
        for row in &self.rows {
            let beside = others.get(&self.origin(row)).into_iter().flatten();
            out.add(beside.map(|other| filled(row, fills, other)))?;
        }
        Ok(out.done())
    }
}
