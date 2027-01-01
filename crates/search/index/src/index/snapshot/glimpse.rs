//! An index as it is, or would be, at one time.

use std::collections::BTreeSet;
use std::sync::Arc;

use super::Snapshot;
use super::fits::{Among, Counting, fits};
use super::late::late;
use super::near::near;
use crate::index::dense::{Encoder, Probe};
use crate::index::error::IndexError;
use crate::index::part::measure::Measure;

/// An index as it was when it was looked at: nothing that is done to it later
/// shows here.
///
/// What it tells is of the documents alone. Two indexes of the same ones tell
/// the same, bit for bit, whatever each held before and however their parts
/// merged.
#[derive(Debug, Clone)]
pub struct Glimpse(Arc<Snapshot>);

impl Glimpse {
    pub(in crate::index) const fn of(snapshot: Arc<Snapshot>) -> Self {
        Self(snapshot)
    }

    /// How well each document `among` goes with `words`, the best first, by the
    /// score that BM25 has for it among all: greater than zero for those that
    /// have any of the words, and the others are left out.
    ///
    /// The words stand for themselves and their other forms: unlike
    /// [`Index::search`](crate::Index::search), this takes none for mistyped or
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

    /// The `most` documents nearest `vector` by `measure`, the nearest first, each by
    /// the nearest of its passages and with how near that is. What a model makes is
    /// as long as 1. A passage that is not [embedded](crate::Index::embed) yet is
    /// none.
    ///
    /// It is as if there were no documents but those `counted`.
    ///
    /// # Errors
    ///
    /// A part of the index reads back damaged, or [`IndexError::Unlike`].
    pub fn near(
        &self,
        (vector, measure): (&[f32], Measure),
        most: usize,
        counted: Counting<'_>,
    ) -> Result<Vec<(Vec<u8>, f64)>, IndexError> {
        near(&self.0, (vector, measure), most, counted)
    }

    /// How well each of `documents` answers the query that `encoder` made `probe`
    /// of, the best first, by late interaction: the sum over the words of the query
    /// of the best match of each in a passage, of the passage that does best. One
    /// that has no vectors for that is left out, as all are where the model makes
    /// none, and as those are that are not `counted`.
    ///
    /// # Errors
    ///
    /// A part of the index reads back damaged, or it is of another model.
    pub fn late(
        &self,
        (encoder, probe): (&Encoder, &Probe),
        documents: &BTreeSet<&[u8]>,
        counted: Counting<'_>,
    ) -> Result<Vec<(Vec<u8>, f64)>, IndexError> {
        late(&self.0, (encoder, probe), documents, counted)
    }
}
