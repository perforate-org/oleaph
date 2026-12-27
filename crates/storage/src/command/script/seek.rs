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

/// Two are the same when they are the one index, not when both would find
/// the same.
impl PartialEq for Searched {
    fn eq(&self, other: &Self) -> bool {
        match (&self.0, &other.0) {
            (Some(one), Some(other)) => Arc::ptr_eq(one, other),
            (None, None) => true,
            (Some(_), None) | (None, Some(_)) => false,
        }
    }
}

impl Eq for Searched {}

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

#[cfg(test)]
pub(crate) mod tests {
    use std::sync::Arc;

    use super::{Hit, MOST_HITS, Searched, Seek, Seeking};
    use crate::span::{End, Span};

    /// An index that finds one passage, which tells what it was asked.
    #[derive(Debug)]
    struct Echo;

    impl Seeking for Echo {
        fn seek(&self, seek: &Seek) -> Option<Vec<Hit>> {
            let key = seek.span().start().to_vec();
            Some(vec![Hit::new(key, seek.most(), seek.query().into(), 7)])
        }
    }

    /// An index that finds one passage: that the start of the span it is
    /// asked for is the key of, the query the text, and the most hits it is
    /// to find the place.
    pub(crate) fn echo() -> Searched {
        Arc::new(Echo).into()
    }

    /// `most` hits for `tea` from the keys that start with `a`.
    pub(crate) fn tea(most: u16) -> Seek {
        let span = Span::new(*b"a", End::past_prefix(b"a")).unwrap();
        Seek::new("tea", span, most)
    }

    #[test]
    fn an_index_is_asked_what_a_call_seeks() {
        let hits = echo().seek(&tea(3)).unwrap();
        let [hit] = hits.as_slice() else {
            panic!("one hit: {hits:?}");
        };
        let told = (hit.key(), hit.passage(), hit.text(), hit.score());
        assert_eq!(told, (b"a".as_slice(), 3, "tea", 7));
        assert_eq!(tea(MOST_HITS + 1).most(), MOST_HITS);
        assert_eq!(Searched::NONE.seek(&tea(3)), None);
    }

    #[test]
    fn only_the_one_index_is_the_same() {
        let one = echo();
        assert_eq!(one, one.clone());
        assert_ne!(one, echo());
        assert_ne!(one, Searched::NONE);
        assert_ne!(Searched::NONE, one);
        assert_eq!(Searched::NONE, Searched::default());
    }
}
