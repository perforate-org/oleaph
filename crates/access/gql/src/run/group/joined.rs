//! Rows joined to others that were found once, by values that are equal.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::mem::{Discriminant, discriminant};

use leaph_gql::ast::CmpOp;
use leaph_gql::{GroupKey, Value};
use leaph_gql_eval::scalar::eval_compare_expr;

use crate::plan::{Beside, Misfit};
use crate::row::Row;
use crate::run::Broken;
use crate::run::branch::beside as each;
use crate::run::eval::function::comparable;
use crate::run::facts::gathered::{Excess, Gathered, is_within_bounds};
use crate::run::fault::Fault;

/// What values of a kind have in common, for `=` to tell them apart as a hash
/// table does; `None` for numbers, all of which are of one kind.
type Kind = Option<Discriminant<Value>>;

/// The values that a row is joined by.
struct Keys {
    values: Vec<Value>,
    /// The kinds of these, if each is of one.
    kinds: Option<Vec<Kind>>,
}

impl Keys {
    /// `values`; `None` where one is NULL, which is equal to nothing.
    fn of(values: Vec<Value>) -> Option<Self> {
        let values: Vec<_> = values.into_iter().map(comparable).collect();
        let is_known = !values.contains(&Value::Null);
        is_known.then(|| Self {
            kinds: values.iter().map(kind).collect(),
            values,
        })
    }

    /// The same for all that are equal, among those of the same kinds.
    fn group(&self) -> Vec<GroupKey> {
        let values = self.values.iter().map(|value| {
            // Where it was said has no part in when it was.
            if let Value::ZonedDateTime(seconds, nanos, _) = value {
                Value::ZonedDateTime(*seconds, *nanos, 0)
            } else {
                value.clone()
            }
        });
        values.map(GroupKey::new).collect()
    }

    /// Whether each is equal to that of `other`.
    fn are(&self, other: &Self, misfit: Misfit) -> Result<bool, Fault> {
        for (left, right) in self.values.iter().zip(&other.values) {
            let is = match eval_compare_expr(left.clone(), CmpOp::Eq, right.clone()) {
                Err(_) if misfit == Misfit::Unequal => return Ok(false),
                is => is?,
            };
            if is != Value::Bool(true) {
                return Ok(false);
            }
        }
        Ok(true)
    }
}

/// The kind of `value`; `None` when `=` may say that it is equal to one of
/// another, or to none.
fn kind(value: &Value) -> Option<Kind> {
    if value.is_numeric() {
        // No number is NaN, whatever `=` says of that.
        let is_number = eval_compare_expr(value.clone(), CmpOp::Eq, value.clone());
        return (is_number == Ok(Value::Bool(true))).then_some(None);
    }
    if let Value::Cidr(network) = value {
        // It is equal to an address that is the same.
        return kind(&Value::Inet(*network));
    }
    let is_plain = matches!(
        value,
        Value::Bool(_)
            | Value::Text(_)
            | Value::Bytes(_)
            | Value::Uuid(_)
            | Value::Inet(_)
            | Value::Date(_)
            | Value::Time(_)
            | Value::LocalTime(_)
            | Value::DateTime(..)
            | Value::LocalDateTime(..)
            | Value::ZonedDateTime(..)
            | Value::Duration(..)
    );
    is_plain.then(|| Some(discriminant(value)))
}

/// Rows that others are joined to.
struct Table<'r> {
    /// Each that may be joined at all, and what by.
    rows: Vec<(Keys, &'r Row)>,
    /// The kinds of what all are joined by, where they are the same.
    kinds: Option<Vec<Kind>>,
    /// The places among `alike` of those with the same values, then.
    places: HashMap<Vec<GroupKey>, usize>,
    /// Rows that go together, as they have the same values. There are none in the
    /// place 0.
    alike: BTreeMap<usize, Vec<&'r Row>>,
    /// What becomes of a row and another that do not compare.
    misfit: Misfit,
}

impl<'r> Table<'r> {
    /// That of `found`, as `beside` joins them.
    fn of(beside: &Beside, found: &'r [Row]) -> Self {
        let rows = found.iter().filter_map(|row| {
            let values = beside
                .on
                .iter()
                .map(|[_, there]| row.held(*there).value().into_owned());
            Some((Keys::of(values.collect())?, row))
        });
        let rows: Vec<_> = rows.collect();
        let kinds = rows.first().and_then(|(keys, _)| keys.kinds.clone());
        let kinds = kinds.filter(|kinds| {
            let mut all = rows.iter();
            all.all(|(keys, _)| keys.kinds.as_ref() == Some(kinds))
        });
        let mut places = HashMap::new();
        let mut alike: BTreeMap<_, Vec<_>> = BTreeMap::new();
        if kinds.is_some() {
            for (keys, row) in &rows {
                let next = places.len().saturating_add(1);
                let place = *places.entry(keys.group()).or_insert(next);
                alike.entry(place).or_default().push(*row);
            }
        }
        Self {
            rows,
            kinds,
            places,
            alike,
            misfit: beside.misfit,
        }
    }

    /// The place among `alike` of the rows with the values of `keys`, adding how many
    /// were looked at one by one to `seen`.
    fn place(&mut self, keys: &Keys, seen: &mut usize) -> Result<usize, Fault> {
        if self.kinds.is_some() && self.kinds == keys.kinds {
            return Ok(self.places.get(&keys.group()).copied().unwrap_or(0));
        }
        *seen = seen.saturating_add(self.rows.len());
        let mut matching = Vec::new();
        for (other, row) in &self.rows {
            if keys.are(other, self.misfit)? {
                matching.push(*row);
            }
        }
        let place = self.alike.len().saturating_add(1);
        let _none = self.alike.insert(place, matching);
        Ok(place)
    }
}

