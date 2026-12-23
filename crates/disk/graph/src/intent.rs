//! What a shard does of a change to an edge, whose ends may lie on two
//! shards: its part of a transaction across them.
//!
//! ```text
//! intents = u32(count) intent* u32(count) removal*
//! intent = act | share (1 both | 2 leaving | 3 entering)
//!        | from u64 | label u16 | to u64
//! act = 1 link | 2 unlink | 3 link carrying value
//! ```
//!
//! `value` is as [`EdgeValue`]'s module writes it, and `removal` as
//! [`Removal`]'s.

use std::num::TryFromIntError;

use lara_graph::EdgeLabel;
use oleaph_codec::{DecodeError, Reader};

use crate::id::{GlobalVertexId, Vgp};
use crate::removal::{Removal, Removals};
use crate::value::EdgeValue;

const LINK: u8 = 1;
const UNLINK: u8 = 2;
const LINK_CARRYING: u8 = 3;

const BOTH: u8 = 1;
const LEAVING: u8 = 2;
const ENTERING: u8 = 3;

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

    pub(crate) fn encode(self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.from.to_bits().to_le_bytes());
        out.extend_from_slice(&self.label.to_le_bytes());
        out.extend_from_slice(&self.to.to_bits().to_le_bytes());
    }

    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let from = GlobalVertexId::decode(reader)?;
        let label = reader.read::<u16>()?;
        let to = GlobalVertexId::decode(reader)?;
        Ok(Self { from, label, to })
    }
}

/// A change to an edge that a shard means to make, of the ends it holds.
///
/// A shard keeps those it prepared until the transaction is decided, and
/// changes no page of its graph before. Any number of them may stand at
/// one vertex: to add an edge takes no more than that its vertex stays,
/// so edges at a vertex everyone follows do not wait for each other. Only
/// to remove an edge takes the edge itself ([`EdgeIntents::contends`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EdgeIntent {
    act: Act,
    ends: Ends,
    share: Share,
}

/// What is done to the edge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Act {
    /// One is added, alongside any with the same ends and label, carrying
    /// the value, if any.
    Link(Option<EdgeValue>),
    /// One is removed.
    Unlink,
}

/// Which ends of the edge the shard holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Share {
    /// Both.
    Both,
    /// The one the edge leaves.
    Leaving,
    /// The one it enters.
    Entering,
}

impl EdgeIntent {
    /// Adds the edge `ends`, both of them on one shard.
    #[must_use]
    pub const fn link(ends: Ends) -> Self {
        Self {
            act: Act::Link(None),
            ends,
            share: Share::Both,
        }
    }

    /// Adds the edge `ends` carrying `value`, both of them on one shard.
    #[must_use]
    pub const fn link_with_value(ends: Ends, value: EdgeValue) -> Self {
        Self {
            act: Act::Link(Some(value)),
            ends,
            share: Share::Both,
        }
    }

    /// Removes one edge `ends`, both of them on one shard.
    #[must_use]
    pub const fn unlink(ends: Ends) -> Self {
        Self {
            act: Act::Unlink,
            ends,
            share: Share::Both,
        }
    }

    /// The part of it for the shard of the vertex the edge leaves, and the
    /// part for the shard of the one it enters, when they are two.
    #[must_use]
    pub const fn halves(self) -> [Self; 2] {
        [
            Self {
                share: Share::Leaving,
                ..self
            },
            Self {
                share: Share::Entering,
                ..self
            },
        ]
    }

    pub(crate) const fn act(&self) -> Act {
        self.act
    }

    /// The edge.
    #[must_use]
    pub const fn ends(&self) -> Ends {
        self.ends
    }

    /// Whether the shard holds the end the edge leaves, and the one it
    /// enters.
    pub(crate) const fn holds(&self) -> [bool; 2] {
        match self.share {
            Share::Both => [true, true],
            Share::Leaving => [true, false],
            Share::Entering => [false, true],
        }
    }

