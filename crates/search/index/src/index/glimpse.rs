//! An index as it is, or would be, at one time.

use std::sync::Arc;

use super::error::IndexError;
use super::snapshot::Snapshot;
use super::snapshot::fits::{Among, Counting, fits};
use super::snapshot::near::near;

/// An index as it was when it was looked at: nothing that is done to it later
/// shows here.
///
/// What it tells is of the documents alone. Two indexes of the same ones tell
/// the same, bit for bit, whatever each held before and however their parts
/// merged.
#[derive(Debug, Clone)]
pub struct Glimpse(Arc<Snapshot>);

impl Glimpse {
    pub(super) const fn of(snapshot: Arc<Snapshot>) -> Self {
        Self(snapshot)
    }

    /// How well each document `among` goes with `words`, the best first, by the
    /// score that BM25 has for it among all: greater than zero for those that
    /// have any of the words, and the others are left out.
    ///
    /// The words stand for themselves and their other forms: unlike
    /// [`Index::search`](super::Index::search), this takes none for mistyped or
    /// not all typed yet.
    ///
    /// It is as if there were no documents but those `counted`: no other is told
    /// of, or has to do with a score.
    ///
    /// # Errors
    ///
    /// A lexical segment reads back damaged.
    pub fn fits(
        &self,
        words: &str,
        among: Among<'_>,
        counted: Counting<'_>,
    ) -> Result<Vec<(Vec<u8>, f64)>, IndexError> {
        fits(&self.0, words, among, counted)
    }

    /// The `most` documents nearest `vector`, the nearest first, each by the
    /// nearest of its passages and with the dot product of the two: their cosine,
    /// where both are as long as 1, as what a model makes is. A passage that is
    /// not [embedded](super::Index::embed) yet is none.
    ///
    /// It is as if there were no documents but those `counted`.
    ///
    /// # Errors
    ///
    /// A part of the index reads back damaged, or [`IndexError::Unlike`].
    pub fn near(
        &self,
        vector: &[f32],
        most: usize,
        counted: Counting<'_>,
    ) -> Result<Vec<(Vec<u8>, f64)>, IndexError> {
        near(&self.0, vector, most, counted)
    }
}
