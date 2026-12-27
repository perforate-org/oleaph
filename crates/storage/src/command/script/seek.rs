//! Searches a call makes of the keys it declares, in the index that the node
//! it runs on keeps of the shard.
//!
//! Such an index is each node's own: it follows the shard a moment behind,
//! and two nodes' may differ. So a call searches only where one node runs it,
//! for its caller alone, and it only reads: what a call comes to as the shard
//! applies it never depends on an index.

use std::fmt;
use std::sync::Arc;

use crate::span::Span;

/// The most hits a search asks one shard for.
pub const MOST_HITS: u16 = 100;

/// A search among the keys of a span alone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Seek {
    query: String,
    span: Span,
    most: u16,
}

impl Seek {
    /// The `most` passages, at most [`MOST_HITS`], that best match `query` of
    /// the values at the keys of `span`.
    #[must_use]
    pub fn new(query: impl Into<String>, span: Span, most: u16) -> Self {
        Self {
            query: query.into(),
            span,
            most: most.min(MOST_HITS),
        }
    }

    /// What it searches for.
    #[must_use]
    pub fn query(&self) -> &str {
        &self.query
    }

    /// The keys it searches the values of.
    #[must_use]
    pub const fn span(&self) -> &Span {
        &self.span
    }

    /// How many hits it asks for, at most.
    #[must_use]
    pub const fn most(&self) -> u16 {
        self.most
    }
}

/// An index a node keeps of a shard.
pub trait Seeking: fmt::Debug + Send + Sync {
    /// What `seek` finds, best first: what other keys hold changes neither
    /// the hits nor their order nor their scores. `None` when there is no
    /// index to search.
    fn seek(&self, seek: &Seek) -> Option<Vec<Hit>>;
}

/// The index a node keeps of the shard a call runs on, or none.
#[derive(Debug, Clone, Default)]
pub struct Searched(Option<Arc<dyn Seeking>>);

impl Searched {
    /// No index.
    pub const NONE: Self = Self(None);

    /// What `seek` finds, as [`Seeking::seek`] says.
    #[must_use]
    pub fn seek(&self, seek: &Seek) -> Option<Vec<Hit>> {
        self.0.as_ref()?.seek(seek)
    }
}

impl<S: Seeking + 'static> From<Arc<S>> for Searched {
    fn from(index: Arc<S>) -> Self {
        Self(Some(index))
    }
}

/// A passage a search found: of which document, which of its passages, the
/// passage's text and how well it matched.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hit {
    key: Vec<u8>,
    passage: u16,
    text: String,
    score: u64,
}

impl Hit {
    /// Passage number `passage` of the value at `key`, which reads `text`
    /// and scored `score`.
    #[must_use]
    pub const fn new(key: Vec<u8>, passage: u16, text: String, score: u64) -> Self {
        Self {
            key,
            passage,
            text,
            score,
        }
    }

    /// The key of the document it is a passage of.
    #[must_use]
    pub fn key(&self) -> &[u8] {
        &self.key
    }

    /// Which of the document's passages it is, from 0.
    #[must_use]
    pub const fn passage(&self) -> u16 {
        self.passage
    }

    /// Its text.
    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    /// How well it matched: the higher, the better. Scores of one search
    /// compare across shards, as every index fuses its rankings alike, and
    /// every judge scores how likely a passage answers alike.
    #[must_use]
    pub const fn score(&self) -> u64 {
        self.score
    }
}
