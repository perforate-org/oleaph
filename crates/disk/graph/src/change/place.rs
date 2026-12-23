//! Where a new vertex goes: beside its neighbors, while there is room.

use std::collections::{BTreeMap, BTreeSet};

use oleaph_codec::{DecodeError, Reader};

use crate::id::Vgp;

/// The bytes of a partition that takes no more vertices for the sake of
/// their neighbors: a quarter of what a shard in memory holds before it
/// splits, as a shard splits between its partitions, never in one.
const FULL: u32 = 32 << 20;

/// The bits by which the number of a partition close to another differs
/// from it: 64 of them stay together when a shard splits, nearly always.
const CLOSE: u16 = 0x3f;

/// The bytes under which a partition takes any vertex, before a finer choice
/// of partition is made: a dozen times what one takes with a vertex or two,
/// each of which is laid out in pages of its own kind.
const ROOMY: u64 = 1 << 20;

/// The low bits of a drawn partition's number that are left out at first,
/// then fewer: 64 partitions take the vertices that go anywhere, evenly
/// apart so that a shard splits between them, then, once those are
/// [`ROOMY`], 256, 1,024, 4,096 and all.
const COARSE: [u16; 4] = [0xff, 0x3f, 0x0f, 0x03];

/// How many neighbors in it a full partition would weigh as much as: one
/// that fills up is worth less, so a community larger than a partition
/// starts its next before the last is full.
///
/// On made graphs of communities of all sizes, whose vertices came at
/// random or a community at a time, 2 to 4 cut about as few edges as any
/// weight; 16 and more cut more, and kept no partition near full.
const WEIGHT: i128 = 4;

/// Where a new vertex may go: the partitions of its neighbors, each with
/// how many it holds, and the one it goes to when none is worth it.
///
/// The replicas choose among them as they add the vertex, by how large each
/// is then, so they choose alike, and whoever adds it
/// need not ask first. A partition's worth is the neighbors it holds, less
/// how full it is: the streaming partitioner Fennel (Tsourakakis et al.,
/// 2014).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place {
    otherwise: Vgp,
    /// Those that go before `otherwise` while they have room, ascending.
    coarser: Vec<Vgp>,
    near: BTreeMap<Vgp, u32>,
}

/// A vertex goes to that partition, whatever it holds.
impl From<Vgp> for Place {
    fn from(vgp: Vgp) -> Self {
        Self::near([], vgp)
    }
}

impl Place {
    /// Near the neighbors in `partitions`, one for each neighbor, or in
    /// `otherwise`.
    pub fn near(partitions: impl IntoIterator<Item = Vgp>, otherwise: Vgp) -> Self {
        let mut near = BTreeMap::<Vgp, u32>::new();
        for vgp in partitions {
            let held = near.entry(vgp).or_default();
            *held = held.saturating_add(1);
        }
        Self {
            otherwise,
            coarser: Vec::new(),
            near,
        }
    }

    /// Anywhere: `drawn`, drawn at random, says where of the partitions the
    /// shard holds, as `holds` tells.
    ///
    /// Few partitions are opened while the graph is small, as each takes
    /// memory of its own however little it holds, and four times as many
    /// whenever those are full enough.
    #[must_use]
    pub fn anywhere(drawn: Vgp, holds: impl Fn(Vgp) -> bool) -> Self {
        let coarser = COARSE.iter().map(|low| Vgp::new(drawn.get() & !low));
        let mut coarser: Vec<_> = coarser.filter(|vgp| *vgp != drawn && holds(*vgp)).collect();
        coarser.dedup();
        Self {
            otherwise: drawn,
            coarser,
            near: BTreeMap::new(),
        }
    }

    /// Near the neighbors in `partitions`, one for each neighbor, or, when
    /// none of these is worth it, in one close to that of the most of them,
    /// so that a community that outgrows a partition stays on its shard:
    /// `drawn`, drawn at random, says which, and `holds` whether the shard
    /// holds one. `None` without neighbors.
    #[must_use]
    pub fn among(
        partitions: impl IntoIterator<Item = Vgp>,
        drawn: Vgp,
        holds: impl Fn(Vgp) -> bool,
    ) -> Option<Self> {
        let Self { near, .. } = Self::near(partitions, drawn);
        let (&busiest, _) = near.iter().max_by_key(|(_, count)| **count)?;
        let close = Vgp::new(busiest.get() ^ (drawn.get() & CLOSE));
        let otherwise = if holds(close) { close } else { busiest };
        Some(Self {
            otherwise,
            coarser: Vec::new(),
            near,
        })
    }

