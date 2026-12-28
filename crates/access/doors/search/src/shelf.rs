//! What the entry point serves from: the indexes and their documents.

use std::future::Future;

use oleaph_index::{Facet, Query, Words};
use serde::Serialize;
use serde_json::{Map, Value};

use crate::document::{Document, Id};
use crate::grant::Grant;
use crate::key::KeyId;
use crate::name::IndexName;

/// The indexes a server answers from.
pub trait Shelf: Send + Sync + 'static {
    /// The indexes there are, by name.
    fn names(&self) -> impl Future<Output = Result<Vec<IndexName>, Unserved>> + Send;

    /// Puts `documents` into `index`, made if there is none, all or none:
    /// each in place of the one of its id, and of two with one id the last.
    fn put(
        &self,
        index: &IndexName,
        documents: Vec<Document>,
    ) -> impl Future<Output = Result<Kept, Unserved>> + Send;

    /// The document of `index` called `id`, if there is one.
    fn get(
        &self,
        index: &IndexName,
        id: &Id,
    ) -> impl Future<Output = Result<Option<Document>, Unserved>> + Send;

    /// Removes those of the documents called `ids` that `index` has.
    fn remove(
        &self,
        index: &IndexName,
        ids: Vec<Id>,
    ) -> impl Future<Output = Result<Kept, Unserved>> + Send;

    /// Removes `index` with all its documents.
    fn drop_index(&self, index: &IndexName) -> impl Future<Output = Result<(), Unserved>> + Send;

    /// The indexes whose documents come from elsewhere.
    fn sources(&self) -> impl Future<Output = Result<Vec<Sourced>, Unserved>> + Send;

    /// The documents of `index` that `query` asks for.
    fn search(
        &self,
        index: &IndexName,
        query: Query,
    ) -> impl Future<Output = Result<Found, Unserved>> + Send;

    /// The grants of the keys that were made.
    fn grants(&self) -> impl Future<Output = Result<Vec<Grant>, Unserved>> + Send;

    /// Keeps the grant of a new key.
    fn keep(&self, grant: &Grant) -> impl Future<Output = Result<(), Unserved>> + Send;

    /// Removes the grant of the key `id`, if there is one.
    fn forget(&self, id: &KeyId) -> impl Future<Output = Result<(), Unserved>> + Send;
}

/// An index whose documents come from elsewhere.
#[derive(Debug, Clone, Serialize)]
pub struct Sourced {
    index: String,
    #[serde(flatten)]
    told: Map<String, Value>,
}

impl Sourced {
    /// `index`, of whose source `told` is told.
    #[must_use]
    pub fn new(index: &IndexName, told: Map<String, Value>) -> Self {
        Self {
            index: index.to_string(),
            told,
        }
    }
}

/// How far a change to an index came.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[expect(clippy::exhaustive_enums, reason = "each has a status of its own")]
pub enum Kept {
    /// It is stored, and searches show it.
    Searchable,
    /// It is stored, and searches will show it.
    Stored,
}

/// What a search found.
#[derive(Debug, Clone)]
pub struct Found {
    hits: Vec<Hit>,
    total: u64,
    facets: Vec<Facet>,
    words: Words,
}

impl Found {
    /// `hits`, in order, of `total` documents there are to find, whose
    /// values are counted in `facets`; it looked for `words`.
    #[must_use]
    pub fn new(hits: Vec<Hit>, (total, facets): (u64, Vec<Facet>), words: Words) -> Self {
        Self {
            hits,
            total,
            facets,
            words,
        }
    }

    pub(crate) fn hits(&self) -> &[Hit] {
        &self.hits
    }

    pub(crate) const fn total(&self) -> u64 {
        self.total
    }

    pub(crate) fn facets(&self) -> &[Facet] {
        &self.facets
    }

    pub(crate) const fn words(&self) -> &Words {
        &self.words
    }
}

/// A document that a search found.
#[derive(Debug, Clone)]
pub struct Hit {
    document: Document,
    text: String,
    score: Option<f64>,
}

impl Hit {
    /// `document`, whose passage `text` matched best and scored `score`, if
    /// how well it matches is what it was ranked by.
    #[must_use]
    pub const fn new(document: Document, text: String, score: Option<f64>) -> Self {
        Self {
            document,
            text,
            score,
        }
    }

    pub(crate) const fn document(&self) -> &Document {
        &self.document
    }

    pub(crate) fn text(&self) -> &str {
        &self.text
    }

    pub(crate) const fn score(&self) -> Option<f64> {
        self.score
    }
}

/// Why a request has no answer.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Unserved {
    /// There is no index of this name.
    #[error("there is no index {0}")]
    NoIndex(IndexName),
    /// The documents of this index come from elsewhere, and are changed
    /// there.
    #[error("the documents of {0} come from its source, and are changed there")]
    Sourced(IndexName),
    /// The database cannot answer now, and nothing changed.
    #[error("the database does not answer now; try again")]
    Unavailable,
    /// The database did not say what became of a change.
    #[error("the change may or may not have been made; it is safe to send it again")]
    Uncertain,
    /// The database failed.
    #[error("the database failed: {0}")]
    Failed(String),
}
