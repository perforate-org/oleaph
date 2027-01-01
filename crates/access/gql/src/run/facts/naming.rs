//! What rows name others by, and what of that is still to be looked at.
//!
//! Rows name others by values alone, as an index has them: 1 and 1.0 are the
//! same.

use std::collections::BTreeMap;
use std::mem;

use leaph_gql::{Value, value_to_index_key_bytes};
use leaph_sql::Heeded;
use oleaph_data::{PropertyId, Record};

use crate::catalog::index::by::By;
use crate::catalog::index::part::Unordered;
use crate::catalog::table::Rows;
use crate::catalog::table::constraint::reference::{Checked, Reference};
use crate::catalog::table::constraint::timing::Timed;

/// Values as they compare: those that are alike have the same.
type Told = Vec<Vec<u8>>;

/// What a row has under some properties, each something.
#[derive(Debug, Clone)]
pub(crate) struct Same {
    told: Told,
    values: Vec<Value>,
}

impl Same {
    /// What `record` has under `by`; `None` where it has nothing under one.
    ///
    /// # Errors
    ///
    /// [`Unordered`] when it is not known what is the same.
    pub(crate) fn of(by: &By, record: &Record) -> Result<Option<Self>, Unordered> {
        let mut same = Self {
            told: Told::new(),
            values: Vec::new(),
        };
        for property in by.properties() {
            let Some(bytes) = record.get(property) else {
                return Ok(None);
            };
            let value = Value::from_binary_bytes(bytes).map_err(|_| Unordered)?;
            let told = value_to_index_key_bytes(&value).map_err(|_| Unordered)?;
            let Some(told) = told else {
                return Ok(None);
            };
            same.told.push(told);
            same.values.push(value);
        }
        Ok(Some(same))
    }

    /// Whether `other` compares as the same.
    pub(crate) fn is_as(&self, other: &Self) -> bool {
        self.told == other.told
    }

    /// What a row keeps of it that has it under `by`.
    ///
    /// # Errors
    ///
    /// [`Unordered`] when a value cannot be kept.
    pub(crate) fn kept(&self, by: &By) -> Result<Record, Unordered> {
        let kept = self.under(by).map(|(property, value)| {
            let value = value.to_binary_bytes();
            value.map(|value| (property, value)).map_err(|_| Unordered)
        });
        Record::of(kept.collect::<Result<Vec<_>, _>>()?).map_err(|_| Unordered)
    }

    /// The values, each with the property of `by` that it is under.
    pub(crate) fn under<'s>(&'s self, by: &'s By) -> impl Iterator<Item = (PropertyId, &'s Value)> {
        by.properties().zip(&self.values)
    }
}

/// Which side of a reference something was changed on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Party {
    /// Rows name something that they did not name before.
    Naming,
    /// What they name is not what it was.
    Named,
}

/// A reference: the rows that have it, and its place among those of their
/// table.
pub(crate) type Through = (Rows, usize);

/// What is to be there by the time that is looked at, or to be named by
/// nothing.
#[derive(Debug, Clone, Default)]
pub(crate) struct Owed(BTreeMap<Through, BTreeMap<Told, (Party, Vec<Value>)>>);

impl Owed {
    /// Has `same` be there for what names it `through` a reference, as
    /// something was changed on this `side`.
    pub(crate) fn owe(&mut self, through: Through, same: Same, side: Party) {
        let owed = self.0.entry(through).or_default();
        let _first = owed.entry(same.told).or_insert((side, same.values));
    }

    /// The same where each reference is `now` in another place, or in none and
    /// nothing is owed for it.
    pub(crate) fn moved(self, now: impl Fn(Through) -> Option<Through>) -> Self {
        let all = self.0.into_iter();
        Self(
            all.filter_map(|(at, owed)| Some((now(at)?, owed)))
                .collect(),
        )
    }

    /// All of it.
    pub(crate) fn all(self) -> impl Iterator<Item = (Through, Party, Same)> {
        self.0.into_iter().flat_map(|(through, all)| {
            let all = all.into_iter();
            all.map(move |(told, (side, values))| (through, side, Same { told, values }))
        })
    }
}

/// What is owed until a transaction is over, and which references wait for that.
#[derive(Debug, Clone, Default)]
pub(crate) struct Waiting {
    owed: Owed,
    /// What is said of all that may wait, if anything is.
    all: Option<Heeded>,
    /// What was said of some since.
    each: BTreeMap<Through, Heeded>,
}

impl Waiting {
    /// Whether what goes `through` that `reference` waits.
    pub(crate) fn is_put_off(&self, through: Through, reference: &Reference) -> bool {
        let said = self.each.get(&through).copied().or(self.all);
        match (reference.checked(), said) {
            (Checked::Each, _) | (Checked::EachUnlessDeferred, None) => false,
            (Checked::Commit, None) => true,
            (_, Some(said)) => said == Heeded::Commit,
        }
    }

    /// As [`Owed::owe`], until it is [due](Self::due).
    pub(crate) fn owe(&mut self, through: Through, same: Same, side: Party) {
        self.owed.owe(through, same, side);
    }

    /// All that is owed, which waits no longer.
    pub(crate) fn due(&mut self) -> Vec<(Through, Party, Same)> {
        mem::take(&mut self.owed).all().collect()
    }

    /// Has `references` wait as `timed` says from here on: what is owed through
    /// those that do not any more.
    pub(crate) fn heed(
        &mut self,
        timed: &Timed,
        references: &[(Through, Reference)],
    ) -> Vec<(Through, Party, Same)> {
        if let Some(when) = timed.of_all() {
            self.all = Some(when);
            self.each.clear();
        } else {
            let meant = references.iter().filter_map(|(through, reference)| {
                Some((*through, timed.of(through.0, reference.name())?))
            });
            self.each.extend(meant);
        }
        let mut due = mem::take(&mut self.owed);
        for (through, reference) in references {
            if self.is_put_off(*through, reference) {
                let owed = due.0.remove_entry(through);
                self.owed.0.extend(owed);
            }
        }
        due.all().collect()
    }

    /// The same where each reference is `now` in another place, or in none.
    pub(crate) fn moved(self, now: impl Fn(Through) -> Option<Through>) -> Self {
        let each = self.each.into_iter();
        Self {
            each: each
                .filter_map(|(at, when)| Some((now(at)?, when)))
                .collect(),
            owed: self.owed.moved(now),
            all: self.all,
        }
    }
}

#[cfg(test)]
mod tests {
    use lara_graph::NodeLabel;
    use leaph_gql::Value;
    use oleaph_data::{PropertyId, Record};

    use super::{Owed, Party, Same};
    use crate::catalog::table::Rows;

    #[test]
    fn what_is_owed_moves_with_its_reference_and_goes_with_it() {
        let property = PropertyId::new(1);
        let five = Value::Int64(5).to_binary_bytes().unwrap();
        let record = Record::of([(property, five)]).unwrap();
        let rows = Rows::Nodes(NodeLabel::new(7));
        let mut owed = Owed::default();
        for place in 0..2 {
            let same = Same::of(&property.into(), &record).unwrap().unwrap();
            owed.owe((rows, place), same, Party::Naming);
        }
        let moved = owed.moved(|(of, place)| (place == 1).then_some((of, 0)));
        let all: Vec<_> = moved.all().map(|(through, ..)| through).collect();
        assert_eq!(all, [(rows, 0)]);
    }
}
