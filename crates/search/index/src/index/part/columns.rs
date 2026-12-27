//! The facts of a part's passages by value, for a filter to find the
//! passages it holds of without reading any other:
//!
//! ```text
//! docids:  of the passages that have each term, u32 each, in the terms' order
//! blocks:  each term: bytes shared with the one before it u16 | the rest's len u16
//!          | the rest | passages that have it u32; [`BLOCK`] terms share a block,
//!          and the first of one shares nothing
//! index:   each block: where it starts u64 | docids before its own u64
//!          | its first term's len u32 | its first term
//! trailer: docids u64 | blocks len u64
//! ```
//!
//! Integers are little endian. The terms between two others are one run of
//! docids, however many there are: a range costs one read.

use std::io::{self, Write};
use std::ops::Range;

use oleaph_codec::{DecodeError, Reader, put_bytes};

use crate::facts::{TermSpan, Way};
use crate::filter::Test;
use crate::index::docids::Docids;
use crate::index::error::IndexError;
use crate::index::stored::Section;

/// How many terms share a block: what is read to find one.
const BLOCK: usize = 64;
const TRAILER: u64 = 16;
const DOCID: u64 = 4;

/// A term, and the docids of the passages that have it, in order.
pub(super) struct Posted {
    term: Vec<u8>,
    docids: Vec<u32>,
}

impl From<(Vec<u8>, Vec<u32>)> for Posted {
    fn from((term, docids): (Vec<u8>, Vec<u32>)) -> Self {
        Self { term, docids }
    }
}

/// Which outcome of a test is looked for. The rest are those it is unknown
/// of.
#[derive(Debug, Clone, Copy)]
enum Outcome {
    True,
    False,
}

impl Outcome {
    const fn negated(self) -> Self {
        match self {
            Self::True => Self::False,
            Self::False => Self::True,
        }
    }
}

/// Where a block of terms is.
#[derive(Debug)]
struct Block {
    /// Its first term.
    first: Vec<u8>,
    /// Where it starts among the blocks.
    start: u64,
    /// How many docids are of terms before it.
    before: u64,
}

/// The facts of a part, read where they are stored; where each block is, is
/// in memory.
#[derive(Debug)]
pub(super) struct Columns {
    stored: Section,
    blocks: Vec<Block>,
    /// How many passages the part has.
    count: u32,
    /// How many docids there are.
    docids: u64,
    /// Where the blocks end.
    end: u64,
}

impl Columns {
    /// Those in `stored`, of a part of `count` passages.
    pub(super) fn open(stored: Section, count: u32) -> Result<Self, IndexError> {
        let whole = stored.len();
        let body = whole.checked_sub(TRAILER).ok_or(DecodeError::Truncated)?;
        let trailer = stored.slice(body..whole)?;
        let mut trailer = Reader::new(&trailer);
        let (docids, len): (u64, u64) = (trailer.read()?, trailer.read()?);
        let end = docids
            .checked_mul(DOCID)
            .and_then(|start| start.checked_add(len))
            .ok_or(DecodeError::Invalid)?;
        let index = stored.slice(end..body.max(end))?;
        let mut index = Reader::new(&index);
        let mut blocks = Vec::new();
        while index.remaining() > 0 {
            let (start, before) = (index.read()?, index.read()?);
            let first = index.bytes()?.to_vec();
            blocks.push(Block {
                first,
                start,
                before,
            });
        }
        Ok(Self {
            stored,
            blocks,
            count,
            docids,
            end,
        })
    }

    /// The passages `test` is true of.
    pub(super) fn matching(&self, test: &Test) -> Result<Docids, IndexError> {
        self.those(test, Outcome::True)
    }

