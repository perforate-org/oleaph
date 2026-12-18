//! Searches of the passages a replica indexed: a node keeps an index of
//! each searchable shard it holds a replica of, outside the shard's
//! history, and answers from it alone.

use std::io;

use oleaph_codec::{DecodeError, Reader, put_bytes};

use oleaph_shard::Shard;
use oleaph_storage::Interpreted;

use super::{Asking, Chosen, FOUND, SEARCH, put_count};

/// The most hits a [`Search`] asks one shard for.
pub const MOST_HITS: u16 = 100;

/// How a [`Search`] ranks the passages it found.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum Quality {
    /// As the namespace declares: judged when it is searchable as
    /// [`Judged`](oleaph_storage::Searchable::Judged), fast otherwise.
    #[default]
    Declared,
    /// By how well each matches the query in words and in meaning, as the
    /// index fuses them: fast, but no passage is read.
    Fast,
    /// As above, and then by a judge that reads the best passages together
    /// and orders them by how likely each answers the query: seconds, on a
    /// node that runs a judge (a decision model on a GPU).
    Judged,
}

impl Quality {
    /// Its name, as a person or a model asks for it: `declared`, `fast`
    /// or `judged`.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Declared => "declared",
            Self::Fast => "fast",
            Self::Judged => "judged",
        }
    }

    /// Its tag on the wire.
    const fn tag(self) -> u8 {
        match self {
            Self::Fast => 0,
            Self::Judged => 1,
            Self::Declared => 2,
        }
    }

    /// The quality tagged `tag`.
    const fn of_tag(tag: u8) -> Option<Self> {
        match tag {
            0 => Some(Self::Fast),
            1 => Some(Self::Judged),
            2 => Some(Self::Declared),
            _ => None,
        }
    }
}

/// A name that is no [`Quality`]'s.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("a search is ranked as declared, fast or judged")]
#[non_exhaustive]
pub struct UnknownQuality;

impl std::str::FromStr for Quality {
    type Err = UnknownQuality;

    fn from_str(name: &str) -> Result<Self, Self::Err> {
        [Self::Declared, Self::Fast, Self::Judged]
            .into_iter()
            .find(|quality| quality.name() == name)
            .ok_or(UnknownQuality)
    }
}

/// A search of the passages one shard's replica indexed, for those that
/// best match a query in words or in meaning.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Search {
    query: String,
    most: u16,
    quality: Quality,
}

impl Search {
    /// The `most` passages that best match `query`, at most
    /// [`MOST_HITS`].
    #[must_use]
    pub fn new(query: impl Into<String>, most: u16) -> Self {
        Self {
            query: query.into(),
            most: most.min(MOST_HITS),
            quality: Quality::Declared,
        }
    }

    /// The same search, ranked as `quality` says.
    #[must_use]
    pub const fn ranked(mut self, quality: Quality) -> Self {
        self.quality = quality;
        self
    }

    /// How it ranks what it found.
    #[must_use]
    pub const fn quality(&self) -> Quality {
        self.quality
    }

    /// What it searches for.
    #[must_use]
    pub fn query(&self) -> &str {
        &self.query
    }

    /// How many hits it asks for, at most.
    #[must_use]
    pub const fn most(&self) -> u16 {
        self.most
    }

    /// Writes its tag, then `bytes(query) u16(most) u8(quality)`.
    pub(super) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        out.push(SEARCH);
        put_bytes(out, self.query.as_bytes())?;
        out.extend_from_slice(&self.most.to_le_bytes());
        out.push(self.quality.tag());
        Ok(())
    }

    /// Reads what [`Search::encode`] wrote after its tag.
    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let query = utf8(reader)?;
        let most = reader.read::<u16>()?;
        if most > MOST_HITS {
            return Err(DecodeError::Invalid);
        }
        let quality = Quality::of_tag(reader.read::<u8>()?).ok_or(DecodeError::Invalid)?;
        Ok(Self {
            query,
            most,
            quality,
        })
    }
}

/// How many passages a question is answered with when a search answers
/// it.
pub const ASKED_PASSAGES: u16 = 10;

/// What a question in words is answered with, and so how it was answered.
#[derive(Debug, Clone, PartialEq, Eq)]
#[expect(
    clippy::exhaustive_enums,
    reason = "each entry point (SDK, HTTP, MCP) shows every way of answering in its own form, so a new one must fail to build until each shows it"
)]
pub enum Answered {
    /// The passages a search found for it, best first, to read the answer
    /// from: the caller (a person or their model) writes the answer, and
    /// each passage says where it came from.
    Passages(Vec<Hit>),
    /// What the procedure that answers it replied, when a call that only
    /// reads did: which call it was, and the reply in its interpreter's
    /// form.
    Called(Chosen, Interpreted),
    /// The procedure that answers it, which needs arguments the question
    /// left out: the caller asks the person for them.
    NeedsInput(Asking),
}

