//! What names a vertex across a space, the partition it lives in and
//! its number there, the partitions that one graph has, an edge, its ends and its label, and a hop: the edges
//! of a label that lead one way.
//!
//! A graph knows a label or a property by its number alone. The numbers below
//! [`FIRST_NAMED`] are for the programs that number theirs themselves, as the
//! constants of a typed graph do. Those from there on go to names, and what
//! goes by a name may have a record, an entry in an index or a table beside
//! the graph: only who keeps those too changes what has one.

use std::fmt;
use std::ops::RangeInclusive;

use lara_graph::{Direction, EdgeLabel, NodeId};
use oleaph_codec::{DecodeError, Reader};

const OUTGOING: u8 = 1;
const INCOMING: u8 = 2;
const UNDIRECTED: u8 = 3;

/// The first number of a label or a property that goes by a name.
pub const FIRST_NAMED: u16 = 1 << 15;

/// Whether what goes by `number` has a name, or may be given one that no
/// program chose.
#[must_use]
pub const fn is_named(number: u16) -> bool {
    number >= FIRST_NAMED
}

/// How many bits of the id of a vertex say which partition it is in: with
/// those of its node, as many as a JavaScript number holds exactly.
const BITS: u32 = 21;

/// A virtual graph partition: some of the vertices of a space, which a shard
/// holds whole.
///
/// A shard never splits a partition. Each has a place among the keys of its
/// space, by its number, and is on the shard that holds that place. Those of
/// a shard that lie together are in one graph ([`Tract`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Vgp(u32);

impl Vgp {
    /// How many partitions a space may have.
    pub const COUNT: u32 = (1 << BITS) - 2;

    /// The first.
    pub const FIRST: Self = Self(0);

    /// The last.
    pub const LAST: Self = Self(Self::COUNT - 1);

    /// None of them, but a place after all of theirs.
    pub const PAST: Self = Self(Self::COUNT);

    /// None of them: where a vertex is that has no place in the graph yet.
    pub const NOWHERE: Self = Self(Self::COUNT + 1);

    /// Partition `number`. No shard holds one past [`Self::LAST`].
    #[must_use]
    pub const fn new(number: u32) -> Self {
        Self(number)
    }

    /// One of them, drawn by `seed`: any is as likely as another.
    #[must_use]
    pub fn drawn(seed: u64) -> Self {
        // The steps of splitmix64, each of which can be taken back, so seeds
        // that are close come out far apart. Its last one is left out, as it
        // hardly changes the high bits, which alone count here.
        let mixed = seed.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mixed = (mixed ^ (mixed >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        let mixed = (mixed ^ (mixed >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        let share = (mixed >> 32).wrapping_mul(u64::from(Self::COUNT)) >> 32;
        Self(u32::try_from(share).unwrap_or(0))
    }

    /// The partition's number.
    #[must_use]
    pub const fn get(self) -> u32 {
        self.0
    }

    /// Whether a space may have it.
    #[must_use]
    pub const fn is_one(self) -> bool {
        self.0 < Self::COUNT
    }

    /// The one after it, if there may be one.
    #[must_use]
    pub fn next(self) -> Option<Self> {
        self.0.checked_add(1).map(Self).filter(|next| next.is_one())
    }

    /// The partition before it, if there is one.
    pub(crate) fn before(self) -> Option<Self> {
        self.0.checked_sub(1).map(Self)
    }

    /// Appends its number, `u32`.
    pub fn encode(self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.0.to_le_bytes());
    }

    /// Takes one, as [`Self::encode`] wrote it, off the front of `reader`.
    ///
    /// # Errors
    ///
    /// [`DecodeError::Truncated`] when the input ends inside it, and
    /// [`DecodeError::Invalid`] when no id has room for it.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let number = reader.read::<u32>()?;
        if number >> BITS == 0 {
            Ok(Self(number))
        } else {
            Err(DecodeError::Invalid)
        }
    }

    /// The first vertex it may hold.
    pub(crate) const fn first(self) -> GlobalVertexId {
        GlobalVertexId { vgp: self, node: 0 }
    }
}

impl fmt::Display for Vgp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "vgp {}", self.0)
    }
}

