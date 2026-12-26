//! Searches of the passages a replica indexed: a node keeps an index of
//! each searchable shard it holds a replica of, outside the shard's
//! history, and answers from it alone. A judged search then has a node
//! that runs a judge order the best passages of every shard together
//! ([`Judging`]).

use std::io;

use oleaph_codec::{DecodeError, Reader, put_bytes};

use oleaph_shard::Shard;
use oleaph_storage::{Interpreted, Searchable};

use super::{Asking, Chosen, FOUND, JUDGED, SEARCH, put_count};

/// The most hits a [`Search`] asks one shard for.
pub const MOST_HITS: u16 = 100;

/// How a [`Search`] ranks the passages it found.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum Quality {
    /// As the namespace declares: judged when it is searchable as
    /// [`Judged`](oleaph_storage::Searchable::Judged), reranked when as
    /// [`Reranked`](oleaph_storage::Searchable::Reranked), fast otherwise.
    #[default]
    Declared,
    /// By how well each matches the query in words and in meaning, as the
    /// index fuses them: fast, but no passage is read.
    Fast,
    /// As above, and then by a small model that reads the best passages of
    /// each shard beside the query, on the CPU of the node that searches
    /// it: a fraction of a second, on nodes that have such a model.
    Reranked,
    /// As [`Quality::Fast`], and then by a judge that reads the best passages together
    /// and orders them by how likely each answers the query: seconds, on
    /// any node that runs a judge (a decision model on a GPU), which need
    /// hold none of the namespace's shards.
    Judged,
}

impl Quality {
    /// Its name, as a person or a model asks for it: `declared`, `fast`,
    /// `reranked` or `judged`.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Declared => "declared",
            Self::Fast => "fast",
            Self::Reranked => "reranked",
            Self::Judged => "judged",
        }
    }

    /// How deep the nodes that search a namespace searchable as `declared`
    /// rank what they find; `None` when a judge ranks it after them.
    pub(crate) const fn depth(self, declared: Option<Searchable>) -> Option<Depth> {
        match (self, declared) {
            (Self::Judged, _) | (Self::Declared, Some(Searchable::Judged)) => None,
            (Self::Reranked, _) | (Self::Declared, Some(Searchable::Reranked)) => {
                Some(Depth::Reranked)
            }
            (Self::Fast | Self::Declared, _) => Some(Depth::Found),
        }
    }
}

/// A name that is no [`Quality`]'s.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("a search is ranked as declared, fast, reranked or judged")]
#[non_exhaustive]
pub struct UnknownQuality;

impl std::str::FromStr for Quality {
    type Err = UnknownQuality;

    fn from_str(name: &str) -> Result<Self, Self::Err> {
        [Self::Declared, Self::Fast, Self::Reranked, Self::Judged]
            .into_iter()
            .find(|quality| quality.name() == name)
            .ok_or(UnknownQuality)
    }
}

/// How a shard's node ranks what a [`Search`] finds in its index.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Depth {
    /// As the index finds it, by words and meaning.
    Found,
    /// The best of it by reading each beside the query, with the node's
    /// reranker.
    Reranked,
}

/// The tag of [`Depth::Found`].
const AS_FOUND: u8 = 0;
/// The tag of [`Depth::Reranked`].
const RERANKED: u8 = 1;

/// A search of the passages one shard's replica indexed, for those that
/// best match a query in words or in meaning.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Search {
    query: String,
    most: u16,
    depth: Depth,
}

impl Search {
    /// The `most` passages that best match `query`, at most
    /// [`MOST_HITS`], as the index ranks them.
    #[must_use]
    pub fn new(query: impl Into<String>, most: u16) -> Self {
        Self {
            query: query.into(),
            most: most.min(MOST_HITS),
            depth: Depth::Found,
        }
    }