/// A passage a [`Search`] found: of which document, which of its
/// passages, the passage's text and how well it matched.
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

/// Writes [`Reply::Found`](super::Reply::Found): its tag, the shard, and `count u32
/// (bytes(key) u16(passage) bytes(text) u64(score))*`.
pub(super) fn put_found(out: &mut Vec<u8>, shard: &Shard, hits: &[Hit]) -> io::Result<()> {
    out.push(FOUND);
    shard.encode(out)?;
    put_count(out, hits.len())?;
    for hit in hits {
        put_bytes(out, &hit.key)?;
        out.extend_from_slice(&hit.passage.to_le_bytes());
        put_bytes(out, hit.text.as_bytes())?;
        out.extend_from_slice(&hit.score.to_le_bytes());
    }
    Ok(())
}

/// Reads what [`put_found`] wrote after its tag: the shard and the hits.
pub(super) fn read_found(reader: &mut Reader<'_>) -> Result<(Shard, Vec<Hit>), DecodeError> {
    let shard = Shard::decode(reader)?;
    let count = reader.read::<u32>()?;
    if count > u32::from(MOST_HITS) {
        return Err(DecodeError::Invalid);
    }
    let hits = (0..count)
        .map(|_| {
            Ok(Hit {
                key: reader.bytes()?.to_vec(),
                passage: reader.read()?,
                text: utf8(reader)?,
                score: reader.read()?,
            })
        })
        .collect::<Result<_, DecodeError>>()?;
    Ok((shard, hits))
}

/// Length-prefixed bytes that are UTF-8.
fn utf8(reader: &mut Reader<'_>) -> Result<String, DecodeError> {
    String::from_utf8(reader.bytes()?.to_vec()).map_err(|_| DecodeError::Invalid)
}

#[cfg(test)]
mod tests {
    use oleaph_codec::Reader;
    use oleaph_shard::Shard;

    use super::{FOUND, Hit, MOST_HITS, Quality, Search, put_found, read_found};

    /// What follows the tag `out` starts with.
    fn after_tag(out: &[u8]) -> &[u8] {
        out.split_first().map_or(&[], |(_, rest)| rest)
    }

    #[test]
    fn a_search_asks_for_at_most_its_limit_and_reads_back() {
        let search = Search::new("tea", 500);
        assert_eq!((search.query(), search.most()), ("tea", MOST_HITS));
        assert_eq!(Search::new("tea", 3).most(), 3);
        let mut out = Vec::new();
        search.encode(&mut out).unwrap();
        let mut reader = Reader::new(after_tag(&out));
        assert_eq!(Search::decode(&mut reader), Ok(search));
        // One past the limit, as a peer could write it.
        let mut over = vec![3, 0, 0, 0];
        over.extend_from_slice(b"tea");
        over.extend_from_slice(&(MOST_HITS + 1).to_le_bytes());
        over.push(0);
        assert!(Search::decode(&mut Reader::new(&over)).is_err());
    }

    #[test]
    fn a_search_says_how_it_ranks() {
        assert_eq!(
            Search::new("tea", 3).quality(),
            Quality::Declared,
            "as the namespace declares unless asked"
        );
        let judged = Search::new("tea", 3).ranked(Quality::Judged);
        assert_eq!(judged.quality(), Quality::Judged);
        let mut out = Vec::new();
        judged.encode(&mut out).unwrap();
        assert_eq!(out.last(), Some(&1));
        assert_eq!(
            Search::decode(&mut Reader::new(after_tag(&out))),
            Ok(judged)
        );
        // A quality this build does not know.
        if let Some(last) = out.last_mut() {
            *last = 3;
        }
        assert!(Search::decode(&mut Reader::new(after_tag(&out))).is_err());
        assert_eq!("judged".parse(), Ok(Quality::Judged));
        assert_eq!("fast".parse(), Ok(Quality::Fast));
        assert_eq!("declared".parse(), Ok(Quality::Declared));
        assert!("best".parse::<Quality>().is_err());
    }

    #[test]
    fn hits_read_back_up_to_the_limit() {
        let hit = Hit::new(b"k".to_vec(), 2, "text".to_owned(), 7);
        assert_eq!(
            (hit.key(), hit.passage(), hit.text(), hit.score()),
            (b"k".as_slice(), 2, "text", 7)
        );
        let shard = Shard::first();
        let most = vec![hit; usize::from(MOST_HITS)];
        let mut out = Vec::new();
        put_found(&mut out, &shard, &most).unwrap();
        assert_eq!(out.first(), Some(&FOUND));
        let read = read_found(&mut Reader::new(after_tag(&out)));
        assert_eq!(read, Ok((shard.clone(), most.clone())));
        let mut more = most;
        more.push(Hit::new(Vec::new(), 0, String::new(), 0));
        let mut too_many = Vec::new();
        put_found(&mut too_many, &shard, &more).unwrap();
        assert!(read_found(&mut Reader::new(after_tag(&too_many))).is_err());
    }
}