/// Partitions one after another, whose vertices are in one lara-graph.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Tract {
    first: Vgp,
    last: Vgp,
}

impl Tract {
    /// How many bytes it is written as.
    pub(crate) const LEN: usize = 8;

    /// Every partition there may be.
    pub const EVERY: Self = Self {
        first: Vgp::FIRST,
        last: Vgp::LAST,
    };

    /// The partitions from `first` to `last`, if there are any.
    #[must_use]
    pub fn new(first: Vgp, last: Vgp) -> Option<Self> {
        (first <= last).then_some(Self { first, last })
    }

    /// `vgp` alone.
    #[must_use]
    pub const fn of(vgp: Vgp) -> Self {
        Self {
            first: vgp,
            last: vgp,
        }
    }

    /// Its first partition.
    #[must_use]
    pub const fn first(self) -> Vgp {
        self.first
    }

    /// Its last partition.
    #[must_use]
    pub const fn last(self) -> Vgp {
        self.last
    }

    /// Its partitions.
    #[must_use]
    pub const fn vgps(self) -> RangeInclusive<Vgp> {
        self.first..=self.last
    }

    /// Whether `vgp` is one of its partitions.
    #[must_use]
    pub const fn contains(self, vgp: Vgp) -> bool {
        self.first.0 <= vgp.0 && vgp.0 <= self.last.0
    }

    /// Whether it has a partition that `other` has too.
    pub(crate) fn meets(self, other: Self) -> bool {
        self.overlaps(&other.vgps())
    }

    /// Those of its partitions that are among `vgps`: a range that ends
    /// before it starts, if none is.
    pub(crate) fn among(self, vgps: &RangeInclusive<Vgp>) -> RangeInclusive<Vgp> {
        self.first.max(*vgps.start())..=self.last.min(*vgps.end())
    }

    /// Whether any of its partitions is among `vgps`.
    #[must_use]
    pub fn overlaps(self, vgps: &RangeInclusive<Vgp>) -> bool {
        !self.among(vgps).is_empty()
    }

    /// Its partitions before `at`, and those from there on; `None` when there
    /// are none of either.
    pub(crate) fn cut(self, at: Vgp) -> Option<[Self; 2]> {
        let before = Self::new(self.first, at.before()?)?;
        let from = Self::new(at, self.last)?;
        Some([before, from])
    }

    /// Appends the numbers of its first and last partition, `u32` each.
    pub(crate) fn encode(self, out: &mut Vec<u8>) {
        self.first.encode(out);
        self.last.encode(out);
    }

    /// Takes one, as [`Self::encode`] wrote it, off the front of `reader`.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let (first, last) = (Vgp::decode(reader)?, Vgp::decode(reader)?);
        Self::new(first, last).ok_or(DecodeError::Invalid)
    }
}

impl fmt::Display for Tract {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} to {}", self.first, self.last.0)
    }
}

/// A vertex anywhere in a space: its partition and its number there.
///
/// It never changes while the vertex lives, wherever its partition moves. It
/// does not say which node of a graph the vertex is: that is the graph's own
/// business, and changes as a shard splits.
///
/// As 64 bits, most significant first:
///
/// ```text
/// 63     53 52             32 31                    0
/// | reserved | partition     | number there          |
/// ```
///
/// The reserved bits are zero; [`Self::from_bits`] refuses others, so that
/// a later format can give them meaning.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct GlobalVertexId {
    vgp: Vgp,
    node: u32,
}

impl GlobalVertexId {
    /// None: no partition is where it would be.
    pub(crate) const NOWHERE: Self = Self {
        vgp: Vgp::NOWHERE,
        node: 0,
    };

    /// The vertex that partition `vgp` numbered `node`.
    #[must_use]
    pub fn new(vgp: Vgp, node: NodeId) -> Self {
        Self {
            vgp,
            node: number(node),
        }
    }

    /// The partition the vertex lives in.
    #[must_use]
    pub const fn vgp(self) -> Vgp {
        self.vgp
    }

    /// The vertex's number in its partition.
    #[must_use]
    pub const fn node(self) -> NodeId {
        NodeId::new(self.node)
    }