    /// The one it goes to when none of its neighbors' is worth it, whatever
    /// these hold.
    #[must_use]
    pub fn around(self) -> Self {
        Self::from(self.otherwise)
    }

    /// Every partition it may choose, each once, ascending.
    pub(crate) fn vgps(&self) -> impl Iterator<Item = Vgp> + use<> {
        let near = self.near.keys().chain(&self.coarser).copied();
        let vgps: BTreeSet<Vgp> = near.chain([self.otherwise]).collect();
        vgps.into_iter()
    }

    /// The partition the vertex goes to, when each takes `bytes`: the one
    /// worth the most, the first of those worth as much, one with a
    /// neighbor before the one without.
    ///
    /// # Errors
    ///
    /// The first `bytes` gives.
    pub(crate) fn choose<E>(&self, bytes: impl Fn(Vgp) -> Result<u64, E>) -> Result<Vgp, E> {
        // In neighbors times FULL, so that it is whole.
        let worth = |neighbors: u32, taken: u64| {
            let held = i128::from(neighbors).saturating_mul(i128::from(FULL));
            held.saturating_sub(WEIGHT.saturating_mul(i128::from(taken)))
        };
        let mut best: Option<(i128, Vgp)> = None;
        for (&vgp, &neighbors) in &self.near {
            let taken = bytes(vgp)?;
            let worth = worth(neighbors, taken);
            if taken < u64::from(FULL) && best.is_none_or(|(most, _)| worth > most) {
                best = Some((worth, vgp));
            }
        }
        let otherwise = self.roomy(&bytes)?;
        let least = worth(0, bytes(otherwise)?);
        let best = best.filter(|(most, _)| *most >= least);
        Ok(best.map_or(otherwise, |(_, vgp)| vgp))
    }

    /// The first that is [`ROOMY`] of those that go before the one the
    /// vertex goes to otherwise, or that one.
    fn roomy<E>(&self, bytes: impl Fn(Vgp) -> Result<u64, E>) -> Result<Vgp, E> {
        for &vgp in &self.coarser {
            if bytes(vgp)? < ROOMY {
                return Ok(vgp);
            }
        }
        Ok(self.otherwise)
    }

