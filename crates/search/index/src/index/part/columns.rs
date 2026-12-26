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

use std::collections::VecDeque;
use std::io::{self, Write};
use std::iter::Peekable;
use std::ops::Range;

use oleaph_codec::{DecodeError, Reader, put_bytes};

use crate::facts::Span;
use crate::filter::Test;
use crate::index::docids::Docids;
use crate::index::error::IndexError;
use crate::index::stored::Section;

/// How many terms share a block: what is read to find one.
const BLOCK: usize = 64;
const TRAILER: u64 = 16;
const DOCID: u64 = 4;

/// A term, and the docids of the passages that have it, in order.
pub(super) type Posted = (Vec<u8>, Vec<u32>);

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
    fn having(&self, span: &Span) -> Result<Docids, IndexError> {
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
        let terms = self.block(at)?.into_iter();
        Ok(terms
            .take_while(|(each, _)| each.as_slice() < term)
            .fold(start(at), |sum, (_, docids)| {
                sum.saturating_add(docids.into())
            }))
    }

    /// The terms of block `at`, each with how many docids it has.
    fn block(&self, at: usize) -> Result<Vec<(Vec<u8>, u32)>, IndexError> {
        let start = self.blocks.get(at).map_or(self.end, |block| {
            self.docids
                .saturating_mul(DOCID)
                .saturating_add(block.start)
        });
        let next = at.checked_add(1).and_then(|at| self.blocks.get(at));
        let end = next.map_or(self.end, |block| {
            self.docids
                .saturating_mul(DOCID)
                .saturating_add(block.start)
        });
        let bytes = self.stored.slice(start..end.max(start))?;
        let mut reader = Reader::new(&bytes);
        let mut terms: Vec<(Vec<u8>, u32)> = Vec::with_capacity(BLOCK);
        while reader.remaining() > 0 {
            let (shared, rest): (u16, u16) = (reader.read()?, reader.read()?);
            let last = terms.last().map_or(&[][..], |(term, _)| term);
            let shared = last.get(..shared.into()).ok_or(DecodeError::Invalid)?;
            let term = [shared, reader.take(rest.into())?].concat();
            terms.push((term, reader.read()?));
        }
        Ok(terms)
    }

    /// The docids at the places `range` among them all.
    fn docids_in(&self, range: Range<u64>) -> io::Result<Vec<u32>> {
        let at = |place: u64| place.saturating_mul(DOCID);
        let bytes = self.stored.slice(at(range.start)..at(range.end))?;
        let docids = bytes.as_chunks::<4>().0.iter();
        Ok(docids.map(|docid| u32::from_le_bytes(*docid)).collect())
    }

    /// Every term, in order, with its docids.
    pub(super) fn terms(&self) -> impl Iterator<Item = Result<Posted, IndexError>> {
        (0..self.blocks.len()).flat_map(|at| match self.posted(at) {
            Ok(terms) => terms.into_iter().map(Ok).collect(),
            Err(error) => vec![Err(error)],
        })
    }

    /// The terms of block `at` with their docids.
    fn posted(&self, at: usize) -> Result<Vec<Posted>, IndexError> {
        let from = self.blocks.get(at).map_or(0, |block| block.before);
        let terms = self.block(at)?;
        let len = terms.iter().fold(from, |sum, (_, docids)| {
            sum.saturating_add((*docids).into())
        });
        let mut docids = VecDeque::from(self.docids_in(from..len)?);
        terms
            .into_iter()
            .map(|(term, count)| {
                let count = usize::try_from(count).map_err(|_| DecodeError::Invalid)?;
                Ok((term, docids.drain(..count.min(docids.len())).collect()))
            })
            .collect()
    }
}

/// The terms of several parts in order, each with the docids its passages have
/// in the part those are merged into.
pub(super) struct Merging<'a> {
    inputs: Vec<Input<'a>>,
}

/// A part merged: its terms, and the new docid of each of its passages that
/// goes on.
struct Input<'a> {
    terms: Peekable<Box<dyn Iterator<Item = Result<Posted, IndexError>> + 'a>>,
    docids: Vec<Option<u32>>,
}

impl<'a> Merging<'a> {
    /// Of `parts`, by where each passage of the merged part comes from: its
    /// part and its docid there.
    pub(super) fn new(parts: &[&'a Columns], origins: &[(usize, u32)]) -> Self {
        let mut inputs: Vec<Input<'a>> = parts
            .iter()
            .map(|&columns| {
                let terms: Box<dyn Iterator<Item = _>> = Box::new(columns.terms());
                let count = usize::try_from(columns.count).unwrap_or(0);
                Input {
                    terms: terms.peekable(),
                    docids: vec![None; count],
                }
            })
            .collect();
        for (docid, &(part, was)) in (0..).zip(origins) {
            let docids = inputs.get_mut(part).map(|input| &mut input.docids);
            let was = usize::try_from(was).ok();
            if let Some(place) = docids
                .zip(was)
                .and_then(|(docids, was)| docids.get_mut(was))
            {
                *place = Some(docid);
            }
        }
        Self { inputs }
    }

    /// The least term that is left, and its docids, if any passage that has
    /// it goes on.
    fn least(&mut self) -> Result<Option<Posted>, IndexError> {
        let mut next = Vec::with_capacity(self.inputs.len());
        for input in &mut self.inputs {
            if let Some(Err(error)) = input.terms.next_if(Result::is_err) {
                return Err(error);
            }
            if let Some(Ok((term, _))) = input.terms.peek() {
                next.push(term.clone());
            }
        }
        let Some(least) = next.into_iter().min() else {
            return Ok(None);
        };
        let mut docids = Vec::new();
        for input in &mut self.inputs {
            let same = |posted: &Result<Posted, IndexError>| {
                posted.as_ref().is_ok_and(|(term, _)| least.eq(term))
            };
            if let Some((_, had)) = input.terms.next_if(same).transpose()? {
                let new = |was: u32| *input.docids.get(usize::try_from(was).ok()?)?;
                docids.extend(had.into_iter().filter_map(new));
            }
        }
        docids.sort_unstable();
        Ok(Some((least, docids)))
    }
}

impl Iterator for Merging<'_> {
    type Item = Result<Posted, IndexError>;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            match self.least().transpose()? {
                Ok((_, docids)) if docids.is_empty() => {}
                posted => return Some(posted),
            }
        }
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
        let (term, docids) = posted?;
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

    use super::{Columns, Merging, Posted, write};
    use crate::index::error::IndexError;
    use crate::index::stored::{Section, Stored};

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
            .map(|(term, docids)| Ok((term.clone(), docids.clone())));
        write(&mut out, terms).unwrap_or_default();
        out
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
        ) {
            let columns = open(image(&terms)).unwrap();
            let read: Vec<Posted> = columns.terms().collect::<Result<_, _>>().unwrap();
            prop_assert_eq!(&read, &terms.clone().into_iter().collect::<Vec<_>>());
            let [start, end] = [from, from.saturating_add(len)].map(term);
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
            let read: Vec<Posted> = Merging::new(&[&one, &other], &origins)
                .collect::<Result<_, _>>()
                .unwrap();
            prop_assert_eq!(read, merged.into_iter().collect::<Vec<_>>());
        }

        #[test]
        fn any_bytes_open_or_fail(bytes in prop::collection::vec(any::<u8>(), 0..80)) {
            if let Ok(columns) = open(bytes) {
                let _terms: Vec<_> = columns.terms().collect();
            }
        }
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
