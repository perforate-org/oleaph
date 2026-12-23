//! What a shard does of a change to an edge, whose ends may lie on two
//! shards: its part of a transaction across them, with what the
//! transaction read of the graph there.
//!
//! ```text
//! intents = u32(count) intent* u32(count) removal* sightings
//! intent = act | share (1 both | 2 leaving | 3 entering)
//!        | from u64 | label u16 | to u64
//! act = 1 link | 2 unlink | 3 link carrying value
//! ```
//!
//! `value` is as [`EdgeValue`]'s module writes it, `removal` as
//! [`Removal`]'s, and `sightings` as [`Sightings`]'.

use std::num::TryFromIntError;

use lara_graph::Direction;
use oleaph_codec::{DecodeError, Reader};

use crate::id::{Ends, GlobalVertexId, Vgp};
use crate::read::GraphRead;
use crate::read::found::Finding;
use crate::read::gathered::Sightings;
use crate::removal::{Removal, Removals};
use crate::value::EdgeValue;

const LINK: u8 = 1;
const UNLINK: u8 = 2;
const LINK_CARRYING: u8 = 3;

const BOTH: u8 = 1;
const LEAVING: u8 = 2;
const ENTERING: u8 = 3;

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

    /// Whether `read` may find something else once it is carried out.
    fn changes(&self, read: &GraphRead) -> bool {
        let [leaves, enters] = self.holds();
        let (ends, vertex) = (self.ends, read.vertex());
        let leaves = leaves && ends.from() == vertex;
        let enters = enters && ends.to() == vertex;
        match read {
            GraphRead::Neighbors(of) | GraphRead::Edges(of) | GraphRead::Degree(of) => {
                of.label() == ends.label()
                    && match of.direction() {
                        Direction::Outgoing => leaves,
                        Direction::Incoming => enters,
                        Direction::Undirected => false,
                    }
            }
            GraphRead::Between(between) => leaves && *between == ends,
            GraphRead::Incident(..) => leaves || enters,
            GraphRead::Property(..) | GraphRead::Labels(_) => false,
        }
    }

    /// The part of it for a shard that holds the partitions `holds` says, if
    /// it holds an end.
    fn share(self, holds: impl Fn(Vgp) -> bool) -> Option<Self> {
        let share = match (holds(self.ends.from().vgp()), holds(self.ends.to().vgp())) {
            (true, true) => Share::Both,
            (true, false) => Share::Leaving,
            (false, true) => Share::Entering,
            (false, false) => return None,
        };
        Some(Self { share, ..self })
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
/// of the vertices it removes with them among these, and what the
/// transaction read of the graph there.
///
/// What each does is told by what the shard sees before it makes any: an
/// edge removed is one there was, whatever is added beside it, and no edge
/// changed is one of a vertex removed. What was read is what the shard
/// finds before it makes any, too.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EdgeIntents {
    /// By their ends, of those alike the removals first.
    edges: Vec<EdgeIntent>,
    removals: Removals,
    seen: Sightings,
}

impl From<EdgeIntent> for EdgeIntents {
    fn from(intent: EdgeIntent) -> Self {
        Self {
            edges: vec![intent],
            ..Self::NONE
        }
    }
}

impl From<Removal> for EdgeIntents {
    fn from(removal: Removal) -> Self {
        Self {
            removals: removal.into(),
            ..Self::NONE
        }
    }
}

/// Each to be carried out.
impl FromIterator<EdgeIntent> for EdgeIntents {
    fn from_iter<I: IntoIterator<Item = EdgeIntent>>(iter: I) -> Self {
        let mut intents = Self {
            edges: iter.into_iter().collect(),
            ..Self::NONE
        };
        intents.sort();
        intents
    }
}

impl EdgeIntents {
    /// No change at all.
    pub const NONE: Self = Self {
        edges: Vec::new(),
        removals: Removals::NONE,
        seen: Sightings::NONE,
    };

    /// Puts the changes to edges in the order they are kept in. Those alike
    /// in all it goes by keep the order given, whatever they carry.
    fn sort(&mut self) {
        self.edges.sort_by_key(|intent| {
            let adds = intent.act != Act::Unlink;
            (intent.ends, intent.share, adds)
        });
    }