    /// The ends the shard holds.
    pub(crate) fn vertices(&self) -> impl Iterator<Item = GlobalVertexId> + use<> {
        let ends = [self.ends.from(), self.ends.to()];
        let held = ends.into_iter().zip(self.holds());
        held.filter_map(|(vertex, held)| held.then_some(vertex))
    }

    /// The partitions it changes, each once, ascending.
    pub fn vgps(&self) -> impl Iterator<Item = Vgp> + use<> {
        let mut vgps: Vec<Vgp> = self.vertices().map(GlobalVertexId::vgp).collect();
        vgps.sort_unstable();
        vgps.dedup();
        vgps.into_iter()
    }

    /// Whether `other` is in its way until it is decided, or it in
    /// `other`'s: both are of one edge, and one removes it. Two removals
    /// might take the same last edge; and one that finds no edge cannot
    /// say so while an edge may be on its way.
    fn contends(&self, other: &Self) -> bool {
        self.ends == other.ends && (self.act == Act::Unlink || other.act == Act::Unlink)
    }

    /// Whether `removal` is in its way until it is decided, or it in the
    /// removal's: the edge is one of those that go with the vertex.
    fn goes_with(&self, removal: &Removal) -> bool {
        let ends = self.ends;
        [ends.from(), ends.to()].contains(&removal.vertex())
    }

    /// Appends the intent as the module docs write it.
    pub fn encode(&self, out: &mut Vec<u8>) {
        match self.act {
            Act::Link(None) => out.push(LINK),
            Act::Link(Some(value)) => {
                out.push(LINK_CARRYING);
                value.encode(out);
            }
            Act::Unlink => out.push(UNLINK),
        }
        out.push(match self.share {
            Share::Both => BOTH,
            Share::Leaving => LEAVING,
            Share::Entering => ENTERING,
        });
        self.ends.encode(out);
    }

    /// Takes one intent off the front of `reader`.
    ///
    /// # Errors
    ///
    /// [`DecodeError::Tag`] for an act or a share this build does not
    /// know, [`DecodeError::Invalid`] for a vertex with a reserved bit
    /// set, and [`DecodeError::Truncated`] when the input ends inside it.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let act = match reader.read::<u8>()? {
            LINK => Act::Link(None),
            LINK_CARRYING => Act::Link(Some(EdgeValue::decode(reader)?)),
            UNLINK => Act::Unlink,
            other => return Err(DecodeError::Tag(other)),
        };
        let share = match reader.read::<u8>()? {
            BOTH => Share::Both,
            LEAVING => Share::Leaving,
            ENTERING => Share::Entering,
            other => return Err(DecodeError::Tag(other)),
        };
        let ends = Ends::decode(reader)?;
        Ok(Self { act, ends, share })
    }
}

/// The changes to edges one shard means to make in one transaction, those
/// of the vertices it removes with them among these.
///
/// None is in the way of another ([`Self::contends`]): what each does is
/// then what the shard sees before it makes any.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EdgeIntents {
    edges: Vec<EdgeIntent>,
    removals: Removals,
}

impl From<EdgeIntent> for EdgeIntents {
    fn from(intent: EdgeIntent) -> Self {
        Self {
            edges: vec![intent],
            removals: Removals::NONE,
        }
    }
}

impl From<Removal> for EdgeIntents {
    fn from(removal: Removal) -> Self {
        Self {
            edges: Vec::new(),
            removals: removal.into(),
        }
    }
}

impl EdgeIntents {
    /// No change at all.
    pub const NONE: Self = Self {
        edges: Vec::new(),
        removals: Removals::NONE,
    };

