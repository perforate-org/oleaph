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
    let read = hits.into_iter().map(|hit| read(map, hit));
    Ok(read.collect::<Result<_, _>>()?)
}

/// `hit`, of a value of `map`.
fn read<K: Key, V: Value>(map: &Map<K, V>, hit: search::Hit) -> Result<Hit<K>, Malformed> {
    Ok(Hit {
        key: map.read_key(&hit.key)?,
        passage: hit.passage,
        text: hit.text,
        score: hit.score,
    })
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

#[cfg(test)]
mod tests {
    use oleaph_data::Map;

    use super::{read, search};

    #[test]
    fn a_hit_says_what_was_found_and_where() {
        let notes = Map::<u64, String>::named("notes");
        let found = |key| search::Hit {
            key,
            passage: 2,
            text: "green tea".into(),
            score: 7,
        };
        let hit = read(&notes, found(notes.key(&5))).unwrap();
        assert_eq!(
            (*hit.key(), hit.passage(), hit.text(), hit.score()),
            (5, 2, "green tea", 7)
        );
        assert_eq!(hit.into_key(), 5);
        assert!(read(&notes, found(b"elsewhere".to_vec())).is_err());
    }
}
