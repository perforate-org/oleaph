//! What reads of a graph found, kept apart from it, for a run away from the
//! shards that hold it.
//!
//! ```text
//! gathered = u32(count) (read | finding)* | u32(count) (roster | listed)*
//! listed = u32(count) (vertex u64)*
//! ```
//!
//! The reads are in the order of their bytes, the rosters in that of their
//! labels and first vertices.

use std::collections::BTreeMap;
use std::num::TryFromIntError;
use std::ops::RangeInclusive;

use oleaph_codec::{DecodeError, Reader};

use crate::change::seen::Sightings;
use crate::found::{self, Finding, TooMany};
use crate::id::{GlobalVertexId, Vgp};
use crate::read::{GraphRead, Roster};

/// Reads, each with what it found.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Gathered {
    /// By the read's bytes.
    found: BTreeMap<Vec<u8>, (GraphRead, Finding)>,
    /// The vertices rosters found, by where each starts.
    listed: BTreeMap<(Option<u16>, GlobalVertexId), Page>,
}

/// A roster, and the vertices it found.
type Page = (Roster, Vec<GlobalVertexId>);

impl Gathered {
    /// Notes that `read` found `finding`.
    pub fn note(&mut self, read: GraphRead, finding: Finding) {
        let _before = self.found.insert(read.key(), (read, finding));
    }

    /// What `read` found, if it was made.
    #[must_use]
    pub fn get(&self, read: &GraphRead) -> Option<&Finding> {
        let (_, finding) = self.found.get(&read.key())?;
        Some(finding)
    }

    /// Notes that `roster` found `listed`.
    pub fn note_listed(&mut self, roster: Roster, listed: Vec<GlobalVertexId>) {
        let _before = self.listed.insert(roster.start(), (roster, listed));
    }

    /// Whether one that starts where `roster` does was made.
    #[must_use]
    pub fn has_listed(&self, roster: &Roster) -> bool {
        self.listed.contains_key(&roster.start())
    }

    /// All that `roster` finds, and what it leaves for more of its kind, as
    /// those made found it: `None` when that is more than `limit`.
    ///
    /// # Errors
    ///
    /// The roster to make first, which may end earlier.
    pub(crate) fn list(
        &self,
        roster: Roster,
        limit: usize,
    ) -> Result<Option<Vec<GlobalVertexId>>, Roster> {
        let mut listed = Vec::new();
        let mut next = Some(roster);
        while let Some(left) = next {
            let (page, found) = self.listed.get(&left.start()).ok_or(left)?;
            next = left.after(page, found);
            listed.extend_from_slice(found);
            if listed.len() > limit {
                return Ok(None);
            }
        }
        Ok(Some(listed))
    }