    /// The vertex named next, in its partition or the one after; `None`
    /// past the last.
    pub(crate) fn next(self) -> Option<Self> {
        Self::from_bits(self.to_bits().checked_add(1)?)
    }

    /// The vertex as 64 bits.
    #[must_use]
    pub const fn to_bits(self) -> u64 {
        let [v0, v1, v2, v3] = self.vgp.0.to_be_bytes();
        let [n0, n1, n2, n3] = self.node.to_be_bytes();
        u64::from_be_bytes([v0, v1, v2, v3, n0, n1, n2, n3])
    }

    /// The vertex `bits` names; `None` when a reserved bit is set.
    #[must_use]
    pub fn from_bits(bits: u64) -> Option<Self> {
        let vgp = u32::try_from(bits >> 32).ok()?;
        let node = u32::try_from(bits & u64::from(u32::MAX)).ok()?;
        (vgp >> BITS == 0).then_some(Self {
            vgp: Vgp(vgp),
            node,
        })
    }

    /// Takes one id, as [`Self::to_bits`] packs it, off the front of
    /// `reader`.
    ///
    /// # Errors
    ///
    /// [`DecodeError::Invalid`] when a reserved bit is set, and
    /// [`DecodeError::Truncated`] when the input ends inside the id.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Self::from_bits(reader.read::<u64>()?).ok_or(DecodeError::Invalid)
    }
}

impl fmt::Display for GlobalVertexId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.vgp.0, self.node)
    }
}

/// The ends and label of a directed edge.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Ends {
    from: GlobalVertexId,
    label: u16,
    to: GlobalVertexId,
}

impl Ends {
    /// The edge from `from` to `to` by `label`.
    #[must_use]
    pub const fn new(from: GlobalVertexId, label: EdgeLabel, to: GlobalVertexId) -> Self {
        Self {
            from,
            label: label.id(),
            to,
        }
    }

    /// The vertex the edge leaves.
    #[must_use]
    pub const fn from(self) -> GlobalVertexId {
        self.from
    }

    /// The edge's label.
    #[must_use]
    pub const fn label(self) -> EdgeLabel {
        EdgeLabel::new(self.label)
    }

    /// The vertex the edge enters.
    #[must_use]
    pub const fn to(self) -> GlobalVertexId {
        self.to
    }

    /// Appends `from u64 | label u16 | to u64`.
    pub fn encode(self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.from.to_bits().to_le_bytes());
        out.extend_from_slice(&self.label.to_le_bytes());
        out.extend_from_slice(&self.to.to_bits().to_le_bytes());
    }

    /// Takes what [`Self::encode`] appended off the front of `reader`.
    ///
    /// # Errors
    ///
    /// As [`GlobalVertexId::decode`], and when the input ends before.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let from = GlobalVertexId::decode(reader)?;
        let label = reader.read::<u16>()?;
        let to = GlobalVertexId::decode(reader)?;
        Ok(Self { from, label, to })
    }
}

/// One hop: the edges it follows from each vertex it comes to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Step {
    label: EdgeLabel,
    direction: Direction,
}

impl Step {
    /// A hop along the edges of `label` in `direction`.
    #[must_use]
    pub const fn new(label: EdgeLabel, direction: Direction) -> Self {
        Self { label, direction }
    }

    pub(crate) const fn label(self) -> EdgeLabel {
        self.label
    }

    pub(crate) const fn direction(self) -> Direction {
        self.direction
    }

    /// Appends the hop: its label's `u16`, then its direction, 1 out, 2 in
    /// or 3 undirected.
    pub fn encode(self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.label.id().to_le_bytes());
        out.push(match self.direction {
            Direction::Outgoing => OUTGOING,
            Direction::Incoming => INCOMING,
            Direction::Undirected => UNDIRECTED,
        });
    }

    /// Takes one hop off the front of `reader`.
    ///
    /// # Errors
    ///
    /// [`DecodeError::Tag`] for a direction this build does not know, and
    /// [`DecodeError::Truncated`] when the input ends inside the hop.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let label = EdgeLabel::new(reader.read::<u16>()?);
        let direction = match reader.read::<u8>()? {
            OUTGOING => Direction::Outgoing,
            INCOMING => Direction::Incoming,
            UNDIRECTED => Direction::Undirected,
            other => return Err(DecodeError::Tag(other)),
        };
        Ok(Self::new(label, direction))
    }
}

