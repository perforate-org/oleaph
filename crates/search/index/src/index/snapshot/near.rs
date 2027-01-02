//! Which documents of a snapshot lie nearest a vector.

use std::collections::BTreeSet;
use std::iter::successors;

use super::fits::Counting;
use super::{PICKED, Scored, Snapshot, Spot, Within};
use crate::index::error::IndexError;
use crate::index::part::measure::Measure;

/// How many the codes pick for at least. The one that is nearest was among the
/// first four in only 93 of 100 searches of 50 000 SIFT descriptors for how far
/// apart they are, and in all of them among the first 64.
const LEAST: usize = 16;

/// See [`crate::Glimpse::near`].
pub(in crate::index) fn near(
    snapshot: &Snapshot,
    sought: (&[f32], Measure),
    most: usize,
    counted: Counting<'_>,
) -> Result<Vec<(Vec<u8>, f64)>, IndexError> {
    let within = counted.within(snapshot)?;
    if !snapshot.parts.iter().all(|held| held.takes(sought.0)) {
        return Err(IndexError::Unlike);
    }
    // No index has as many passages as the last of these picks, so one of them
    // settles it.
    let nearest = successors(Some(most.max(LEAST)), |wanted| wanted.checked_mul(2))
        .find_map(|wanted| among(snapshot, sought, (most, wanted), &within).transpose())
        .unwrap_or_else(|| Ok(Vec::new()))?
        .into_iter();
    Ok(nearest.map(|(spot, near)| (spot.key, near)).collect())
}

/// The `most` nearest of what the codes pick for `wanted`. `None` if they are
/// of fewer documents, and there is more to pick.
fn among(
    snapshot: &Snapshot,
    sought: (&[f32], Measure),
    (most, wanted): (usize, usize),
    within: &Within,
) -> Result<Option<Vec<Scored<Spot>>>, IndexError> {
    let picked = snapshot.picked(sought, within, wanted)?;
    let is_all = picked.len() < wanted.saturating_mul(PICKED);
    let mut nearest = snapshot.nearest(&picked, sought, usize::MAX)?;
    // In the same order wherever each of them is.
    nearest.sort_by(|(one, near), (other, far)| far.total_cmp(near).then_with(|| one.cmp(other)));
    let mut seen = BTreeSet::new();
    nearest.retain(|(spot, _)| seen.insert(spot.key.clone()));
    // Many passages may be of few documents.
    Ok((is_all || nearest.len() >= most).then(|| {
        nearest.truncate(most);
        nearest
    }))
}