    /// `intents`, each to be carried out, unless two are in each other's
    /// way.
    #[must_use]
    pub fn of(intents: impl IntoIterator<Item = EdgeIntent>) -> Option<Self> {
        let mut edges: Vec<EdgeIntent> = intents.into_iter().collect();
        // Those alike in both keep the order given, whatever they carry.
        edges.sort_by_key(|intent| (intent.ends, intent.share));
        let clear = |pair: &[EdgeIntent]| match pair {
            [one, next] => !one.contends(next),
            _ => true,
        };
        edges.windows(2).all(clear).then_some(Self {
            edges,
            removals: Removals::NONE,
        })
    }

    /// These and `removal`, unless it is in the way of one of them.
    #[must_use]
    pub fn removing(mut self, removal: Removal) -> Option<Self> {
        let clear = !self.hinders(&removal);
        self.removals = self.removals.and(removal);
        clear.then_some(self)
    }

    /// Whether it changes nothing.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.edges.is_empty() && self.removals.is_empty()
    }

    /// Each change to an edge named.
    pub fn iter(&self) -> impl Iterator<Item = &EdgeIntent> {
        self.edges.iter()
    }

    /// Each removal of a vertex.
    pub fn removals(&self) -> impl Iterator<Item = &Removal> {
        self.removals.iter()
    }

    /// The partitions they change, in no order, some more than once.
    pub fn vgps(&self) -> impl Iterator<Item = Vgp> + '_ {
        let edges = self.edges.iter().flat_map(EdgeIntent::vgps);
        edges.chain(self.removals.iter().flat_map(Removal::vgps))
    }

    /// Whether one of these removes `vertex`: nothing else may change what
    /// it has until that is decided.
    #[must_use]
    pub fn removes(&self, vertex: GlobalVertexId) -> bool {
        self.removals.iter().any(|of| of.vertex() == vertex)
    }

    /// Whether one of these changes an edge of `vertex`, or may: a vertex
    /// removed may have edges in every partition its removal reaches.
    pub(crate) fn touches(&self, vertex: GlobalVertexId) -> bool {
        self.edges
            .iter()
            .any(|edge| edge.vertices().any(|end| end == vertex))
            || self
                .removals
                .iter()
                .any(|of| of.vertex() == vertex || of.reaches(vertex.vgp()))
    }

    /// Whether any change of `other` is in the way of one of these.
    #[must_use]
    pub fn contends(&self, other: &Self) -> bool {
        let edges = self.iter().any(|intent| {
            // Those of one edge all add it, or it is alone.
            let found = other.edges.binary_search_by_key(&intent.ends, |at| at.ends);
            let at = found.ok().and_then(|index| other.edges.get(index));
            at.is_some_and(|at| at.contends(intent))
        });
        let of_edges = |of: &Removal| self.iter().any(|edge| edge.goes_with(of));
        edges
            || self.removals.iter().any(|removal| other.hinders(removal))
            || other.removals.iter().any(of_edges)
    }

    /// Whether one of these is in the way of `removal`.
    fn hinders(&self, removal: &Removal) -> bool {
        self.edges.iter().any(|edge| edge.goes_with(removal))
            || self.removals.iter().any(|other| other.contends(removal))
    }

    /// Appends the changes as the module docs write them.
    ///
    /// # Errors
    ///
    /// When there are more than a `u32` counts.
    pub fn encode(&self, out: &mut Vec<u8>) -> Result<(), TryFromIntError> {
        out.extend_from_slice(&u32::try_from(self.edges.len())?.to_le_bytes());
        self.edges.iter().for_each(|intent| intent.encode(out));
        self.removals.encode(out)
    }

    /// Takes the changes off the front of `reader`.
    ///
    /// # Errors
    ///
    /// As [`EdgeIntent::decode`], and [`DecodeError::Invalid`] when a
    /// removal names its partitions out of order or two changes are in each
    /// other's way.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let count = reader.read::<u32>()?;
        let edges = (0..count).map(|_| EdgeIntent::decode(reader));
        let mut intents =
            Self::of(edges.collect::<Result<Vec<_>, _>>()?).ok_or(DecodeError::Invalid)?;
        for removal in Removals::decode(reader)? {
            intents = intents.removing(removal).ok_or(DecodeError::Invalid)?;
        }
        Ok(intents)
    }
}

