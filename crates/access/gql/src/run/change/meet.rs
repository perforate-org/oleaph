//! Holding rows against the conditions of their tables.

use leaph_gql::Value;

use crate::catalog::index::part::Reckons as _;
use crate::catalog::table::rules::{Breach, Doubt, Why};
use crate::run::change::reckon::Reckoner;
use crate::run::fault::Fault;

/// Nothing, unless a row does not meet the condition that is `doubted` of it.
pub(super) fn meet<'d>(
    reckoner: &Reckoner,
    doubted: impl IntoIterator<Item = Doubt<'d>>,
) -> Result<(), Fault> {
    for ((rows, place), clause, record) in doubted {
        if reckoner.value(clause, record)? == Value::Bool(false) {
            return Err(Breach::new(rows, Why::Unmet(place))
                .of(record.clone())
                .into());
        }
    }
    Ok(())
}
