//! What a query read, for the shards to check as they commit what it
//! changes.

use std::collections::BTreeSet;

use oleaph_graph::{Finding, Gathered, GlobalVertexId, GraphRead, Roster, Sightings};

use crate::shards::Error;

/// The most that a query may read and change something: vertices listed,
/// reads of vertices and records. A shard does it all again before it
/// commits.
const MOST: usize = 1 << 16;

/// All that a query read as of its moment.
#[derive(Debug, Default)]
pub(super) struct Noted {
    /// How much it is, whatever was read twice counted twice.
    count: usize,
    gathered: Gathered,
    listed: Sightings,
    /// The vertices whose records were read.
    records: BTreeSet<GlobalVertexId>,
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

    /// Notes that what `vertices` keep beside them is read.
    pub(super) fn records(&mut self, vertices: &[GlobalVertexId]) -> Result<(), Error> {
        self.count(vertices.len())?;
        self.records.extend(vertices);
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

    /// The vertices whose records were read, and what tells whether the
    /// graph is as it was.
    pub(super) fn into_parts(self) -> Result<(BTreeSet<GlobalVertexId>, Sightings), Error> {
        let seen = self.gathered.sightings();
        let seen = seen.map_err(|error| Error::Failed(error.to_string()))?;
        Ok((self.records, seen.and(self.listed)))
    }
}

#[cfg(test)]
mod tests {
    use lara_graph::NodeId;
    use oleaph_graph::{Found, GlobalVertexId, GraphRead, Roster, Sightings, Vgp};

    use super::{MOST, Noted};
    use crate::shards::Error;

    fn vertex(node: u32) -> GlobalVertexId {
        GlobalVertexId::new(Vgp::new(1), NodeId::new(node))
    }

    #[test]
    fn all_that_was_read_is_told_once() {
        let mut noted = Noted::default();
        let read = GraphRead::Labels(vertex(1));
        let page = (
            Roster::new(None, Vgp::new(1)..=Vgp::new(2), 9),
            vec![vertex(1)],
        );
        for _ in 0..2 {
            noted
                .reads(vec![read], &[Ok(Found::Labels(vec![]))])
                .unwrap();
            noted.records(&[vertex(2), vertex(1)]).unwrap();
        }
        noted.lists(std::slice::from_ref(&page)).unwrap();
        let mut gathered = oleaph_graph::Gathered::default();
        gathered.note(read, Ok(Found::Labels(vec![])));
        let seen = gathered.sightings().unwrap();
        let seen = seen.and(Sightings::NONE.listing(page.0, &page.1));
        let records = [vertex(1), vertex(2)].into();
        assert_eq!(noted.into_parts(), Ok((records, seen)));
    }

    #[test]
    fn a_query_reads_no_more_than_the_shards_read_again() {
        let mut noted = Noted::default();
        let most: Vec<_> = (0..u32::try_from(MOST).unwrap()).map(vertex).collect();
        noted.records(&most).unwrap();
        noted.lists(&[]).unwrap();
        assert_eq!(noted.records(&[vertex(0)]), Err(Error::Overread));
    }
}