#[cfg(test)]
mod tests {
    use lara_graph::NodeId;
    use proptest::prelude::*;

    use super::*;
    use crate::value::tests::carried;

    fn ends(from: u16, to: u16) -> Ends {
        let vertex = |vgp| GlobalVertexId::new(Vgp::new(vgp), NodeId::new(4));
        Ends::new(vertex(from), EdgeLabel::new(2), vertex(to))
    }

    fn intents() -> impl Strategy<Value = EdgeIntent> {
        let acts = prop_oneof![
            Just(Act::Unlink),
            proptest::option::of(carried()).prop_map(Act::Link),
        ];
        (any::<(u16, u16)>(), acts, 0..3_u8).prop_map(|((from, to), act, share)| {
            let ends = ends(from, to);
            let whole = match act {
                Act::Unlink => EdgeIntent::unlink(ends),
                Act::Link(None) => EdgeIntent::link(ends),
                Act::Link(Some(value)) => EdgeIntent::link_with_value(ends, value),
            };
            let [leaving, entering] = whole.halves();
            match share {
                0 => whole,
                1 => leaving,
                _ => entering,
            }
        })
    }

    #[test]
    fn a_part_tells_the_vertices_it_removes() {
        assert!(EdgeIntents::NONE.is_empty(), "nothing");
        let linking = EdgeIntents::from(EdgeIntent::link(ends(1, 2)));
        assert!(!linking.is_empty(), "an edge");
        assert_eq!(linking.removals().count(), 0, "no vertex");
        let of = |vgp| {
            let vertex = GlobalVertexId::new(Vgp::new(vgp), NodeId::new(9));
            Removal::new(vertex, [])
        };
        let (first, second) = (of(3), of(4));
        let removing = EdgeIntents::from(first.clone());
        assert!(!removing.is_empty(), "a vertex");
        let both = removing.removing(second.clone());
        let both = both.unwrap_or_else(|| panic!("apart"));
        assert_eq!(both.removals().collect::<Vec<_>>(), [&first, &second]);
        assert!(both.removing(first).is_none(), "twice");
    }

    proptest! {
        #[test]
        fn an_intent_comes_back_as_it_went(intent in intents()) {
            let mut out = Vec::new();
            intent.encode(&mut out);
            let mut reader = Reader::new(&out);
            prop_assert_eq!(EdgeIntent::decode(&mut reader), Ok(intent));
            prop_assert!(reader.finish().is_ok(), "read whole");
        }

        #[test]
        fn any_bytes_decode_or_fail_without_panicking(bytes in proptest::collection::vec(any::<u8>(), 0..32)) {
            let _intent = EdgeIntent::decode(&mut Reader::new(&bytes));
        }
    }

    #[test]
    fn each_half_changes_the_partition_of_its_end() {
        let vgps = |intent: EdgeIntent| intent.vgps().map(Vgp::get).collect::<Vec<_>>();
        let whole = EdgeIntent::link(ends(7, 3));
        assert_eq!(vgps(whole), [3, 7], "ascending");
        let [leaving, entering] = whole.halves();
        assert_eq!((vgps(leaving), vgps(entering)), (vec![7], vec![3]));
        assert_eq!(vgps(EdgeIntent::unlink(ends(5, 5))), [5], "once");
    }

    #[test]
    fn only_removals_of_an_edge_contend_for_it() {
        let (link, unlink) = (EdgeIntent::link(ends(1, 2)), EdgeIntent::unlink(ends(1, 2)));
        assert!(!link.contends(&link), "edges added side by side");
        assert!(link.contends(&unlink), "one on its way");
        assert!(unlink.contends(&link), "either way");
        assert!(unlink.contends(&unlink), "perhaps the last");
        let elsewhere = EdgeIntent::unlink(ends(2, 1));
        assert!(!unlink.contends(&elsewhere), "another edge");
    }

