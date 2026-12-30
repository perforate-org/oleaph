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
const CLOSE: u32 = 0x3f;

/// The bytes under which a partition takes any vertex, before a finer choice
/// of partition is made: a dozen times what one takes with a vertex or two,
/// each of which is laid out in pages of its own kind.
const ROOMY: u64 = 1 << 20;

/// The low bits of a drawn partition's number that are left out at first,
/// then fewer: one partition takes the vertices that go anywhere, then, once
/// those open are [`ROOMY`], 4, 16, 64, 256, 1,024 and 4,096, evenly apart so
/// that a shard splits between them, and [`FINEST`] in the end.
///
/// An edge between two partitions is kept in both, with a node in each that
/// stands for the vertex in the other: a graph of a million edges between
/// 100,000 vertices takes 14 MiB in one partition, 37 in 4 and 129 in 64, and
/// four times as long to add as in one.
const COARSE: [u32; 7] = [
    0x1f_ffff, 0x07_ffff, 0x01_ffff, 0x7fff, 0x1fff, 0x07ff, 0x01ff,
];

/// The low bits that are left out in the end: 16,384 partitions take the
/// vertices that go anywhere, and the numbers between theirs are for what
/// goes close to one of them.
const FINEST: u32 = 0x7f;

/// How many neighbors in it a full partition would weigh as much as: one
/// that fills up is worth less, so a community larger than a partition
/// starts its next before the last is full.
///
/// On made graphs of communities of all sizes, whose vertices came at
/// random or a community at a time, 2 to 4 cut about as few edges as any
/// weight; 16 and more cut more, and kept no partition near full.
const WEIGHT: i128 = 4;

/// How many partitions take the vertices that go anywhere while a graph is
/// small.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[expect(
    clippy::exhaustive_enums,
    reason = "they share one, or are spread over many"
)]
pub enum Opening {
    /// One.
    One,
    /// 64: of the calls that number a vertex of the same partition at the
    /// same moment one goes on, and the others run again.
    Many,
}

