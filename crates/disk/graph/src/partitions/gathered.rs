//! What reads of a graph found, kept apart from it, for a run away from the
//! shards that hold it.
//!
//! ```text
//! gathered = u32(count) (read | finding)*, by the reads' bytes
//! ```

use std::collections::BTreeMap;
use std::num::TryFromIntError;

use oleaph_codec::{DecodeError, Reader};

use crate::change::seen::Sightings;
use crate::found::{self, Finding, TooMany};
use crate::id::Vgp;
use crate::read::GraphRead;

/// Reads, each with what it found.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Gathered {
    /// By the read's bytes.
    found: BTreeMap<Vec<u8>, (GraphRead, Finding)>,
}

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

    /// The reads made.
    pub fn reads(&self) -> impl Iterator<Item = &GraphRead> {
        self.found.values().map(|(read, _)| read)
    }

    /// A sighting of each read of a vertex. What room a partition has says
    /// only where a vertex goes, and its number tells whether that stands.
    ///
    /// # Errors
    ///
    /// [`TooMany`] when one found more than a `u32` counts.
    pub fn sightings(&self) -> Result<Sightings, TooMany> {
        let found = self.found.values();
        let mut found = found.filter(|(read, _)| read.vertex().is_some());
        found.try_fold(Sightings::NONE, |seen, (read, finding)| {
            seen.finding(*read, finding)
        })
    }

    /// Those of partitions `holds` says.
    #[must_use]
    pub fn within(&self, holds: impl Fn(Vgp) -> bool) -> Self {
        let held = self.found.iter().filter(|(_, (read, _))| holds(read.vgp()));
        Self {
            found: held.map(|(key, of)| (key.clone(), of.clone())).collect(),
        }
    }

    /// Appends them as the module docs write them.
    ///
    /// # Errors
    ///
    /// When there are more than a `u32` counts, of reads or of what one
    /// found.
    pub fn encode(&self, out: &mut Vec<u8>) -> Result<(), TooMany> {
        let count = u32::try_from(self.found.len()).map_err(|_: TryFromIntError| TooMany)?;
        out.extend_from_slice(&count.to_le_bytes());
        for (read, (_, finding)) in &self.found {
            out.extend_from_slice(read);
            found::encode(finding, out)?;
        }
        Ok(())
    }

    /// Takes them off the front of `reader`.
    ///
    /// # Errors
    ///
    /// As [`GraphRead::decode`] and [`found::decode`], and
    /// [`DecodeError::Invalid`] when the reads are out of order.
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
        Ok(gathered)
    }
}

#[cfg(test)]
mod tests {
    use lara_graph::NodeId;
    use oleaph_codec::{DecodeError, Reader};

    use super::Gathered;
    use crate::change::seen::Sightings;
    use crate::found::Found;
    use crate::id::{GlobalVertexId, Vgp};
    use crate::read::GraphRead;

    /// The read of the labels of a vertex in `vgp`, which has none.
    fn read(vgp: u16) -> GraphRead {
        GraphRead::Labels(GlobalVertexId::new(Vgp::new(vgp), NodeId::new(1)))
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
        let all = gathered(&[2, 1]);
        assert_eq!(all.get(&read(2)), Some(&Ok(Found::Labels(Vec::new()))));
        assert_eq!(all.get(&read(3)), None);
        let bytes = bytes(&all);
        assert_eq!(Gathered::decode(&mut Reader::new(&bytes)), Ok(all));
    }

    #[test]
    fn reads_out_of_order_are_no_gathered_ones() {
        let [one, two] = [1, 2].map(|vgp| bytes(&gathered(&[vgp])).split_off(4));
        for parts in [[&two, &one], [&one, &one]] {
            let bytes = [&2_u32.to_le_bytes(), &**parts[0], &**parts[1]].concat();
            let decoded = Gathered::decode(&mut Reader::new(&bytes));
            assert_eq!(decoded, Err(DecodeError::Invalid));
        }
    }

    #[test]
    fn a_shard_is_told_what_was_gathered_of_its_partitions() {
        let of_one = gathered(&[1, 2]).within(|vgp| vgp == Vgp::new(1));
        assert_eq!(of_one, gathered(&[1]));
    }

    #[test]
    fn sightings_of_both_are_those_of_each() {
        let seen = |vgps: &[u16]| gathered(vgps).sightings().unwrap();
        assert_eq!(seen(&[1]).and(seen(&[2])), seen(&[1, 2]));
        assert_eq!(seen(&[1]).and(Sightings::NONE), seen(&[1]));
    }
}