    proptest! {
        #[test]
        fn a_shards_changes_are_clear_of_each_other(
            some in proptest::collection::vec(few(), 0..4),
            others in proptest::collection::vec(few(), 0..4),
        ) {
            let clear = |intents: &[EdgeIntent]| {
                let mut rest = intents.iter();
                std::iter::from_fn(|| rest.next().map(|one| (one, rest.clone())))
                    .all(|(one, mut after)| after.all(|other| !one.contends(other)))
            };
            let set = EdgeIntents::of(some.clone());
            prop_assert_eq!(set.is_some(), clear(&some));
            let Some(set) = set else { return Ok(()) };
            prop_assert_eq!(set.iter().count(), some.len(), "each kept");
            let mut out = Vec::new();
            set.encode(&mut out).unwrap();
            prop_assert_eq!(EdgeIntents::decode(&mut Reader::new(&out)), Ok(set.clone()));
            let Some(rest) = EdgeIntents::of(others.clone()) else { return Ok(()) };
            let contends = some.iter().any(|one| others.iter().any(|other| one.contends(other)));
            prop_assert_eq!(set.contends(&rest), contends);
        }
    }

    /// Changes to one of two edges.
    fn few() -> impl Strategy<Value = EdgeIntent> {
        (0..2_u16, 0..4_u8).prop_map(|(to, links)| match links {
            0 => EdgeIntent::unlink(ends(1, to)),
            _ => EdgeIntent::link(ends(1, to)),
        })
    }

    #[test]
    fn a_removal_waits_for_what_its_vertex_edges_do() {
        let edge = EdgeIntents::from(EdgeIntent::link(ends(1, 2)));
        let removal = |vgp| Removal::new(GlobalVertexId::new(Vgp::new(vgp), NodeId::new(4)), []);
        for vgp in [1, 2] {
            let removal = EdgeIntents::from(removal(vgp));
            assert!(
                removal.contends(&edge) && edge.contends(&removal),
                "at {vgp}"
            );
            assert!(removal.contends(&removal), "itself");
        }
        let apart = EdgeIntents::from(removal(3));
        assert!(!apart.contends_either_way(&edge), "of another vertex");
        assert!(edge.clone().removing(removal(2)).is_none(), "nor in one");
        let both = edge.clone().removing(removal(3)).unwrap();
        assert!(both.contends(&edge.removing(removal(3)).unwrap()));
        assert!(both.clone().removing(removal(3)).is_none(), "twice");
        assert_eq!(both.vgps().map(Vgp::get).collect::<Vec<_>>(), [1, 2, 3]);
        assert!(!both.is_empty() && !apart.is_empty(), "either changes");

        let vertex = |vgp| removal(vgp).vertex();
        assert!(both.removes(vertex(3)) && !both.removes(vertex(1)));
        let mut out = Vec::new();
        both.encode(&mut out).unwrap();
        assert_eq!(EdgeIntents::decode(&mut Reader::new(&out)), Ok(both));
    }

    impl EdgeIntents {
        fn contends_either_way(&self, other: &Self) -> bool {
            self.contends(other) || other.contends(self)
        }
    }

    #[test]
    fn changes_in_each_others_way_are_refused() {
        let unlink = EdgeIntent::unlink(ends(1, 2));
        let mut out = 2_u32.to_le_bytes().to_vec();
        unlink.encode(&mut out);
        unlink.encode(&mut out);
        let decoded = EdgeIntents::decode(&mut Reader::new(&out));
        assert_eq!(decoded, Err(DecodeError::Invalid));
    }

    #[test]
    fn unknown_tags_are_refused() {
        for bytes in [[9, BOTH], [LINK, 9]] {
            let intent = EdgeIntent::decode(&mut Reader::new(&bytes));
            assert_eq!(intent, Err(DecodeError::Tag(9)));
        }
    }
}