    /// The passages that `test` comes to `outcome` for.
    fn those(&self, test: &Test, outcome: Outcome) -> Result<Docids, IndexError> {
        let both = |tests: &[Test; 2]| {
            let [one, other] = tests.each_ref().map(|each| self.those(each, outcome));
            Ok::<_, IndexError>((one?, other?))
        };
        match (test, outcome) {
            (Test::Fact(holds, _), Outcome::True) => self.having(holds),
            (Test::Fact(holds, Some(among)), Outcome::False) => {
                let among = self.having(among)?;
                Ok(among.with(&self.having(holds)?, |among, holds| among & !holds))
            }
            (Test::Fact(holds, None), Outcome::False) => {
                let holds = self.having(holds)?;
                Ok(Docids::none(self.count).with(&holds, |_, holds| !holds))
            }
            (Test::Not(test), outcome) => self.those(test, outcome.negated()),
            (Test::Both(tests), Outcome::True) | (Test::Either(tests), Outcome::False) => {
                let (one, other) = both(tests)?;
                Ok(one.with(&other, |one, other| one & other))
            }
            (Test::Either(tests), Outcome::True) | (Test::Both(tests), Outcome::False) => {
                let (one, other) = both(tests)?;
                Ok(one.with(&other, |one, other| one | other))
            }
        }
    }

    /// The passages that have a term in `span`.
    fn having(&self, span: &TermSpan) -> Result<Docids, IndexError> {
        let mut found = Docids::none(self.count);
        let (from, to) = (self.before(&span.start)?, self.before(&span.end)?);
        for docid in self.docids_in(from..to.max(from))? {
            found.insert(docid);
        }
        Ok(found)
    }

    /// How many docids are of terms before `term`.
    fn before(&self, term: &[u8]) -> Result<u64, IndexError> {
        let start = |at: usize| self.blocks.get(at).map_or(0, |block| block.before);
        let past = match self
            .blocks
            .binary_search_by(|block| block.first.as_slice().cmp(term))
        {
            Ok(at) => return Ok(start(at)),
            Err(past) => past,
        };
        let Some(at) = past.checked_sub(1) else {
            return Ok(0);
        };
        let mut sum = start(at);
        self.block(at, |each, docids| {
            if each < term {
                sum = sum.saturating_add(docids.into());
            }
        })?;
        Ok(sum)
    }

    /// Tells `each` of the terms of block `at` in order, with how many docids
    /// it has.
    fn block(&self, at: usize, mut each: impl FnMut(&[u8], u32)) -> Result<(), IndexError> {
        let start = |block: usize| {
            self.blocks.get(block).map_or(self.end, |block| {
                self.docids
                    .saturating_mul(DOCID)
                    .saturating_add(block.start)
            })
        };
        let (start, end) = (start(at), start(at.saturating_add(1)));
        let bytes = self.stored.slice(start..end.max(start))?;
        let mut reader = Reader::new(&bytes);
        let mut term = Vec::new();
        while reader.remaining() > 0 {
            let (shared, rest): (u16, u16) = (reader.read()?, reader.read()?);
            if usize::from(shared) > term.len() {
                return Err(DecodeError::Invalid.into());
            }
            term.truncate(shared.into());
            term.extend_from_slice(reader.take(rest.into())?);
            each(&term, reader.read()?);
        }
        Ok(())
    }

    /// The docids at the places `range` among them all.
    fn docids_in(&self, range: Range<u64>) -> io::Result<Vec<u32>> {
        let at = |place: u64| place.saturating_mul(DOCID);
        let bytes = self.stored.slice(at(range.start)..at(range.end))?;
        let docids = bytes.as_chunks::<4>().0.iter();
        Ok(docids.map(|docid| u32::from_le_bytes(*docid)).collect())
    }

    /// Where the blocks are that the terms of `span` are in; all without one.
    fn blocks_of(&self, span: Option<&TermSpan>) -> Range<usize> {
        span.map_or(0..self.blocks.len(), |span| blocks_in(&self.blocks, span))
    }

    /// The docids of the terms of block `at`.
    fn docids_of(&self, at: usize) -> io::Result<Vec<u32>> {
        let before = |block: usize| {
            self.blocks
                .get(block)
                .map_or(self.docids, |block| block.before)
        };
        let (from, to) = (before(at), before(at.saturating_add(1)));
        self.docids_in(from..to.max(from))
    }
}