    /// The same search, ranked as deep as `depth` says.
    #[must_use]
    pub fn at(self, depth: Depth) -> Self {
        Self { depth, ..self }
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

    /// How deep the node ranks what it finds.
    #[must_use]
    pub const fn depth(&self) -> Depth {
        self.depth
    }

    /// Writes its tag, then `bytes(query) u16(most) u8(depth)`.
    pub(super) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        out.push(SEARCH);
        put_bytes(out, self.query.as_bytes())?;
        out.extend_from_slice(&self.most.to_le_bytes());
        out.push(match self.depth {
            Depth::Found => AS_FOUND,
            Depth::Reranked => RERANKED,
        });
        Ok(())
    }

    /// Reads what [`Search::encode`] wrote after its tag.
    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let query = utf8(reader)?;
        let most = reader.read::<u16>()?;
        if most > MOST_HITS {
            return Err(DecodeError::Invalid);
        }
        let depth = match reader.read::<u8>()? {
            AS_FOUND => Depth::Found,
            RERANKED => Depth::Reranked,
            other => return Err(DecodeError::Tag(other)),
        };
        Ok(Self { query, most, depth })
    }
}

/// The most passages one [`Judging`] asks a judge to order: those a judge
/// reads.
pub const MOST_JUDGED: u16 = 50;

/// How long a judge may take to order a [`Judging`]'s passages: it reads
/// them in seconds, and more while its model loads.
pub const JUDGE_PATIENCE: std::time::Duration = std::time::Duration::from_secs(60);

/// A question and the best passages a search found for it, best first,
/// for a node that runs a judge to order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Judging {
    question: String,
    passages: Vec<String>,
}

impl Judging {
    /// `passages` to order for `question`: the first [`MOST_JUDGED`].
    #[must_use]
    pub fn new(question: impl Into<String>, mut passages: Vec<String>) -> Self {
        passages.truncate(usize::from(MOST_JUDGED));
        Self {
            question: question.into(),
            passages,
        }
    }

    /// The question.
    #[must_use]
    pub fn question(&self) -> &str {
        &self.question
    }

    /// The passages' texts, best first as the search found them.
    #[must_use]
    pub fn passages(&self) -> &[String] {
        &self.passages
    }

    /// Writes `bytes(question) count u32 bytes(passage)*`.
    pub(super) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        put_bytes(out, self.question.as_bytes())?;
        put_count(out, self.passages.len())?;
        for passage in &self.passages {
            put_bytes(out, passage.as_bytes())?;
        }
        Ok(())
    }

    /// Reads what [`Judging::encode`] wrote.
    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let question = utf8(reader)?;
        let count = reader.read::<u32>()?;
        if count > u32::from(MOST_JUDGED) {
            return Err(DecodeError::Invalid);
        }
        let passages = (0..count)
            .map(|_| utf8(reader))
            .collect::<Result<_, DecodeError>>()?;
        Ok(Self { question, passages })
    }
}

/// A passage as a judge placed it: which of a [`Judging`]'s passages it
/// is, and its score.
///
/// The place counts from 0. The score is higher better, a fixed-point
/// number whose 1 is 2^24: the passages the judge chose among score 1 plus
/// how likely each is the best, the others it read how likely each
/// answers, and those it did not read 0.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Placed {
    place: u16,
    score: u32,
}

impl Placed {
    /// Passage `place`, scored `score`.
    #[must_use]
    pub const fn new(place: u16, score: u32) -> Self {
        Self { place, score }
    }

    /// Which passage it is, from 0.
    #[must_use]
    pub const fn place(&self) -> u16 {
        self.place
    }

    /// Its score.
    #[must_use]
    pub const fn score(&self) -> u32 {
        self.score
    }
}

/// Writes [`Reply::Judged`](super::Reply::Judged): its tag and `count u32
/// (u16(place) u32(score))*`, best first.
pub(super) fn put_judged(out: &mut Vec<u8>, placed: &[Placed]) -> io::Result<()> {
    out.push(JUDGED);
    put_count(out, placed.len())?;
    for each in placed {
        out.extend_from_slice(&each.place.to_le_bytes());
        out.extend_from_slice(&each.score.to_le_bytes());
    }
    Ok(())
}