    /// The partitions of each roster made.
    pub fn listed(&self) -> impl Iterator<Item = RangeInclusive<Vgp>> + '_ {
        self.listed.values().map(|(roster, _)| roster.partitions())
    }

    /// The reads made.
    pub fn reads(&self) -> impl Iterator<Item = &GraphRead> {
        self.found.values().map(|(read, _)| read)
    }

    /// A sighting of each read of a vertex and of each roster. What room a
    /// partition has says only where a vertex goes, and its number tells
    /// whether that stands.
    ///
    /// # Errors
    ///
    /// [`TooMany`] when one found more than a `u32` counts.
    pub fn sightings(&self) -> Result<Sightings, TooMany> {
        let found = self.found.values();
        let mut found = found.filter(|(read, _)| read.vertex().is_some());
        let seen = found.try_fold(Sightings::NONE, |seen, (read, finding)| {
            seen.finding(*read, finding)
        })?;
        let listed = self.listed.values();
        Ok(listed.fold(seen, |seen, (roster, listed)| seen.listing(*roster, listed)))
    }

    /// Those of partitions that `holds` says are all held.
    #[must_use]
    pub fn within(&self, holds: impl Fn(RangeInclusive<Vgp>) -> bool) -> Self {
        let held = self.found.iter();
        let held = held.filter(|(_, (read, _))| holds(read.vgp()..=read.vgp()));
        let listed = self.listed.iter();
        let listed = listed.filter(|(_, (roster, _))| holds(roster.partitions()));
        Self {
            found: held.map(|(key, of)| (key.clone(), of.clone())).collect(),
            listed: listed.map(|(start, page)| (*start, page.clone())).collect(),
        }
    }

    /// Appends them as the module docs write them.
    ///
    /// # Errors
    ///
    /// When there are more than a `u32` counts, of reads or of what one
    /// found.
    pub fn encode(&self, out: &mut Vec<u8>) -> Result<(), TooMany> {
        put_count(out, self.found.len())?;
        for (read, (_, finding)) in &self.found {
            out.extend_from_slice(read);
            found::encode(finding, out)?;
        }
        put_count(out, self.listed.len())?;
        for (roster, listed) in self.listed.values() {
            roster.encode(out);
            put_count(out, listed.len())?;
            for vertex in listed {
                out.extend_from_slice(&vertex.to_bits().to_le_bytes());
            }
        }
        Ok(())
    }

    /// Takes them off the front of `reader`.
    ///
    /// # Errors
    ///
    /// As [`GraphRead::decode`], [`found::decode`] and [`Roster::decode`],
    /// and [`DecodeError::Invalid`] when they are out of order.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let mut gathered = Self::default();
        for _ in 0..reader.read::<u32>()? {
            let read = GraphRead::decode(reader)?;
            let key = read.key();
            let last = gathered.found.last_key_value();
            if last.is_some_and(|(last, _)| *last >= key) {
                return Err(DecodeError::Invalid);
            }
            let _new = gathered.found.insert(key, (read, found::decode(reader)?));
        }
        for _ in 0..reader.read::<u32>()? {
            let roster = Roster::decode(reader)?;
            let last = gathered.listed.last_key_value();
            if last.is_some_and(|(last, _)| *last >= roster.start()) {
                return Err(DecodeError::Invalid);
            }
            let count = reader.read::<u32>()?;
            let listed = (0..count).map(|_| GlobalVertexId::decode(reader));
            let listed = listed.collect::<Result<_, _>>()?;
            gathered.note_listed(roster, listed);
        }
        Ok(gathered)
    }
}

/// Appends `count`, of what comes next.
fn put_count(out: &mut Vec<u8>, count: usize) -> Result<(), TooMany> {
    let count = u32::try_from(count).map_err(|_: TryFromIntError| TooMany)?;
    out.extend_from_slice(&count.to_le_bytes());
    Ok(())
}

#[cfg(test)]
mod tests {
    use lara_graph::{NodeId, NodeLabel};
    use oleaph_codec::{DecodeError, Reader};

    use super::Gathered;
    use crate::change::seen::Sightings;
    use crate::found::Found;
    use crate::id::{GlobalVertexId, Vgp};
    use crate::read::{GraphRead, Roster};

    fn vertex(vgp: u16, node: u32) -> GlobalVertexId {
        GlobalVertexId::new(Vgp::new(vgp), NodeId::new(node))
    }

    /// The first two vertices of partitions `first` to `last`.
    fn roster(first: u16, last: u16) -> Roster {
        Roster::new(None, Vgp::new(first)..=Vgp::new(last), 2)
    }

    fn listing(pages: &[(Roster, &[GlobalVertexId])]) -> Gathered {
        let mut listing = Gathered::default();
        for (page, listed) in pages {
            listing.note_listed(*page, listed.to_vec());
        }
        listing
    }

    /// The read of the labels of a vertex in `vgp`, which has none.
    fn read(vgp: u16) -> GraphRead {
        GraphRead::Labels(vertex(vgp, 1))
    }

    fn gathered(vgps: &[u16]) -> Gathered {
        let mut gathered = Gathered::default();
        for vgp in vgps {
            gathered.note(read(*vgp), Ok(Found::Labels(Vec::new())));
        }
        gathered
    }

    fn bytes(gathered: &Gathered) -> Vec<u8> {
        let mut out = Vec::new();
        gathered.encode(&mut out).unwrap();
        out
    }

    #[test]
    fn what_was_gathered_comes_back_as_it_went() {
        let mut all = gathered(&[2, 1]);
        all.note_listed(roster(1, 2), vec![vertex(1, 4)]);
        all.note_listed(roster(4, 4), Vec::new());
        assert_eq!(all.get(&read(2)), Some(&Ok(Found::Labels(Vec::new()))));
        assert_eq!(all.get(&read(3)), None);
        let bytes = bytes(&all);
        assert_eq!(Gathered::decode(&mut Reader::new(&bytes)), Ok(all));
    }

