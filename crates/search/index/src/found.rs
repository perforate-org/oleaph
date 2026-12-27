//! What a search found.

use serde_json::Value as Json;

use crate::words::Words;

/// A passage that matched a search.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hit {
    key: Vec<u8>,
    passage: u16,
    text: String,
    score: u32,
}

impl Hit {
    pub(crate) fn new(key: Vec<u8>, (passage, text): (u16, String), score: u32) -> Self {
        Self {
            key,
            passage,
            text,
            score,
        }
    }

    /// The key of the document the passage is in.
    #[must_use]
    pub fn key(&self) -> &[u8] {
        &self.key
    }

    /// The passage's number within its document, from 0.
    #[must_use]
    pub const fn passage(&self) -> u16 {
        self.passage
    }

    /// The passage's text.
    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    /// The fused score, or the reranked one: higher ranks first. Scores
    /// compare only within one search.
    #[must_use]
    pub const fn score(&self) -> u32 {
        self.score
    }
}

/// The hit as a client or an app hears of it.
impl From<&Hit> for oleaph_storage::Hit {
    fn from(hit: &Hit) -> Self {
        Self::new(
            hit.key.clone(),
            hit.passage,
            hit.text.clone(),
            hit.score.into(),
        )
    }
}

/// What a search for documents ([`Query`](crate::Query)) found.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Found {
    hits: Vec<Hit>,
    total: u64,
    facets: Vec<Facet>,
    words: Words,
}

impl Found {
    pub(crate) fn new(hits: Vec<Hit>, (total, facets): (u64, Vec<Facet>), words: Words) -> Self {
        Self {
            hits,
            total,
            facets,
            words,
        }
    }

    /// The documents it asked for, in order, each by its passage that matched
    /// best.
    #[must_use]
    pub fn hits(&self) -> &[Hit] {
        &self.hits
    }

    /// How many documents there are to find: those that have the words asked
    /// for, or as good as all of them, and those found so far by meaning.
    #[must_use]
    pub const fn total(&self) -> u64 {
        self.total
    }

    /// The counts of each field asked for, in the order asked.
    #[must_use]
    pub fn facets(&self) -> &[Facet] {
        &self.facets
    }

    /// The words it looked for, if it was to tell them
    /// ([`Query::telling_words`](crate::Query::telling_words)), or none.
    #[must_use]
    pub const fn words(&self) -> &Words {
        &self.words
    }
}

/// How many of the documents to find have each value of a field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Facet {
    field: String,
    values: Vec<(Json, u64)>,
    distinct: u64,
    numbers: Option<(Json, Json)>,
}

impl Facet {
    pub(crate) fn new(
        field: String,
        (values, distinct): (Vec<(Json, u64)>, u64),
        numbers: Option<(Json, Json)>,
    ) -> Self {
        Self {
            field,
            values,
            distinct,
            numbers,
        }
    }

    /// The field.
    #[must_use]
    pub fn field(&self) -> &str {
        &self.field
    }

    /// The commonest values, each with how many of the documents have it, the
    /// commonest first and those as common in order.
    #[must_use]
    pub fn values(&self) -> &[(Json, u64)] {
        &self.values
    }

    /// How many values there are, those not told too.
    #[must_use]
    pub const fn distinct(&self) -> u64 {
        self.distinct
    }

    /// The least and the greatest number among the values, if any is one.
    #[must_use]
    pub const fn numbers(&self) -> Option<&(Json, Json)> {
        self.numbers.as_ref()
    }
}
