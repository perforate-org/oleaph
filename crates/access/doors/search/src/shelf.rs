//! What the entry point serves from: the indexes and their documents.

use std::future::Future;

use crate::document::{Document, Id};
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

    /// The documents of `index` that best match `search`, best first.
    fn search(
        &self,
        index: &IndexName,
        search: Search,
    ) -> impl Future<Output = Result<Vec<Hit>, Unserved>> + Send;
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

/// What a search asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Search {
    query: String,
    limit: u16,
}

impl Search {
    /// How many documents a search answers with, at most, unless it says.
    pub const DEFAULT_LIMIT: u16 = 20;
    /// The most documents a search may ask for.
    pub const MOST: u16 = 100;

    /// The documents that best match `query`, at most `limit` of them, or
    /// [`Search::MOST`] if that is fewer.
    #[must_use]
    pub fn new(query: impl Into<String>, limit: u16) -> Self {
        Self {
            query: query.into(),
            limit: limit.min(Self::MOST),
        }
    }

    /// The words it searches for.
    #[must_use]
    pub fn query(&self) -> &str {
        &self.query
    }

    /// How many documents it asks for, at most.
    #[must_use]
    pub const fn limit(&self) -> u16 {
        self.limit
    }
}

/// A document that a search found.
#[derive(Debug, Clone)]
pub struct Hit {
    document: Document,
    text: String,
    score: f64,
}

impl Hit {
    /// `document`, whose passage `text` matched best and scored `score`.
    #[must_use]
    pub const fn new(document: Document, text: String, score: f64) -> Self {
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

    pub(crate) const fn score(&self) -> f64 {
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