/// The number of a node, or of a vertex in its partition. A graph numbers its nodes with `u32`s, and hands
/// them out as indices, which are at least as wide on every target this
/// builds for.
pub(crate) fn number(node: NodeId) -> u32 {
    u32::try_from(node.index()).unwrap_or(u32::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #[test]
        fn bits_round_trip(vgp in 0..1_u32 << BITS, node: u32) {
            let id = GlobalVertexId::new(Vgp::new(vgp), NodeId::new(node));
            prop_assert_eq!(GlobalVertexId::from_bits(id.to_bits()), Some(id));
        }

        #[test]
        fn reserved_bits_are_refused(reserved in 1_u64..1 << 11, below in 0_u64..1 << 53) {
            prop_assert_eq!(GlobalVertexId::from_bits((reserved << 53) | below), None);
        }
    }

    #[test]
    fn a_partition_is_named_in_21_bits_the_last_two_of_them_none() {
        let numbers = [Vgp::FIRST, Vgp::LAST, Vgp::PAST, Vgp::NOWHERE].map(Vgp::get);
        assert_eq!(numbers, [0, (1 << 21) - 3, (1 << 21) - 2, (1 << 21) - 1]);
        assert!(Vgp::LAST.is_one() && !Vgp::PAST.is_one());
        let last = GlobalVertexId::new(Vgp::NOWHERE, NodeId::new(u32::MAX));
        assert_eq!(
            last.to_bits(),
            (1 << 53) - 1,
            "a JavaScript number is exact"
        );
    }

    #[test]
    fn one_is_drawn_by_splitmix64() {
        // The first numbers of the generator from 1234567, as its author's
        // code prints them.
        let known: [u64; 3] = [
            6_457_827_717_110_365_317,
            3_203_168_211_198_807_973,
            9_817_491_932_198_370_423,
        ];
        let mut seed = 1_234_567_u64;
        for number in known {
            let share = ((number >> 32) * u64::from(Vgp::COUNT)) >> 32;
            assert_eq!(u64::from(Vgp::drawn(seed).get()), share);
            seed = seed.wrapping_add(0x9e37_79b9_7f4a_7c15);
        }
    }

    #[test]
    fn displays_partition_and_node() {
        let id = GlobalVertexId::new(Vgp::new(7), NodeId::new(42));
        assert_eq!(id.to_string(), "7:42");
        assert_eq!(Vgp::new(7).to_string(), "vgp 7");
    }

    #[test]
    fn a_tract_meets_those_that_have_a_partition_of_it() {
        let tract = |first, last| Tract::new(Vgp::new(first), Vgp::new(last)).unwrap();
        let of = tract(4, 6);
        for other in [tract(0, 4), tract(6, 9), tract(5, 5), Tract::EVERY] {
            assert!(of.meets(other) && other.meets(of), "{other}");
        }
        for other in [tract(0, 3), tract(7, 9)] {
            assert!(!of.meets(other) && !other.meets(of), "{other}");
        }
        assert_eq!(of.to_string(), "vgp 4 to 6");
    }

    #[test]
    fn bits_order_by_partition_then_node() {
        let a = GlobalVertexId::new(Vgp::new(1), NodeId::new(u32::MAX));
        let b = GlobalVertexId::new(Vgp::new(2), NodeId::new(0));
        assert!(a < b, "partition first");
        assert!(a.to_bits() < b.to_bits(), "the bits order as the ids do");
    }

    #[test]
    fn a_tract_overlaps_partitions_that_it_has_one_of() {
        let tract = Tract::new(Vgp::new(3), Vgp::new(5)).unwrap();
        for (first, last, overlaps) in [
            (0, 2, false),
            (0, 3, true),
            (4, 4, true),
            (5, 9, true),
            (6, 9, false),
        ] {
            let vgps = Vgp::new(first)..=Vgp::new(last);
            assert_eq!(tract.overlaps(&vgps), overlaps, "{first} to {last}");
        }
    }
}
