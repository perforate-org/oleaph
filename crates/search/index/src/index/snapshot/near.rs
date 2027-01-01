//! Which documents of a snapshot lie nearest a vector.

use std::collections::BTreeSet;

use super::fits::Counting;
use super::{PICKED, Snapshot};
use crate::index::error::IndexError;
use crate::index::part::measure::Measure;

/// How many the codes pick for at least. The one that is nearest was among the
/// first four in only 93 of 100 searches of 50 000 SIFT descriptors for how far
/// apart they are, and in all of them among the first 64.
const LEAST: usize = 16;

/// See [`Glimpse::near`](super::glimpse::Glimpse::near).
pub(in crate::index) fn near(
    snapshot: &Snapshot,
    (vector, measure): (&[f32], Measure),
    most: usize,
    counted: Counting<'_>,
) -> Result<Vec<(Vec<u8>, f64)>, IndexError> {
    let within = counted.within(snapshot)?;
    if !snapshot.parts.iter().all(|held| held.takes(vector)) {
        return Err(IndexError::Unlike);
    }
    let mut wanted = most.max(LEAST);
    loop {
        let picked = snapshot.picked((vector, measure), &within, wanted)?;
        let is_all = picked.len() < wanted.saturating_mul(PICKED);
        let mut nearest = snapshot.nearest(&picked, (vector, measure), usize::MAX)?;
        // In the same order wherever each of them is.
        nearest
            .sort_by(|(one, near), (other, far)| far.total_cmp(near).then_with(|| one.cmp(other)));
        let mut seen = BTreeSet::new();
        nearest.retain(|(spot, _)| seen.insert(spot.key.clone()));
        // Many passages may be of few documents.
        if is_all || nearest.len() >= most {
            nearest.truncate(most);
            let nearest = nearest.into_iter();
            return Ok(nearest.map(|(spot, near)| (spot.key, near)).collect());
        }
        wanted = wanted.saturating_mul(2);
    }
}
