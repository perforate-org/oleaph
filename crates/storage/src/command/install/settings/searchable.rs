//! Whether a shard's replicas index its values for search.

use std::fmt;
use std::str::FromStr;

use oleaph_codec::{DecodeError, Reader};

/// Whether the replicas of a shard index its values for search.
///
/// The index is each replica's own, built after it applies and outside
/// consensus; this says only whether to build it. Installing it is one
/// command in the log, so every replica of the shard learns it at the same
/// place.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum Searchable {
    /// The values are not indexed: the default.
    #[default]
    Not,
    /// The text of every value is: the value itself when it is UTF-8,
    /// or the strings of a JSON document.
    Text,
    /// As [`Searchable::Text`], and a search that does not say how to
    /// rank is reranked: each shard's node reads the best passages with a
    /// small model on its CPU, which takes a fraction of a second and a
    /// node that has one.
    Reranked,
    /// As [`Searchable::Text`], and a search that does not say how to
    /// rank is judged: a node's judge reads the best passages and orders
    /// them by how likely each answers, which takes seconds and a node
    /// that runs one.
    Judged,
}

/// Text that names no [`Searchable`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
#[error("searchable is `text`, `reranked`, `judged` or `none`")]
pub struct BadSearchable;

impl FromStr for Searchable {
    type Err = BadSearchable;

    fn from_str(name: &str) -> Result<Self, BadSearchable> {
        match name {
            "none" => Ok(Self::Not),
            "text" => Ok(Self::Text),
            "reranked" => Ok(Self::Reranked),
            "judged" => Ok(Self::Judged),
            _ => Err(BadSearchable),
        }
    }
}

/// `none`, `text`, `reranked` or `judged`.
impl fmt::Display for Searchable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Not => "none",
            Self::Text => "text",
            Self::Reranked => "reranked",
            Self::Judged => "judged",
        })
    }
}

/// The tag of [`Searchable::Not`].
const NOT: u8 = 0;
/// The tag of [`Searchable::Text`].
const TEXT: u8 = 1;
/// The tag of [`Searchable::Judged`].
const JUDGED: u8 = 2;
/// The tag of [`Searchable::Reranked`].
const RERANKED: u8 = 3;

impl Searchable {
    /// Appends its tag.
    pub(in crate::command::install) fn encode(self, out: &mut Vec<u8>) {
        out.push(match self {
            Self::Not => NOT,
            Self::Text => TEXT,
            Self::Reranked => RERANKED,
            Self::Judged => JUDGED,
        });
    }

    /// Reads what [`Searchable::encode`] wrote off the front of `reader`.
    pub(in crate::command::install) fn decode(
        reader: &mut Reader<'_>,
    ) -> Result<Self, DecodeError> {
        match reader.read::<u8>()? {
            NOT => Ok(Self::Not),
            TEXT => Ok(Self::Text),
            RERANKED => Ok(Self::Reranked),
            JUDGED => Ok(Self::Judged),
            other => Err(DecodeError::Tag(other)),
        }
    }
}

#[cfg(test)]
mod tests {
    use oleaph_codec::Reader;

    use super::Searchable;

    #[test]
    fn it_reads_back_and_spells_itself() {
        for searchable in [
            Searchable::Not,
            Searchable::Text,
            Searchable::Reranked,
            Searchable::Judged,
        ] {
            let mut out = Vec::new();
            searchable.encode(&mut out);
            assert_eq!(Searchable::decode(&mut Reader::new(&out)), Ok(searchable));
            assert_eq!(searchable.to_string().parse(), Ok(searchable));
        }
        assert_eq!(Searchable::decode(&mut Reader::new(&[4])).ok(), None);
        assert_eq!("yes".parse::<Searchable>().ok(), None);
    }
}