    /// Appends `otherwise u16 | count u8 | (vgp u16) * count`, the coarser
    /// ascending, all before `otherwise`, then `count u16 | (vgp u16 |
    /// neighbors u32) * count`, the partitions ascending.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.otherwise.get().to_le_bytes());
        let coarser = u8::try_from(self.coarser.len()).unwrap_or(u8::MAX);
        out.push(coarser);
        for vgp in self.coarser.iter().take(usize::from(coarser)) {
            out.extend_from_slice(&vgp.get().to_le_bytes());
        }
        // One more than a `u16` counts would name every partition; the last
        // is left out then.
        let count = u16::try_from(self.near.len()).unwrap_or(u16::MAX);
        out.extend_from_slice(&count.to_le_bytes());
        for (vgp, neighbors) in self.near.iter().take(usize::from(count)) {
            out.extend_from_slice(&vgp.get().to_le_bytes());
            out.extend_from_slice(&neighbors.to_le_bytes());
        }
    }

    /// Takes one, as [`Place::encode`] wrote it, off the front of `reader`.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let otherwise = Vgp::new(reader.read::<u16>()?);
        let coarser = (0..reader.read::<u8>()?)
            .map(|_| Ok(Vgp::new(reader.read::<u16>()?)))
            .collect::<Result<Vec<_>, DecodeError>>()?;
        let ascending = coarser.iter().is_sorted_by(|a, b| a < b);
        if !ascending || coarser.last().is_some_and(|last| *last >= otherwise) {
            return Err(DecodeError::Invalid);
        }
        let mut near = BTreeMap::new();
        for _ in 0..reader.read::<u16>()? {
            let vgp = Vgp::new(reader.read::<u16>()?);
            let neighbors = reader.read::<u32>()?;
            let after = near.last_key_value().is_none_or(|(last, _)| *last < vgp);
            if !after || neighbors == 0 {
                return Err(DecodeError::Invalid);
            }
            let _none = near.insert(vgp, neighbors);
        }
        Ok(Self {
            otherwise,
            coarser,
            near,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::convert::Infallible;

    use super::*;

    const FULL_BYTES: u64 = 32 << 20;

    /// Where a vertex goes with a neighbor in each of `near`, or else to
    /// partition 9, when the partitions take `bytes` and others nothing.
    fn chosen(near: &[u16], bytes: &[(u16, u64)]) -> u16 {
        let place = Place::near(near.iter().copied().map(Vgp::new), Vgp::new(9));
        let bytes: BTreeMap<u16, u64> = bytes.iter().copied().collect();
        choose(&place, |vgp| bytes.get(&vgp.get()).copied().unwrap_or(0))
    }

    fn choose(place: &Place, bytes: impl Fn(Vgp) -> u64) -> u16 {
        let Ok(vgp) = place.choose(|vgp| Ok::<_, Infallible>(bytes(vgp)));
        vgp.get()
    }

    #[test]
    fn a_vertex_goes_where_most_of_its_neighbors_are() {
        assert_eq!(chosen(&[], &[]), 9, "it has none");
        assert_eq!(chosen(&[3], &[]), 3, "one");
        assert_eq!(chosen(&[3, 5, 5], &[]), 5, "more of them");
        assert_eq!(chosen(&[5, 3], &[]), 3, "the first of as many");
        assert_eq!(chosen(&[9, 3, 9], &[]), 9, "where it goes otherwise");
    }

    #[test]
    fn a_partition_is_worth_less_the_fuller_it_is() {
        let quarter = FULL_BYTES.div_euclid(4);
        assert_eq!(chosen(&[3], &[(3, quarter)]), 3, "as much as an empty one");
        assert_eq!(chosen(&[3], &[(3, quarter + 1)]), 9, "less");
        assert_eq!(
            chosen(&[3], &[(3, quarter + 1), (9, 1)]),
            3,
            "than one that fills up too"
        );
        assert_eq!(chosen(&[3, 3], &[(3, quarter + 1)]), 3, "for two neighbors");
        assert_eq!(
            chosen(&[3, 3, 5], &[(3, quarter + 1)]),
            5,
            "one neighbor in an empty one"
        );
    }

    #[test]
    fn a_full_partition_takes_no_vertex_for_its_neighbors() {
        let many = [3; 100];
        assert_eq!(chosen(&many, &[(3, FULL_BYTES - 1)]), 3, "nearly full");
        assert_eq!(chosen(&many, &[(3, FULL_BYTES)]), 9, "full");
        assert_eq!(
            chosen(&many, &[(3, FULL_BYTES), (9, 2 * FULL_BYTES)]),
            9,
            "wherever else it goes"
        );
    }

    #[test]
    fn a_community_that_outgrows_its_partition_goes_close_by() {
        let among = |near: &[u16], drawn: u16, holds: fn(u16) -> bool| {
            let near = near.iter().copied().map(Vgp::new);
            let place = Place::among(near, Vgp::new(drawn), |vgp| holds(vgp.get()))?;
            let full = |vgp: Vgp| if vgp.get() < 200 { FULL_BYTES } else { 0 };
            Some((choose(&place, |_| 0), choose(&place, full)))
        };
        let near = [100, 0x96, 0x96];
        assert_eq!(among(&[], 7, |_| true), None, "it has none");
        assert_eq!(
            among(&near, 0x0ff0, |_| true),
            Some((0x96, 0x96 ^ 0x30)),
            "the 64 that stay together when a shard splits"
        );
        assert_eq!(
            among(&near, 0x0ff0, |vgp| vgp == 0x96),
            Some((0x96, 0x96)),
            "the shard holds no other"
        );
        let near = near.map(Vgp::new);
        let place = Place::among(near, Vgp::new(0x0ff0), |_| true).unwrap();
        assert_eq!(choose(&place.around(), |_| 0), 0x96 ^ 0x30, "with room");
    }

    #[test]
    fn it_names_each_partition_it_may_choose_once() {
        let vgps = |near: &[u16]| -> Vec<u16> {
            Place::near(near.iter().copied().map(Vgp::new), Vgp::new(9))
                .vgps()
                .map(Vgp::get)
                .collect()
        };
        assert_eq!(vgps(&[]), [9]);
        assert_eq!(vgps(&[12, 3, 12]), [3, 9, 12], "in order");
        assert_eq!(vgps(&[9, 3]), [3, 9], "the other among them");
        assert_eq!(Place::from(Vgp::new(9)), Place::near([], Vgp::new(9)));
    }

    #[test]
    fn a_vertex_that_goes_anywhere_opens_few_partitions_at_first() {
        let drawn = Vgp::new(0x2fff);
        let place = Place::anywhere(drawn, |_| true);
        let full = |under: u16| {
            choose(
                &place,
                |vgp| if vgp.get() < under { ROOMY } else { ROOMY - 1 },
            )
        };
        assert_eq!(full(0), 0x2f00, "one of 64");
        assert_eq!(full(0x2f01), 0x2fc0, "of 256");
        assert_eq!(full(0x2fc1), 0x2ff0, "of 1,024");
        assert_eq!(full(0x2ff1), 0x2ffc, "of 4,096");
        assert_eq!(full(0x2ffd), 0x2fff, "of all");
        assert_eq!(full(0x3000), 0x2fff, "whatever that one holds");
        assert_eq!(
            place.vgps().map(Vgp::get).collect::<Vec<_>>(),
            [0x2f00, 0x2fc0, 0x2ff0, 0x2ffc, 0x2fff],
            "those it may choose"
        );
        let held = Place::anywhere(drawn, |vgp| vgp.get() > 0x2fd0);
        assert_eq!(choose(&held, |_| 0), 0x2ff0, "the coarsest the shard holds");
        assert_eq!(
            Place::anywhere(Vgp::new(0x2f00), |_| true),
            Place::from(Vgp::new(0x2f00)),
            "none is coarser"
        );
        assert_eq!(
            Place::anywhere(Vgp::new(0x2f01), |_| true).coarser,
            [Vgp::new(0x2f00)],
            "each once"
        );
    }

    #[test]
    fn it_reads_back_as_written() {
        let near = Place::near([3, 5, 5].map(Vgp::new), Vgp::new(9));
        for place in [near, Place::anywhere(Vgp::new(0x2fff), |_| true)] {
            let mut out = Vec::new();
            place.encode(&mut out);
            assert_eq!(Place::decode(&mut Reader::new(&out)), Ok(place));
        }
    }

    #[test]
    fn malformed_places_are_refused() {
        let coarse = |coarser: &[u8]| {
            let mut out = vec![9, 0, u8::try_from(coarser.len()).unwrap()];
            out.extend(coarser.iter().flat_map(|vgp| [*vgp, 0]));
            out.extend([0, 0]);
            Place::decode(&mut Reader::new(&out)).is_ok()
        };
        assert!(coarse(&[4, 8]), "coarser ones, ascending");
        assert!(!coarse(&[8, 4]), "out of order");
        assert!(!coarse(&[4, 4]), "twice");
        assert!(!coarse(&[8, 9]), "not before the one drawn");

        let encoded = |near: &[(u16, u32)]| {
            let mut out = vec![9, 0, 0];
            out.extend_from_slice(&u16::try_from(near.len()).unwrap().to_le_bytes());
            for (vgp, neighbors) in near {
                out.extend_from_slice(&vgp.to_le_bytes());
                out.extend_from_slice(&neighbors.to_le_bytes());
            }
            out
        };
        let decode = |bytes: &[u8]| Place::decode(&mut Reader::new(bytes));
        let two = Place::near([3, 5, 5].map(Vgp::new), Vgp::new(9));
        assert_eq!(decode(&encoded(&[(3, 1), (5, 2)])), Ok(two), "valid");
        for (near, what) in [
            (&[(5, 1), (3, 1)][..], "out of order"),
            (&[(3, 1), (3, 1)], "twice"),
            (&[(3, 0)], "without a neighbor"),
        ] {
            assert_eq!(decode(&encoded(near)), Err(DecodeError::Invalid), "{what}");
        }
    }
}