/// Where the blocks are, of `blocks`, that the terms of `span` are in.
fn blocks_in(blocks: &[Block], span: &TermSpan) -> Range<usize> {
    // A block holds the terms from its first up to the first of the next.
    let from = blocks.partition_point(|block| block.first <= span.start);
    let to = blocks.partition_point(|block| block.first < span.end);
    from.saturating_sub(1)..to
}

/// Which terms are gone through, and which of the passages that have them are
/// told of.
#[derive(Debug, Clone, Copy)]
struct Wanted<'a> {
    /// Those in it; `None` for all.
    span: Option<&'a TermSpan>,
    way: Way,
}

/// The terms of one part that some wanted passage has, one at a time.
struct Terms<'a> {
    columns: &'a Columns,
    wanted: Wanted<'a>,
    /// The passages told of; `None` for all.
    among: Option<&'a Docids>,
    /// The blocks to come.
    blocks: Range<usize>,
    open: Open,
}

/// The terms of a block that are still to come, the next one last.
#[derive(Default)]
struct Open {
    /// The terms' bytes, one after another.
    bytes: Vec<u8>,
    /// The wanted docids, by term.
    docids: Vec<u32>,
    /// Where each term is among the bytes, and its docids among those.
    terms: Vec<(Range<usize>, Range<usize>)>,
}

impl<'a> Terms<'a> {
    fn new(columns: &'a Columns, wanted: Wanted<'a>, among: Option<&'a Docids>) -> Self {
        Self {
            columns,
            wanted,
            among,
            blocks: columns.blocks_of(wanted.span),
            open: Open::default(),
        }
    }

    /// Opens the next block with a term to come, unless one is open.
    fn fill(&mut self) -> Result<(), IndexError> {
        while self.open.terms.is_empty() {
            let at = match self.wanted.way {
                Way::Up => self.blocks.next(),
                Way::Down => self.blocks.next_back(),
            };
            let Some(at) = at else {
                return Ok(());
            };
            self.open(at)?;
        }
        Ok(())
    }

    /// Opens block `at`: its docids tell first whether any is wanted.
    fn open(&mut self, at: usize) -> Result<(), IndexError> {
        let is_wanted = |docid: &u32| self.among.is_none_or(|among| among.contains(*docid));
        let docids = self.columns.docids_of(at)?;
        if !docids.iter().any(is_wanted) {
            return Ok(());
        }
        let mut docids = docids.into_iter();
        let (open, span) = (&mut self.open, self.wanted.span);
        open.bytes.clear();
        open.docids.clear();
        self.columns.block(at, |term, count| {
            let count = usize::try_from(count).unwrap_or(usize::MAX);
            let first = open.docids.len();
            open.docids
                .extend(docids.by_ref().take(count).filter(is_wanted));
            let had = first..open.docids.len();
            if !had.is_empty() && span.is_none_or(|span| is_in(span, term)) {
                let start = open.bytes.len();
                open.bytes.extend_from_slice(term);
                open.terms.push((start..open.bytes.len(), had));
            }
        })?;
        if self.wanted.way == Way::Up {
            open.terms.reverse();
        }
        Ok(())
    }

    /// The term to come in the open block.
    fn term(&self) -> Option<&[u8]> {
        let (term, _) = self.open.terms.last()?;
        self.open.bytes.get(term.clone())
    }

    /// Goes past the term to come, and adds the docids that had it to
    /// `places`, as those of `part`.
    fn pass(&mut self, part: usize, places: &mut Vec<(usize, u32)>) {
        let docids = self.open.terms.pop().map(|(_, docids)| docids);
        let docids = docids.and_then(|docids| self.open.docids.get(docids));
        places.extend(docids.into_iter().flatten().map(|&docid| (part, docid)));
    }
}

/// Whether `term` is in `span`.
pub(in crate::index) fn is_in(span: &TermSpan, term: &[u8]) -> bool {
    span.start.as_slice() <= term && term < span.end.as_slice()
}

/// A term, and where the passages that have it are: the part's place and the
/// docid there, in order.
pub(in crate::index) struct Shared<'a> {
    term: &'a [u8],
    places: &'a [(usize, u32)],
}

