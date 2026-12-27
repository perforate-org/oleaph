//! Holding rows against the conditions of their tables.

use leaph_gql::Value;

use crate::catalog::table::rules::{Breach, Doubt, Why};
use crate::plan::lower;
use crate::row::Row;
use crate::run::eval::Sight;
use crate::run::fault::Fault;

/// Nothing, unless a row does not meet the condition that is `doubted` of it.
pub(super) fn meet<'d>(
    sight: &Sight<'_>,
    doubted: impl IntoIterator<Item = Doubt<'d>>,
) -> Result<(), Fault> {
    for ((rows, place), clause, record) in doubted {
        let (says, reads) = lower::clause(clause).map_err(|_| Fault::NotKept)?;
        let values = reads.into_iter().map(|(property, slot)| {
            let value = record.get(property);
            let value = value.map_or(Ok(Value::Null), Value::from_binary_bytes);
            Ok::<_, Fault>((slot, value?))
        });
        let row = Row::of(values.collect::<Result<Vec<_>, _>>()?);
        if sight.holds(&says, &row)? == Some(false) {
            return Err(Breach::new(rows, Why::Unmet(place)).into());
        }
    }
    Ok(())
}