/// Rows, and what each is joined to.
pub(in crate::run) struct Joined<'r> {
    /// Each row, and the place of those that it is joined to.
    rows: Vec<(Row, usize)>,
    /// Rows that others are joined to together, by their places; none where nothing is.
    alike: BTreeMap<usize, Vec<&'r Row>>,
}

impl<'r> Joined<'r> {
    /// Each of `rows` with those of `found` that `beside` joins it to.
    pub(in crate::run) fn of<E>(
        beside: &Beside,
        rows: Vec<Row>,
        found: &'r [Row],
    ) -> Result<Self, Broken<E>> {
        let mut table = Table::of(beside, found);
        let mut seen = 0;
        let mut placed = Vec::with_capacity(rows.len());
        for row in rows {
            let values = beside
                .on
                .iter()
                .map(|[here, _]| row.held(*here).value().into_owned());
            let place = match Keys::of(values.collect()) {
                Some(keys) => table.place(&keys, &mut seen)?,
                None => 0,
            };
            if !is_within_bounds(seen) {
                return Err(Broken::TooMany);
            }
            placed.push((row, place));
        }
        Ok(Self {
            rows: placed,
            alike: table.alike,
        })
    }

    /// The places of what any row is joined to, and the rows there.
    pub(in crate::run) fn others(&self) -> BTreeMap<usize, Vec<Row>> {
        let places: BTreeSet<_> = self.rows.iter().map(|(_, place)| *place).collect();
        let others = places.into_iter().map(|place| {
            let rows = self.alike.get(&place).into_iter().flatten();
            (place, rows.copied().cloned().collect())
        });
        others.collect()
    }

    /// The rows, joined to what is in the same places of `others` instead.
    pub(in crate::run) fn to(self, others: &BTreeMap<usize, Vec<Row>>) -> Joined<'_> {
        let alike = others.iter();
        let alike = alike
            .map(|(place, rows)| (*place, rows.iter().collect()))
            .collect();
        Joined {
            rows: self.rows,
            alike,
        }
    }

    /// A row of each and all that it is joined to, as `beside` says.
    pub(in crate::run) fn all(
        self,
        mut out: Gathered<Row>,
        beside: &Beside,
    ) -> Result<Vec<Row>, Excess> {
        for (row, place) in self.rows {
            let others = self.alike.get(&place).map_or(&[][..], Vec::as_slice);
            out.add(each(row, others, &beside.fills, beside.unmatched))?;
        }
        Ok(out.done())
    }
}

#[cfg(test)]
mod tests {
    use std::convert::Infallible;

    use leaph_gql::Value;

    use super::Joined;
    use crate::plan::{Around, Beside, Misfit, Slot, Unmatched};
    use crate::row::Row;
    use crate::run::facts::gathered::Gathered;
    use oleaph_shares::Room;

    /// How many of rows that hold `found` a row with each of `values` is joined to;
    /// `None` where they cannot be compared.
    fn joined(values: &[Value], found: &[Value]) -> Vec<Option<usize>> {
        let beside = Beside {
            around: Around::Nothing,
            steps: Vec::new(),
            fills: Vec::new(),
            on: vec![[Slot::FIRST; 2]],
            misfit: Misfit::Refused,
            then: Vec::new(),
            unmatched: Unmatched::Dropped,
        };
        let rows = |of: &[Value]| -> Vec<_> {
            let of = of.iter().cloned();
            of.map(|value| Row::default().with([(Slot::FIRST, value)]))
                .collect()
        };
        let found = rows(found);
        let each = rows(values).into_iter().map(|row| {
            let joined = Joined::of::<Infallible>(&beside, vec![row], &found).ok()?;
            Some(
                joined
                    .all(Gathered::of(Room::default().keep()), &beside)
                    .unwrap()
                    .len(),
            )
        });
        each.collect()
    }

    fn text(text: &str) -> Value {
        Value::Text(text.into())
    }

    #[test]
    fn values_of_one_kind_are_joined_as_they_are_equal() {
        let texts = [text("a"), text("b"), text("a"), Value::Null];
        let values = [text("a"), text("b"), text("c"), Value::Null];
        let counts = [Some(2), Some(1), Some(0), Some(0)];
        assert_eq!(joined(&values, &texts), counts);
        // All numbers are of one kind.
        let numbers = [Value::Int64(1), Value::Float64(1.0), Value::Int64(2)];
        let others = [Value::Int32(1), Value::Float64(2.0)];
        assert_eq!(joined(&others, &numbers), [Some(2), Some(1)]);
    }

    #[test]
    fn values_are_joined_as_an_equals_sign_compares_them() {
        // A list is equal to one of numbers that are.
        let list = |of: Value| Value::List(vec![of]);
        let lists = [1, 2, 1].map(|of| list(Value::Int64(of)));
        let values = [list(Value::Float64(1.0)), list(Value::Int64(3))];
        assert_eq!(joined(&values, &lists), [Some(2), Some(0)]);
        // What cannot be compared is refused, unless there is nothing to compare it to.
        let mixed = [text("a"), Value::Int64(1)];
        assert_eq!(joined(&mixed, &mixed), [None, None]);
        assert_eq!(joined(&[Value::Int64(1)], &[text("a")]), [None]);
        assert_eq!(joined(&[Value::Int64(1)], &[Value::Null]), [Some(0)]);
        let nan = [Value::Float64(f64::NAN)];
        assert_eq!(joined(&nan, &nan), [None]);
    }
}
