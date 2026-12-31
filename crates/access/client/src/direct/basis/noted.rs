//! What a query read, for the shards to check as they commit what it
//! changes.

use std::collections::BTreeSet;

use oleaph_gql::RecordOf;
use oleaph_graph::{Finding, Gathered, GlobalVertexId, GraphRead, Roster, Sightings};
use oleaph_storage::Span;

use crate::direct::snapshot::swept::Entries;
use crate::shards::Error;

/// The most that a query may read and change something: vertices listed,
/// entries of indexes, reads of vertices and records. A shard does it all again before it
/// commits.
const MOST: usize = 1 << 16;

/// All that a query read as of its moment.
#[derive(Debug, Default)]
pub(super) struct Noted {
    /// How much it is, whatever was read twice counted twice.
    count: usize,
    gathered: Gathered,
    listed: Sightings,
    /// The keys that were read.
    keys: BTreeSet<Vec<u8>>,
    /// The spans of keys that were, each on one shard.
    spans: Vec<Span>,
}

/// What tells whether all is as a query read it.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Read {
    pub keys: BTreeSet<Vec<u8>>,
    /// Spans of keys, each on one shard as it was read.
    pub spans: Vec<Span>,
    /// The graph.
    pub seen: Sightings,
}

impl Noted {
    /// Counts `more`, unless that is too much.
    const fn count(&mut self, more: usize) -> Result<(), Error> {
        self.count = self.count.saturating_add(more);
        if self.count > MOST {
            Err(Error::Overread)
        } else {
            Ok(())
        }
    }

    /// Notes that `reads` found `found`, one each.
    pub(super) fn reads(&mut self, reads: Vec<GraphRead>, found: &[Finding]) -> Result<(), Error> {
        self.count(reads.len())?;
        for (read, finding) in reads.into_iter().zip(found) {
            self.gathered.note(read, finding.clone());
        }
        Ok(())
    }

    /// Notes that `records` are read.
    pub(super) fn records(&mut self, records: &[RecordOf]) -> Result<(), Error> {
        self.count(records.len())?;
        self.keys.extend(records.iter().map(RecordOf::key));
        Ok(())
    }

    /// Notes that `key` is read.
    pub(super) fn key(&mut self, key: &[u8]) -> Result<(), Error> {
        self.count(1)?;
        let _new = self.keys.insert(key.to_vec());
        Ok(())
    }

    /// Notes that the indexes held `entries`, and the marks beside them.
    pub(super) fn entries(&mut self, entries: &Entries) -> Result<(), Error> {
        self.keys.extend(entries.marks().cloned());
        for (span, held) in entries.pieces() {
            self.count(held.len().saturating_add(1))?;
            self.spans.push(span.clone());
        }
        Ok(())
    }

    /// Notes that nothing was in each of `spans`, all of which one shard holds.
    pub(super) fn bare(&mut self, spans: Vec<Span>) -> Result<(), Error> {
        self.count(spans.len())?;
        self.spans.extend(spans);
        Ok(())
    }

    /// Notes that each roster of `pages` found its vertices.
    pub(super) fn lists(&mut self, pages: &[(Roster, Vec<GlobalVertexId>)]) -> Result<(), Error> {
        for (roster, page) in pages {
            self.count(page.len())?;
            let listed = std::mem::take(&mut self.listed);
            self.listed = listed.listing(*roster, page);
        }
        Ok(())
    }

    /// All of it.
    pub(super) fn into_read(self) -> Result<Read, Error> {
        let seen = self.gathered.sightings();
        let seen = seen.map_err(|error| Error::Failed(error.to_string()))?;
        Ok(Read {
            keys: self.keys,
            spans: self.spans,
            seen: seen.and(self.listed),
        })
    }
}

#[cfg(test)]
mod tests {
    use lara_graph::NodeId;
    use oleaph_gql::Mark;
    use oleaph_graph::{Found, GlobalVertexId, GraphRead, Roster, Sightings, Vgp};
    use oleaph_storage::{End, Span};

    use super::{Entries, MOST, Noted, Read, RecordOf};
    use crate::shards::Error;

    fn vertex(node: u32) -> GlobalVertexId {
        GlobalVertexId::new(Vgp::new(1), NodeId::new(node))
    }

    fn record(node: u32) -> RecordOf {
        RecordOf::vertex(vertex(node))
    }

    #[test]
    fn all_that_was_read_is_told_once() {
        let mut noted = Noted::default();
        let read = GraphRead::Labels(vertex(1));
        let page = (
            Roster::new(None, Vgp::new(1)..=Vgp::new(2), 9),
            vec![vertex(1)],
        );
        let span = Span::new("a", End::Unbounded).unwrap();
        let entries = Entries::new(
            [(Mark::read_key(), None)].into(),
            vec![vec![(span.clone(), Vec::new())]],
        );
        for _ in 0..2 {
            noted
                .reads(vec![read], &[Ok(Found::Labels(vec![]))])
                .unwrap();
            noted.records(&[record(2), record(1)]).unwrap();
            noted.entries(&entries).unwrap();
        }
        noted.lists(std::slice::from_ref(&page)).unwrap();
        let mut gathered = oleaph_graph::Gathered::default();
        gathered.note(read, Ok(Found::Labels(vec![])));
        let seen = gathered.sightings().unwrap();
        let seen = seen.and(Sightings::NONE.listing(page.0, &page.1));
        let keys = [record(1).key(), record(2).key(), Mark::read_key()].into();
        let spans = vec![span; 2];
        assert_eq!(noted.into_read(), Ok(Read { keys, spans, seen }));
    }

    #[test]
    fn a_query_reads_no_more_than_the_shards_read_again() {
        let mut noted = Noted::default();
        let most: Vec<_> = (0..u32::try_from(MOST).unwrap()).map(record).collect();
        noted.records(&most).unwrap();
        noted.lists(&[]).unwrap();
        assert_eq!(noted.records(&[record(0)]), Err(Error::Overread));
        let span = Span::new("a", End::Unbounded).unwrap();
        let entries = Entries::new([].into(), vec![vec![(span, Vec::new())]]);
        assert_eq!(noted.entries(&entries), Err(Error::Overread));
        let bare = Span::new("a", End::Unbounded).unwrap();
        assert_eq!(noted.bare(vec![bare]), Err(Error::Overread));
    }
}