impl<'a> Shared<'a> {
    /// The term.
    pub(in crate::index) const fn term(&self) -> &'a [u8] {
        self.term
    }

    /// Where the passages that have it are.
    pub(in crate::index) const fn places(&self) -> &'a [(usize, u32)] {
        self.places
    }
}

/// The terms of several parts together, in order, each once.
pub(in crate::index) struct Walk<'a> {
    parts: Vec<Terms<'a>>,
    way: Way,
    /// The term it is at.
    term: Vec<u8>,
    places: Vec<(usize, u32)>,
}

impl<'a> Walk<'a> {
    /// The terms in `span` of `parts`, the way `way` goes, that the passages
    /// beside each part have.
    pub(super) fn new(
        parts: impl Iterator<Item = (&'a Columns, &'a Docids)>,
        span: &'a TermSpan,
        way: Way,
    ) -> Self {
        let span = Some(span);
        let wanted = Wanted { span, way };
        Self::over(
            parts.map(|(part, among)| Terms::new(part, wanted, Some(among))),
            way,
        )
    }

    /// Every term of `parts`, in order.
    fn all(parts: impl Iterator<Item = &'a Columns>) -> Self {
        let (span, way) = (None, Way::Up);
        let wanted = Wanted { span, way };
        Self::over(parts.map(|part| Terms::new(part, wanted, None)), way)
    }

    fn over(parts: impl Iterator<Item = Terms<'a>>, way: Way) -> Self {
        Self {
            parts: parts.collect(),
            way,
            term: Vec::new(),
            places: Vec::new(),
        }
    }

    /// The next term with the passages that have it; `None` past the last.
    pub(in crate::index) fn advance(&mut self) -> Result<Option<Shared<'_>>, IndexError> {
        for terms in &mut self.parts {
            terms.fill()?;
        }
        let next = self.parts.iter().filter_map(Terms::term);
        let first = match self.way {
            Way::Up => next.min(),
            Way::Down => next.max(),
        };
        self.term.clear();
        self.term.extend_from_slice(first.unwrap_or_default());
        self.places.clear();
        for (part, terms) in self.parts.iter_mut().enumerate() {
            if terms.term() == Some(&self.term) {
                terms.pass(part, &mut self.places);
            }
        }
        // Every term to come has a passage.
        Ok(match self.places.as_slice() {
            [] => None,
            places => Some(Shared {
                term: &self.term,
                places,
            }),
        })
    }
}

/// The terms of several parts in order, each with the docids its passages have
/// in the part those are merged into.
pub(super) struct Merging<'a> {
    terms: Walk<'a>,
    /// Of each part, the new docid of each of its passages that goes on.
    docids: Vec<Vec<Option<u32>>>,
}

impl<'a> Merging<'a> {
    /// Of `parts`, by where each passage of the merged part comes from: its
    /// part and its docid there.
    pub(super) fn new(parts: &[&'a Columns], origins: &[(usize, u32)]) -> Self {
        let mut docids: Vec<Vec<Option<u32>>> = parts
            .iter()
            .map(|columns| vec![None; usize::try_from(columns.count).unwrap_or(0)])
            .collect();
        for (docid, &(part, was)) in (0..).zip(origins) {
            let was = usize::try_from(was).ok();
            if let Some(place) = docids
                .get_mut(part)
                .zip(was)
                .and_then(|(docids, was)| docids.get_mut(was))
            {
                *place = Some(docid);
            }
        }
        let terms = Walk::all(parts.iter().copied());
        Self { terms, docids }
    }

    /// The next term that a passage has which goes on.
    fn merged(&mut self) -> Result<Option<Posted>, IndexError> {
        while let Some(Shared { term, places }) = self.terms.advance()? {
            let new = |&(part, was): &(usize, u32)| {
                *self.docids.get(part)?.get(usize::try_from(was).ok()?)?
            };
            let mut docids: Vec<u32> = places.iter().filter_map(new).collect();
            if !docids.is_empty() {
                docids.sort_unstable();
                let term = term.to_vec();
                return Ok(Some(Posted { term, docids }));
            }
        }
        Ok(None)
    }
}

impl Iterator for Merging<'_> {
    type Item = Result<Posted, IndexError>;

