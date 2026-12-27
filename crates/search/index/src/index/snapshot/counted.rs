//! How many documents have each value of a field.

use std::cmp::Reverse;
use std::collections::BinaryHeap;

use leaph_gql::Value;
use serde_json::Value as Json;

use crate::facts::Field;
use crate::index::IndexError;
use crate::index::part::{Walk, is_in};

/// How many documents have a value, and its term: the commonest is the
/// greatest, and of those as common the one whose term comes first.
type Common = (u64, Reverse<Vec<u8>>);

/// The values of a field that some documents have.
#[derive(Debug, Default)]
pub(super) struct Counted {
    /// The commonest, the least common of them on top.
    commonest: BinaryHeap<Reverse<Common>>,
    distinct: u64,
    /// The terms of the least and the greatest number.
    ends: Option<(Vec<u8>, Vec<u8>)>,
}

impl Counted {
    /// Of `terms`, those of `field` that the documents have, the `most`
    /// commonest.
    pub(super) fn of(
        mut terms: Walk<'_>,
        (field, most): (&Field, usize),
    ) -> Result<Self, IndexError> {
        let numbers = field.comparable(&Value::Int64(0)).unwrap_or_default();
        let mut counted = Self::default();
        while let Some(shared) = terms.advance()? {
            let (term, places) = (shared.term(), shared.places());
            counted.distinct = counted.distinct.saturating_add(1);
            if is_in(&numbers, term) {
                let ends = counted
                    .ends
                    .get_or_insert_with(|| (term.to_vec(), Vec::new()));
                term.clone_into(&mut ends.1);
            }
            counted.count(term, u64::try_from(places.len()).unwrap_or(u64::MAX), most);
        }
        Ok(counted)
    }

    /// Counts `term`, which comes after every one before, as one that `has`
    /// documents have, if it is among the `most` commonest.
    fn count(&mut self, term: &[u8], has: u64, most: usize) {
        if self.commonest.len() >= most {
            let least = self.commonest.peek();
            if least.is_none_or(|Reverse((least, _))| *least >= has) {
                return;
            }
            let _rarest = self.commonest.pop();
        }
        self.commonest.push(Reverse((has, Reverse(term.to_vec()))));
    }

    /// How many values there are.
    pub(super) const fn distinct(&self) -> u64 {
        self.distinct
    }

    /// The least and the greatest number of `field`.
    pub(super) fn numbers(&self, field: &Field) -> Option<(Json, Json)> {
        let (least, greatest) = self.ends.as_ref()?;
        Some((field.read(least)?, field.read(greatest)?))
    }

    /// The commonest values of `field` with how many have each, the commonest
    /// first.
    pub(super) fn into_values(self, field: &Field) -> Vec<(Json, u64)> {
        let commonest = self.commonest.into_sorted_vec().into_iter();
        commonest
            .filter_map(|Reverse((has, Reverse(term)))| Some((field.read(&term)?, has)))
            .collect()
    }
}