/// Reads what [`put_judged`] wrote after its tag.
pub(super) fn read_judged(reader: &mut Reader<'_>) -> Result<Vec<Placed>, DecodeError> {
    let count = reader.read::<u32>()?;
    if count > u32::from(MOST_JUDGED) {
        return Err(DecodeError::Invalid);
    }
    (0..count)
        .map(|_| {
            Ok(Placed {
                place: reader.read()?,
                score: reader.read()?,
            })
        })
        .collect()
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

    use super::{
        Depth, FOUND, Hit, JUDGED, Judging, MOST_HITS, MOST_JUDGED, Placed, Quality, Search,
        put_found, put_judged, read_found, read_judged,
    };

    /// What follows the tag `out` starts with.
    fn after_tag(out: &[u8]) -> &[u8] {
        out.split_first().map_or(&[], |(_, rest)| rest)
    }

    #[test]
    fn a_search_asks_for_at_most_its_limit_and_reads_back() {
        let search = Search::new("tea", 500);
        assert_eq!((search.query(), search.most()), ("tea", MOST_HITS));
        assert_eq!(Search::new("tea", 3).most(), 3);
        for depth in [Depth::Found, Depth::Reranked] {
            let search = search.clone().at(depth);
            assert_eq!(search.depth(), depth);
            let mut out = Vec::new();
            search.encode(&mut out).unwrap();
            let mut reader = Reader::new(after_tag(&out));
            assert_eq!(Search::decode(&mut reader), Ok(search));
            if let Some(last) = out.last_mut() {
                *last = 2;
            }
            let mut unknown = Reader::new(after_tag(&out));
            assert!(Search::decode(&mut unknown).is_err(), "no such depth");
        }
        // One past the limit, as a peer could write it.
        let mut over = vec![3, 0, 0, 0];
        over.extend_from_slice(b"tea");
        over.extend_from_slice(&(MOST_HITS + 1).to_le_bytes());
        over.push(0);
        assert!(Search::decode(&mut Reader::new(&over)).is_err());
    }

    #[test]
    fn a_quality_is_named() {
        assert_eq!(
            Quality::default(),
            Quality::Declared,
            "as the namespace declares unless asked"
        );
        assert_eq!("judged".parse(), Ok(Quality::Judged));
        assert_eq!("fast".parse(), Ok(Quality::Fast));
        assert_eq!("reranked".parse(), Ok(Quality::Reranked));
        assert_eq!("declared".parse(), Ok(Quality::Declared));
        assert!("best".parse::<Quality>().is_err());
    }

    #[test]
    fn a_judging_reads_back_and_asks_for_at_most_its_limit() {
        let texts: Vec<String> = (0..60).map(|n| format!("tea {n}")).collect();
        let judging = Judging::new("tea?", texts);
        assert_eq!(judging.question(), "tea?");
        assert_eq!(judging.passages().len(), usize::from(MOST_JUDGED));
        let mut out = Vec::new();
        judging.encode(&mut out).unwrap();
        assert_eq!(Judging::decode(&mut Reader::new(&out)), Ok(judging));
        // One past the limit, as a peer could write it.
        let mut over = vec![0, 0, 0, 0];
        over.extend_from_slice(&(u32::from(MOST_JUDGED) + 1).to_le_bytes());
        assert!(Judging::decode(&mut Reader::new(&over)).is_err());
        let placed = [Placed::new(1, 7), Placed::new(0, 3)];
        let mut written = Vec::new();
        put_judged(&mut written, &placed).unwrap();
        assert_eq!(written.first(), Some(&JUDGED));
        assert_eq!(
            read_judged(&mut Reader::new(after_tag(&written))),
            Ok(placed.to_vec())
        );
        assert_eq!((placed[0].place(), placed[0].score()), (1, 7));
        let most = vec![Placed::new(0, 1); usize::from(MOST_JUDGED)];
        let mut full = Vec::new();
        put_judged(&mut full, &most).unwrap();
        assert_eq!(
            read_judged(&mut Reader::new(after_tag(&full))),
            Ok(most.clone())
        );
        let mut more = most;
        more.push(Placed::new(0, 1));
        let mut too_many = Vec::new();
        put_judged(&mut too_many, &more).unwrap();
        assert!(read_judged(&mut Reader::new(after_tag(&too_many))).is_err());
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