    #[test]
    fn reads_out_of_order_are_no_gathered_ones() {
        let decoded = |[one, two]: [&Vec<u8>; 2], (before, after): (&[u8], &[u8])| {
            let bytes = [before, &2_u32.to_le_bytes(), one, two, after].concat();
            Gathered::decode(&mut Reader::new(&bytes)).map(|_| ())
        };
        let none = 0_u32.to_le_bytes();
        // The other count comes after the reads, and before the rosters.
        let [one, two] = [1, 2].map(|vgp| {
            let read = bytes(&gathered(&[vgp])).split_off(4);
            read.strip_suffix(&none).unwrap().to_vec()
        });
        let reads = |parts| decoded(parts, (&[], &none));
        assert_eq!(reads([&one, &two]), Ok(()));
        assert_eq!(reads([&two, &one]), Err(DecodeError::Invalid));
        assert_eq!(reads([&one, &one]), Err(DecodeError::Invalid));
        let [first, second] = [1, 2].map(|vgp| {
            let page: &[_] = &[vertex(vgp, 0)];
            bytes(&listing(&[(roster(vgp, 3), page)])).split_off(8)
        });
        let rosters = |parts| decoded(parts, (&none, &[]));
        assert_eq!(rosters([&first, &second]), Ok(()));
        assert_eq!(rosters([&second, &first]), Err(DecodeError::Invalid));
        assert_eq!(rosters([&first, &first]), Err(DecodeError::Invalid));
    }

    #[test]
    fn a_roster_goes_on_where_the_pages_end() {
        let of = |nodes: &[(u16, u32)]| -> Vec<_> {
            nodes
                .iter()
                .map(|(vgp, node)| vertex(*vgp, *node))
                .collect()
        };
        let all = roster(1, 9);
        // One shard holds partitions 1 to 4, the next the rest.
        let near = roster(1, 4);
        let mut listing = listing(&[(near, &of(&[(1, 0), (2, 5)]))]);
        let past = near.rest(&of(&[(1, 0), (2, 5)])).unwrap();
        let lacks = listing.list(all, 9).unwrap_err();
        assert_eq!(lacks.vertices(), vertex(2, 6)..=vertex(9, u32::MAX));
        assert!(listing.has_listed(&near) && !listing.has_listed(&past));
        listing.note_listed(past, of(&[(4, 1)]));
        let further = listing.list(all, 9);
        assert_eq!(further, Err(roster(5, 9)), "of the other shard");
        listing.note_listed(roster(5, 9), of(&[(7, 0)]));
        let whole = of(&[(1, 0), (2, 5), (4, 1), (7, 0)]);
        assert_eq!(listing.list(all, 4), Ok(Some(whole)));
        assert_eq!(listing.list(all, 3), Ok(None), "more than asked for");
        let other = Roster::new(Some(NodeLabel::new(1)), all.partitions(), 2);
        assert_eq!(listing.list(other, 9), Err(other), "of another label");
        let partitions: Vec<_> = listing.listed().collect();
        let held = [(1, 4), (2, 4), (5, 9)];
        assert_eq!(
            partitions,
            held.map(|(first, last)| roster(first, last).partitions())
        );
    }

    #[test]
    fn a_shard_is_told_what_was_gathered_of_its_partitions() {
        let one = Vgp::new(1);
        let of_one = gathered(&[1, 2]).within(|vgps| vgps == (one..=one));
        assert_eq!(of_one, gathered(&[1]));
        let pages = [roster(1, 1), roster(2, 3)].map(|page| (page, &[][..]));
        let listed_of_one = listing(&pages).within(|vgps| vgps == (one..=one));
        assert_eq!(listed_of_one, listing(&pages[..1]));
    }

    #[test]
    fn sightings_of_both_are_those_of_each() {
        let seen = |vgps: &[u16]| gathered(vgps).sightings().unwrap();
        assert_eq!(seen(&[1]).and(seen(&[2])), seen(&[1, 2]));
        assert_eq!(seen(&[1]).and(Sightings::NONE), seen(&[1]));
        let listed = listing(&[(roster(1, 2), &[vertex(1, 0)])]);
        let sighting = Sightings::NONE.listing(roster(1, 2), &[vertex(1, 0)]);
        assert_eq!(listed.sightings(), Ok(sighting));
    }
}