    fn next(&mut self) -> Option<Self::Item> {
        self.merged().transpose()
    }
}

/// Writes to `out` the columns of `terms`, which are in order.
pub(super) fn write(
    out: &mut dyn Write,
    terms: impl Iterator<Item = Result<Posted, IndexError>>,
) -> Result<(), IndexError> {
    let (mut blocks, mut index) = (Vec::new(), Vec::new());
    let mut written = 0_u64;
    let mut last = Vec::new();
    for (at, posted) in terms.enumerate() {
        let Posted { term, docids } = posted?;
        if at.is_multiple_of(BLOCK) {
            index.extend_from_slice(&count(blocks.len())?.to_le_bytes());
            index.extend_from_slice(&written.to_le_bytes());
            put_bytes(&mut index, &term)?;
            last.clear();
        }
        let shared = term.iter().zip(&last).take_while(|(a, b)| a == b).count();
        let rest = term.get(shared..).unwrap_or_default();
        for len in [shared, rest.len()] {
            let len = u16::try_from(len).map_err(io::Error::other)?;
            blocks.extend_from_slice(&len.to_le_bytes());
        }
        blocks.extend_from_slice(rest);
        let many = u32::try_from(docids.len()).map_err(io::Error::other)?;
        blocks.extend_from_slice(&many.to_le_bytes());
        for docid in docids {
            out.write_all(&docid.to_le_bytes())?;
        }
        written = written.saturating_add(many.into());
        last = term;
    }
    out.write_all(&blocks)?;
    out.write_all(&index)?;
    out.write_all(&written.to_le_bytes())?;
    out.write_all(&count(blocks.len())?.to_le_bytes())?;
    Ok(())
}

