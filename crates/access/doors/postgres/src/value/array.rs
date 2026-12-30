//! Arrays, which have any number of dimensions and lie as one row of entries.

use std::num::NonZeroUsize;

use oleaph_gql::Value;

use crate::refusal::{Refusal, State};

/// The most dimensions that an array has.
const MOST: usize = 6;

/// An array as `PostgreSQL` has it: lists within each other, those beside each
/// other as long.
#[derive(Debug, PartialEq)]
pub(super) struct Array<'value> {
    /// How long each dimension is, the outermost first; none of an array that
    /// has no entries.
    lengths: Vec<usize>,
    entries: Vec<&'value Value>,
}

impl<'value> Array<'value> {
    /// The one that a list of `parts` is.
    ///
    /// # Errors
    ///
    /// When lists beside each other are not as long, or one is beside an entry.
    pub(super) fn of(parts: &'value [Value]) -> Result<Self, Refusal> {
        let mut lengths = vec![parts.len()];
        let mut entries: Vec<&Value> = parts.iter().collect();
        while let Some(Value::List(first)) = entries.first() {
            let within = entries.iter().map(|part| beside(first, part));
            let within: Option<Vec<_>> = within.collect();
            let within = within.ok_or_else(uneven)?;
            lengths.push(first.len());
            entries = within.into_iter().flatten().collect();
        }
        if entries.iter().any(|entry| matches!(entry, Value::List(_))) {
            return Err(uneven());
        }
        if entries.is_empty() {
            lengths.clear();
        }
        Ok(Self { lengths, entries })
    }

    pub(super) fn lengths(&self) -> &[usize] {
        &self.lengths
    }

    pub(super) fn entries(&self) -> &[&'value Value] {
        &self.entries
    }
}

/// `part` as a list, if it is one as long as `first`.
fn beside<'value>(first: &[Value], part: &'value Value) -> Option<&'value Vec<Value>> {
    let Value::List(part) = part else {
        return None;
    };
    (part.len() == first.len()).then_some(part)
}

/// The lists within each other that `entries` are where the dimensions are as
/// long as `lengths` say, the outermost first.
pub(super) fn within(lengths: &[usize], entries: Vec<Value>) -> Option<Value> {
    if lengths.len() > MOST {
        return None;
    }
    let mut inner = lengths.iter().skip(1).rev();
    let parts = inner.try_fold(entries, |entries, length| {
        // What has no entries has no dimensions either.
        let parts = entries.chunks(NonZeroUsize::new(*length)?.get());
        Some(parts.map(|part| Value::List(part.to_vec())).collect())
    });
    parts.map(Value::List)
}

fn uneven() -> Refusal {
    let said = "multidimensional arrays must have array expressions with matching dimensions";
    Refusal::new(State::Uneven, said)
}
