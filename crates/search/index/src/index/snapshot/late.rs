//! How well the documents of a snapshot answer a query by late interaction.

use std::collections::BTreeSet;

use super::Snapshot;
use super::fits::Counting;
use crate::index::dense::{Encoder, Probe};
use crate::index::error::IndexError;

/// See [`crate::index::Glimpse::late`].
pub(in crate::index) fn late(
    snapshot: &Snapshot,
    (encoder, probe): (&Encoder, &Probe),
    documents: &BTreeSet<&[u8]>,
    counted: Counting<'_>,
) -> Result<Vec<(Vec<u8>, f64)>, IndexError> {
    let mut answers = Vec::with_capacity(documents.len());
    let within = counted.within(snapshot)?;
    for (held, among) in snapshot.each(&within) {
        for (key, passages) in held.passages_at(documents, among)? {
            let mut best = None;
            for passage in passages {
                let record = held.passage(passage).record()?;
                let score = encoder.rerank(probe, record.late())?.map(f64::from);
                best = match (best, score) {
                    (Some(best), Some(score)) => Some(f64::max(best, score)),
                    (one, None) | (None, one) => one,
                };
            }
            answers.extend(best.map(|best| (key.to_vec(), best)));
        }
    }
    // In the same order wherever each of them is.
    answers.sort_by(|(one, near), (other, far)| far.total_cmp(near).then_with(|| one.cmp(other)));
    Ok(answers)
}