fn count(len: usize) -> io::Result<u64> {
    u64::try_from(len).map_err(io::Error::other)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::Arc;

    use concorde_segment::Deletions as _;
    use proptest::prelude::*;

    use super::{Block, Columns, Merging, Posted, Shared, Walk, blocks_in, write};
    use crate::facts::Way;
    use crate::index::docids::Docids;
    use crate::index::error::IndexError;
    use crate::index::stored::{Section, Stored};

    /// A term and its docids.
    type Pair = (Vec<u8>, Vec<u32>);

    /// How many passages a part of the tests has.
    const COUNT: u32 = 300;

    fn open(bytes: Vec<u8>) -> Result<Columns, IndexError> {
        let len = u64::try_from(bytes.len()).unwrap_or(0);
        let stored = Arc::new(Stored::Memory(bytes));
        Columns::open(Section::new(&stored, 0..len)?, COUNT)
    }

    fn image(terms: &BTreeMap<Vec<u8>, Vec<u32>>) -> Vec<u8> {
        let mut out = Vec::new();
        let terms = terms
            .iter()
            .map(|(term, docids)| Ok((term.clone(), docids.clone()).into()));
        write(&mut out, terms).unwrap_or_default();
        out
    }

    /// The terms of `walk`, over one part.
    fn all(mut walk: Walk<'_>) -> Result<Vec<Pair>, IndexError> {
        let mut all = Vec::new();
        while let Some(Shared { term, places }) = walk.advance()? {
            all.push((
                term.to_vec(),
                places.iter().map(|&(_, docid)| docid).collect(),
            ));
        }
        Ok(all)
    }

    /// Term `n`, in the order of the numbers (the first byte is at most 20):
    /// most begin as the one before, some with another byte.
    fn term(n: u16) -> Vec<u8> {
        [
            &n.div_euclid(50).to_le_bytes(),
            &b"field"[..],
            &n.to_be_bytes(),
        ]
        .concat()
    }

    /// Terms, a few hundred, that share what they begin with; each with some
    /// docids, in order.
    fn terms() -> impl Strategy<Value = BTreeMap<Vec<u8>, Vec<u32>>> {
        let docids = prop::collection::btree_set(0..COUNT, 1..6);
        let terms = (0_u16..500).prop_map(term);
        prop::collection::btree_map(
            terms,
            docids.prop_map(|set| set.into_iter().collect()),
            0..300,
        )
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(64))]

        #[test]
        fn terms_come_back_with_their_docids(
            terms in terms(),
            from in 0_u16..500,
            len in 0_u16..500,
            wanted in prop::collection::btree_set(0..COUNT, 0..40),
        ) {
            let columns = open(image(&terms)).unwrap();
            let read = all(Walk::all([&columns].into_iter())).unwrap();
            prop_assert_eq!(&read, &terms.clone().into_iter().collect::<Vec<_>>());
            let [start, end] = [from, from.saturating_add(len)].map(term);
            let span = start.clone()..end.clone();
            let mut among = Docids::none(COUNT);
            for &docid in &wanted {
                among.insert(docid);
            }
            let mut told: Vec<Pair> = terms
                .range(start.clone()..end.clone())
                .map(|(term, docids)| {
                    (term.clone(), docids.iter().copied().filter(|docid| wanted.contains(docid)).collect())
                })
                .filter(|(_, docids): &Pair| !docids.is_empty())
                .collect();
            let walk = |way| all(Walk::new([(&columns, &among)].into_iter(), &span, way)).unwrap();
            prop_assert_eq!(walk(Way::Up), told.clone());
            told.reverse();
            prop_assert_eq!(walk(Way::Down), told);
            let found = columns.having(&(start.clone()..end.clone())).unwrap();
            let had: Vec<u32> = terms.range(start..end).flat_map(|(_, docids)| docids).copied().collect();
            for docid in 0..COUNT {
                prop_assert_eq!(!found.is_deleted(docid), had.contains(&docid), "{}", docid);
            }
        }

        #[test]
        fn parts_merge_into_the_terms_of_what_goes_on(
            one in terms(),
            other in terms(),
            gone in prop::collection::btree_set(0..COUNT, 0..300),
        ) {
            // The merged part takes a passage from each in turn.
            let origins: Vec<(usize, u32)> = (0..COUNT)
                .filter(|docid| !gone.contains(docid))
                .flat_map(|docid| [(0, docid), (1, docid)])
                .collect();
            let mut merged: BTreeMap<Vec<u8>, Vec<u32>> = BTreeMap::new();
            for (docid, (part, was)) in (0..).zip(&origins) {
                let terms = if *part == 0 { &one } else { &other };
                for (term, _) in terms.iter().filter(|(_, docids)| docids.contains(was)) {
                    merged.entry(term.clone()).or_default().push(docid);
                }
            }
            let [one, other] = [&one, &other].map(|terms| open(image(terms)).unwrap());
            let read: Vec<Pair> = Merging::new(&[&one, &other], &origins)
                .map(|posted| posted.map(|Posted { term, docids }| (term, docids)))
                .collect::<Result<_, _>>()
                .unwrap();
            prop_assert_eq!(read, merged.into_iter().collect::<Vec<_>>());
        }

        #[test]
        fn any_bytes_open_or_fail(bytes in prop::collection::vec(any::<u8>(), 0..80)) {
            if let Ok(columns) = open(bytes) {
                let _terms = all(Walk::all([&columns].into_iter()));
            }
        }
    }

    #[test]
    fn a_span_is_in_the_blocks_that_may_hold_its_terms() {
        let blocks = [b"b", b"d", b"f"].map(|first| Block {
            first: first.to_vec(),
            start: 0,
            before: 0,
        });
        let held = |start: &str, end: &str| blocks_in(&blocks, &(start.into()..end.into()));
        assert_eq!(held("d", "f"), 1..2);
        assert_eq!(held("c", "e"), 0..2);
        assert_eq!(held("a", "z"), 0..3);
        assert_eq!(held("a", "b"), 0..0);
        assert_eq!(held("g", "h"), 2..3);
    }

    #[test]
    fn a_damaged_block_ends_a_merge() {
        let mut bytes = image(&[(b"a".to_vec(), vec![0])].into());
        // The first term says it shares bytes with one before it.
        bytes[4] = 9;
        let columns = open(bytes).unwrap();
        let mut merging = Merging::new(&[&columns], &[(0, 0)]);
        assert!(merging.next().is_some_and(|posted| posted.is_err()));
    }
}