    /// These and `removal`, unless one of them changes an edge of its vertex
    /// or removes it already.
    #[must_use]
    pub fn removing(mut self, removal: Removal) -> Option<Self> {
        let apart = !self.removes(removal.vertex())
            && !self.edges.iter().any(|edge| edge.goes_with(&removal));
        self.removals = self.removals.and(removal);
        apart.then_some(self)
    }

    /// These, of a transaction that read `seen` there.
    #[must_use]
    pub fn having_seen(self, seen: Sightings) -> Self {
        Self { seen, ..self }
    }

    /// These and those of `other`, unless one changes an edge of a vertex
    /// the other removes.
    #[must_use]
    pub fn and(mut self, other: Self) -> Option<Self> {
        self.edges.extend(other.edges);
        self.sort();
        self.seen = self.seen.and(other.seen);
        let removals = std::mem::replace(&mut self.removals, Removals::NONE);
        let mut removals = removals.iter().chain(other.removals.iter()).cloned();
        removals.try_fold(self, Self::removing)
    }

    /// The part of them for a shard that holds the partitions `holds` says.
    #[must_use]
    pub fn share(&self, holds: impl Fn(Vgp) -> bool) -> Self {
        let edges = self.edges.iter().filter_map(|edge| edge.share(&holds));
        let removals = self.removals.iter().map(|of| of.share(&holds));
        Self {
            edges: edges.collect(),
            removals: removals
                .filter(|of| of.vgps().next().is_some())
                .fold(Removals::NONE, Removals::and),
            seen: self.seen.within(&holds),
        }
    }

    /// Whether it changes nothing, and nothing was read.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.is_read_only() && self.seen.is_empty()
    }

    /// Whether it changes nothing.
    #[must_use]
    pub const fn is_read_only(&self) -> bool {
        self.edges.is_empty() && self.removals.is_empty()
    }

    /// Each change to an edge named, of those alike the removals first.
    pub fn iter(&self) -> impl Iterator<Item = &EdgeIntent> {
        self.edges.iter()
    }

    /// Each removal of a vertex.
    pub fn removals(&self) -> impl Iterator<Item = &Removal> {
        self.removals.iter()
    }

    /// Whether each read finds the same still, as `find` finds it now.
    pub(crate) fn is_borne_out(&self, find: impl Fn(&GraphRead) -> Finding) -> bool {
        self.seen.bear_out(find)
    }

    /// The partitions they change, in no order, some more than once.
    pub fn vgps(&self) -> impl Iterator<Item = Vgp> + '_ {
        let edges = self.edges.iter().flat_map(EdgeIntent::vgps);
        edges.chain(self.removals.iter().flat_map(Removal::vgps))
    }

    /// The partitions they change or were read, as [`Self::vgps`] tells
    /// them.
    pub fn reached(&self) -> impl Iterator<Item = Vgp> + '_ {
        self.vgps().chain(self.seen.reads().map(GraphRead::vgp))
    }

    /// Whether one of these removes `vertex`: nothing else may change what
    /// it has until that is decided.
    fn removes(&self, vertex: GlobalVertexId) -> bool {
        self.removals.iter().any(|of| of.vertex() == vertex)
    }

    /// Whether they are in the way of a change to what `vertex` has of its
    /// own, its labels and properties: one removes it, or that was read.
    #[must_use]
    pub fn holds(&self, vertex: GlobalVertexId) -> bool {
        let own = |read: &GraphRead| matches!(read, GraphRead::Property(..) | GraphRead::Labels(_));
        let mut seen = self.seen.reads();
        self.removes(vertex) || seen.any(|read| own(read) && read.vertex() == vertex)
    }

    /// Whether `read` may find something else once these are carried out.
    pub(crate) fn changes(&self, read: &GraphRead) -> bool {
        let vertex = read.vertex();
        let own = matches!(read, GraphRead::Property(..) | GraphRead::Labels(_));
        // A vertex removed may have edges in every partition its removal
        // reaches.
        let mut removals = self.removals.iter();
        self.edges.iter().any(|edge| edge.changes(read))
            || removals.any(|of| of.vertex() == vertex || (!own && of.reaches(vertex.vgp())))
    }

    /// Whether any change of `other` is in the way of one of these, or of
    /// what was read, or one of these of what `other` read.
    #[must_use]
    pub fn contends(&self, other: &Self) -> bool {
        self.edges.iter().any(|intent| other.has_contending(intent))
            || self.removals.iter().any(|removal| other.hinders(removal))
            || other.removals.iter().any(|removal| self.hinders(removal))
            || self.seen.reads().any(|read| other.changes(read))
            || other.seen.reads().any(|read| self.changes(read))
    }

    /// Whether one of these changes the edge of `intent` in its way.
    fn has_contending(&self, intent: &EdgeIntent) -> bool {
        let first = self.edges.partition_point(|at| at.ends < intent.ends);
        let alike = self.edges.iter().skip(first);
        let mut alike = alike.take_while(|at| at.ends == intent.ends);
        alike.any(|at| at.contends(intent))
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
        self.removals.encode(out)?;
        self.seen.encode(out)?;
        Ok(())
    }

    /// Takes the changes off the front of `reader`.
    ///
    /// # Errors
    ///
    /// As [`EdgeIntent::decode`], and [`DecodeError::Invalid`] when a
    /// removal names its partitions out of order or a vertex removed before,
    /// or whose edge is changed.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let count = reader.read::<u32>()?;
        let edges = (0..count).map(|_| EdgeIntent::decode(reader));
        let mut intents = edges.collect::<Result<Self, _>>()?;
        for removal in Removals::decode(reader)? {
            intents = intents.removing(removal).ok_or(DecodeError::Invalid)?;
        }
        Ok(intents.having_seen(Sightings::decode(reader)?))
    }
}