impl Opening {
    /// The bits left out at first of the partition's number, then fewer.
    fn coarse(self) -> &'static [u32] {
        match self {
            Self::One => &COARSE,
            Self::Many => COARSE.get(3..).unwrap_or_default(),
        }
    }
}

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
    /// Those that go before `otherwise` while they have room, the first of
    /// them before the others.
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
    /// Few partitions are opened while the graph is small, as its edges take
    /// the least memory within one, and four times as many whenever those are
    /// full enough: as many at first as `opening` says.
    #[must_use]
    pub fn anywhere(drawn: Vgp, opening: Opening, holds: impl Fn(Vgp) -> bool) -> Self {
        let held = |vgp: &Vgp| holds(*vgp);
        let coarse = opening.coarse();
        let first = coarse.first().map(|low| Vgp::new(drawn.get() & !low));
        let finer = coarse.iter().skip(1).map(|low| opened(drawn, *low));
        Self {
            otherwise: Some(opened(drawn, FINEST)).filter(held).unwrap_or(drawn),
            coarser: first.into_iter().chain(finer).filter(held).collect(),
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
        let otherwise = if close.is_one() && holds(close) {
            close
        } else {
            busiest
        };
        Some(Self {
            otherwise,
            coarser: Vec::new(),
            near,
        })
    }

    /// Where it goes when none of its neighbors' is worth it, whatever these
    /// hold.
    #[must_use]
    pub fn around(self) -> Self {
        Self {
            near: BTreeMap::new(),
            ..self
        }
    }

    /// Every partition it may choose, each once, ascending.
    pub fn vgps(&self) -> impl Iterator<Item = Vgp> + use<> {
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
    pub fn choose<E>(&self, bytes: impl Fn(Vgp) -> Result<u64, E>) -> Result<Vgp, E> {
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

    /// Appends `otherwise u32 | count u8 | (vgp u32) * count`, the coarser
    /// in their order, then `count u32 | (vgp u32 |
    /// neighbors u32) * count`, the partitions ascending.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) {
        self.otherwise.encode(out);
        let coarser = u8::try_from(self.coarser.len()).unwrap_or(u8::MAX);
        out.push(coarser);
        for vgp in self.coarser.iter().take(usize::from(coarser)) {
            vgp.encode(out);
        }
        // There are fewer partitions than a u32 counts.
        let count = u32::try_from(self.near.len()).unwrap_or(u32::MAX);
        out.extend_from_slice(&count.to_le_bytes());
        for (vgp, neighbors) in &self.near {
            vgp.encode(out);
            out.extend_from_slice(&neighbors.to_le_bytes());
        }
    }

    /// Takes one, as [`Place::encode`] wrote it, off the front of `reader`.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let otherwise = Vgp::decode(reader)?;
        let coarser = (0..reader.read::<u8>()?)
            .map(|_| Vgp::decode(reader))
            .collect::<Result<Vec<_>, DecodeError>>()?;
        let mut near = BTreeMap::new();
        for _ in 0..reader.read::<u32>()? {
            let vgp = Vgp::decode(reader)?;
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

/// The partition of `drawn` among those that leaving out its bits `low` opens
/// beside the ones that leaving out two bits more did: were it one of those,
/// which are full already, `low` says which of the three after it.
const fn opened(drawn: Vgp, low: u32) -> Vgp {
    let step = low.wrapping_add(1);
    let own = drawn.get() & !low;
    if own & step.wrapping_mul(3) != 0 {
        return Vgp::new(own);
    }
    let after = (drawn.get() & low).wrapping_rem(3).wrapping_add(1);
    Vgp::new(own.wrapping_add(after.wrapping_mul(step)))
}

#[cfg(test)]
mod tests {
    use std::convert::Infallible;

    use super::*;

    const FULL_BYTES: u64 = 32 << 20;

    /// Where a vertex goes with a neighbor in each of `near`, or else to
    /// partition 9, when the partitions take `bytes` and others nothing.
    fn chosen(near: &[u32], bytes: &[(u32, u64)]) -> u32 {
        let place = Place::near(near.iter().copied().map(Vgp::new), Vgp::new(9));
        let bytes: BTreeMap<u32, u64> = bytes.iter().copied().collect();
        choose(&place, |vgp| bytes.get(&vgp.get()).copied().unwrap_or(0))
    }

    fn choose(place: &Place, bytes: impl Fn(Vgp) -> u64) -> u32 {
        let Ok(vgp) = place.choose(|vgp| Ok::<_, Infallible>(bytes(vgp)));
        vgp.get()
    }

    #[test]
    fn a_draw_opens_a_partition_that_the_coarser_ones_left_shut() {
        let chosen = |drawn| opened(Vgp::new(drawn), 3).get();
        assert_eq!([4, 7, 9, 14].map(chosen), [4, 4, 8, 12], "one of its own");
        assert_eq!([0, 1, 2, 3].map(chosen), [4, 8, 12, 4], "one beside it");
        assert_eq!([16, 17, 18, 19].map(chosen), [20, 24, 28, 20], "as there");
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
        let among = |near: &[u32], drawn: u32, holds: fn(u32) -> bool| {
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
        let anywhere = Place::anywhere(Vgp::new(0x2fff << 7), Opening::Many, |_| true);
        assert_eq!(anywhere.clone().around(), anywhere, "it has none");
    }

    #[test]
    fn it_names_each_partition_it_may_choose_once() {
        let vgps = |near: &[u32]| -> Vec<u32> {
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

    /// Where a vertex goes when `drawn` is, once the partitions of the first
    /// `full` it would go to are.
    fn after(place: &Place, full: usize) -> u32 {
        let taken: Vec<_> = place.coarser.iter().take(full).collect();
        choose(place, |vgp| {
            if taken.contains(&&vgp) {
                ROOMY
            } else {
                ROOMY - 1
            }
        })
    }

    #[test]
    fn a_vertex_that_goes_anywhere_opens_few_partitions_at_first() {
        let drawn = Vgp::new(0x2fff << 7);
        let opened = |opening| {
            let place = Place::anywhere(drawn, opening, |_| true);
            (0..=place.coarser.len())
                .map(|full| after(&place, full))
                .collect::<Vec<_>>()
        };
        let from_64 = [0x2f00, 0x2fc0, 0x2ff0, 0x2ffc, 0x2fff].map(|at| at << 7);
        assert_eq!(opened(Opening::Many), from_64, "64 at first, then all");
        let from_one = [&[0, 0x2000 << 7, 0x2c00 << 7][..], &from_64].concat();
        assert_eq!(opened(Opening::One), from_one, "one at first");

        let place = Place::anywhere(drawn, Opening::Many, |_| true);
        assert_eq!(
            choose(&place, |_| ROOMY),
            0x2fff << 7,
            "whatever that one holds"
        );
        assert_eq!(
            place.vgps().map(Vgp::get).collect::<Vec<_>>(),
            from_64,
            "those it may choose"
        );
        let held = Place::anywhere(drawn, Opening::One, |vgp| vgp.get() > 0x2fd0 << 7);
        assert_eq!(
            choose(&held, |_| 0),
            0x2ff0 << 7,
            "the coarsest the shard holds"
        );
        let alone = Place::anywhere(Vgp::new(0x2f00 << 7), Opening::Many, |vgp| {
            vgp.get() == 0x2f00 << 7
        });
        assert_eq!(choose(&alone, |_| ROOMY), 0x2f00 << 7, "it holds no other");
    }

    /// The four times as many partitions that are opened next are three new
    /// ones beside each that is full, and take as many vertices each.
    #[test]
    fn none_goes_on_to_the_next_before_those_opened_are_full() {
        let most = [1, 4, 16, 64, 256, 1024, 4096, 16384];
        let mut opened = BTreeSet::new();
        for (full, all) in most.into_iter().enumerate() {
            let mut took = BTreeMap::<u32, u32>::new();
            for drawn in (0..Vgp::COUNT).step_by(1 << 7) {
                let place = Place::anywhere(Vgp::new(drawn), Opening::One, |_| true);
                let count = took.entry(after(&place, full)).or_default();
                *count += 1;
            }
            assert!(took.keys().all(|vgp| !opened.contains(vgp)), "full: {full}");
            opened.extend(took.keys().copied());
            assert_eq!(opened.len(), all, "as many as there are");
            let (least, greatest) = (took.values().min(), took.values().max());
            assert!(
                greatest.unwrap() <= &(2 * least.unwrap()),
                "evenly: {least:?} to {greatest:?}"
            );
        }
    }

    #[test]
    fn it_reads_back_as_written() {
        let near = Place::near([3, 5, 5].map(Vgp::new), Vgp::new(9));
        for place in [
            near,
            Place::anywhere(Vgp::new(0x2fff << 7), Opening::One, |_| true),
        ] {
            let mut out = Vec::new();
            place.encode(&mut out);
            assert_eq!(Place::decode(&mut Reader::new(&out)), Ok(place));
        }
    }

    #[test]
    fn malformed_places_are_refused() {
        let encoded = |near: &[(u32, u32)]| {
            let mut out = vec![9, 0, 0, 0, 0];
            out.extend_from_slice(&u32::try_from(near.len()).unwrap().to_le_bytes());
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
