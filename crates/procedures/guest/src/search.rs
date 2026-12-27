//! What a search of a map finds.

use oleaph_data::{Key, Malformed, Map, Value};

use crate::__bindings::oleaph::db::search;
use crate::error::{Error, Refusal};

/// A passage of a value that a search found
/// ([`Query::search`](crate::Query::search)).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hit<K> {
    key: K,
    passage: u16,
    text: String,
    score: u64,
}

impl<K> Hit<K> {
    /// The key of the value.
    #[must_use]
    pub const fn key(&self) -> &K {
        &self.key
    }

    /// The same, to keep.
    #[must_use]
    pub fn into_key(self) -> K {
        self.key
    }

    /// Which of the value's passages it is, from 0.
    #[must_use]
    pub const fn passage(&self) -> u16 {
        self.passage
    }

    /// Its text.
    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    /// How well it matched, the higher the better: of use only beside those
    /// of the same search.
    #[must_use]
    pub const fn score(&self) -> u64 {
        self.score
    }
}

/// The best `limit` passages for `query` of the values of `map` at the keys
/// from `start` up to `end`.
pub(crate) fn find<K: Key, V: Value>(
    map: &Map<K, V>,
    query: &str,
    (start, end): (&[u8], Option<&[u8]>),
    limit: u32,
) -> Result<Vec<Hit<K>>, Error> {
    let hits = search::find(query, start, end, limit).map_err(Refusal::from)?;
    let read = hits.into_iter().map(|hit| {
        Ok::<_, Malformed>(Hit {
            key: map.read_key(&hit.key)?,
            passage: hit.passage,
            text: hit.text,
            score: hit.score,
        })
    });
    Ok(read.collect::<Result<_, _>>()?)
}

impl From<search::Refusal> for Refusal {
    fn from(refusal: search::Refusal) -> Self {
        match refusal {
            search::Refusal::Undeclared => Self::Undeclared,
            search::Refusal::Writing => Self::Writing,
            search::Refusal::Unindexed => Self::Unindexed,
        }
    }
}