#[cfg(test)]
mod tests {
    use lara_graph::{EdgeLabel, NodeId};
    use proptest::prelude::*;

    use super::*;
    use crate::read::Neighbors;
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
    fn an_edge_changes_what_is_read_at_the_ends_held() {
        let whole = EdgeIntent::link(ends(1, 2));
        let [leaving, entering] = whole.halves();
        let (from, to) = (whole.ends().from(), whole.ends().to());
        let along = |vertex, direction| {
            GraphRead::Neighbors(Neighbors::new(vertex, EdgeLabel::new(2), direction))
        };
        let reads = [
            along(from, Direction::Outgoing),
            along(to, Direction::Outgoing),
            along(from, Direction::Incoming),
            along(to, Direction::Incoming),
            GraphRead::Incident(from, 9),
            GraphRead::Incident(to, 9),
            GraphRead::Between(whole.ends()),
        ];
        let changed = |intent: EdgeIntent| reads.map(|read| intent.changes(&read));
        let leaves = [true, false, false, false, true, false, true];
        let enters = [false, false, false, true, false, true, false];
        assert_eq!(changed(leaving), leaves);
        assert_eq!(changed(entering), enters);
        let either = [true, false, false, true, true, true, true];
        assert_eq!(changed(whole), either);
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
        fn a_shards_changes_contend_with_another_s_where_one_does(
            some in proptest::collection::vec(few(), 0..4),
            others in proptest::collection::vec(few(), 0..4),
        ) {
            let set: EdgeIntents = some.iter().copied().collect();
            let alike = set.iter().zip(set.iter().skip(1)).filter(|(one, next)| one.ends() == next.ends());
            for (one, next) in alike {
                prop_assert!(one.act() == Act::Unlink || next.act() != Act::Unlink, "those removed first");
            }
            prop_assert_eq!(set.iter().count(), some.len(), "each kept");
            let mut out = Vec::new();
            set.encode(&mut out).unwrap();
            prop_assert_eq!(EdgeIntents::decode(&mut Reader::new(&out)), Ok(set.clone()));
            let rest: EdgeIntents = others.iter().copied().collect();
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
    fn an_edge_of_a_vertex_removed_beside_it_is_refused() {
        let mut out = 1_u32.to_le_bytes().to_vec();
        EdgeIntent::unlink(ends(1, 2)).encode(&mut out);
        let of = GlobalVertexId::new(Vgp::new(2), NodeId::new(4));
        let removals = Removals::from(Removal::new(of, []));
        removals.encode(&mut out).unwrap();
        out.extend_from_slice(&0_u32.to_le_bytes());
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
