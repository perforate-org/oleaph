//! What is read of a graph, as it travels: something of a vertex and its
//! edges, what two vertices share, or which vertices there are, a page at a
//! time.
//!
//! ```text
//! neighbors = vertex u64 | step
//! read = 1 neighbors                 the vertices at the other ends
//!      | 2 neighbors                 those, with what each edge carries
//!      | 3 neighbors                 how many edges there are
//!      | 4 from u64 | label u16 | to u64   what each edge between carries
//!      | 5 vertex u64 | property u16 | 6 vertex u64   its value; its labels
//!      | 7 vertex u64 | most u32   its edges of every label
//!      | 8 vgp u32                 what room a partition has
//!      | 9 vertex u64              its value of each property it has one of
//! common = vertex u64 | vertex u64 | step   where both lead
//! roster = labeled u8 (0 any | 1 label u16) | from u64 | through u16 | most u32
//! ```
//!
//! `step` is as [`Step::encode`] writes it.

use std::ops::RangeInclusive;

use lara_graph::{Direction, EdgeLabel, NodeId, NodeLabel};
use oleaph_codec::{DecodeError, Reader};

use crate::change::spot::{self, Spots};
use crate::id::{Ends, GlobalVertexId, Step, Vgp};
use crate::value::AnyProperty;

const NEIGHBORS: u8 = 1;
const EDGES: u8 = 2;
const DEGREE: u8 = 3;
const BETWEEN: u8 = 4;
const PROPERTY: u8 = 5;
const LABELS: u8 = 6;
const INCIDENT: u8 = 7;
const ROOM: u8 = 8;
const PROPERTIES: u8 = 9;

const ANY: u8 = 0;
const LABELED: u8 = 1;

/// A read of one vertex, or of a partition, which one partition answers,
/// whatever it asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum GraphRead {
    /// The vertices at the other end of its edges: [`Neighbors`].
    Neighbors(Neighbors),
    /// Those, each with what its edge carries: [`EdgesDirected`](crate::EdgesDirected).
    Edges(Neighbors),
    /// How many edges it has: [`Degree`](crate::Degree).
    Degree(Neighbors),
    /// What each edge from it to another vertex carries: [`EdgesBetween`](crate::EdgesBetween).
    Between(Ends),
    /// What it has under a property: [`PropertyOf`](crate::PropertyOf).
    Property(GlobalVertexId, AnyProperty),
    /// What it has under each property:
    /// [`PropertiesOf`](crate::PropertiesOf).
    Properties(GlobalVertexId),
    /// Its labels: [`NodeLabels`](crate::NodeLabels).
    Labels(GlobalVertexId),
    /// Its edges of every label, no more than so many:
    /// [`Incident`](crate::Incident).
    Incident(GlobalVertexId, u32),
    /// The number the next vertex of a partition gets, and how large the
    /// partition is: where a call that runs away from it may add one.
    Room(Vgp),
}

impl GraphRead {
    /// Where the read looks: what it found stands until a change shows there.
    /// `None` for one that looks at more than changes tell of.
    #[must_use]
    pub fn spots(&self) -> Option<Spots> {
        spot::read(self)
    }

    /// The vertex it reads, if it reads one.
    #[must_use]
    pub const fn vertex(&self) -> Option<GlobalVertexId> {
        match self {
            Self::Neighbors(of) | Self::Edges(of) | Self::Degree(of) => Some(of.vertex),
            Self::Between(ends) => Some(ends.from()),
            Self::Property(vertex, _)
            | Self::Properties(vertex)
            | Self::Labels(vertex)
            | Self::Incident(vertex, _) => Some(*vertex),
            Self::Room(_) => None,
        }
    }

    /// The read of how many edges it finds, if it finds all of a kind that a
    /// vertex has.
    #[must_use]
    pub const fn degree(&self) -> Option<Self> {
        match self {
            Self::Neighbors(of) | Self::Edges(of) => Some(Self::Degree(*of)),
            Self::Degree(_)
            | Self::Between(_)
            | Self::Property(..)
            | Self::Properties(_)
            | Self::Labels(_)
            | Self::Incident(..)
            | Self::Room(_) => None,
        }
    }

    /// The partition, or the one that holds the vertex: where the read goes.
    #[must_use]
    pub const fn vgp(&self) -> Vgp {
        match self {
            Self::Neighbors(of) | Self::Edges(of) | Self::Degree(of) => of.vertex.vgp(),
            Self::Between(ends) => ends.from().vgp(),
            Self::Property(vertex, _)
            | Self::Properties(vertex)
            | Self::Labels(vertex)
            | Self::Incident(vertex, _) => vertex.vgp(),
            Self::Room(vgp) => *vgp,
        }
    }

    /// Whether it reads what a vertex has of its own, whatever its edges are.
    pub(crate) const fn is_of_its_own(&self) -> bool {
        matches!(
            self,
            Self::Property(..) | Self::Properties(_) | Self::Labels(_)
        )
    }

    /// Whether it and `next` read the neighbors of vertices
    /// along one step, or both the edges, or both all their properties, which
    /// are found faster together where they are of one graph.
    pub(crate) fn goes_with(&self, next: &Self) -> bool {
        match (self, next) {
            (Self::Neighbors(one), Self::Neighbors(other))
            | (Self::Edges(one), Self::Edges(other)) => one.step == other.step,
            (Self::Properties(_), Self::Properties(_)) => true,
            _ => false,
        }
    }

    /// The bytes it travels as, which name it among others.
    pub(crate) fn key(&self) -> Vec<u8> {
        let mut key = Vec::new();
        self.encode(&mut key);
        key
    }

    /// Appends the read as the module docs write it.
    pub fn encode(&self, out: &mut Vec<u8>) {
        match self {
            Self::Neighbors(of) => of.encode(NEIGHBORS, out),
            Self::Edges(of) => of.encode(EDGES, out),
            Self::Degree(of) => of.encode(DEGREE, out),
            Self::Between(ends) => {
                out.push(BETWEEN);
                ends.encode(out);
            }
            Self::Property(vertex, property) => {
                out.push(PROPERTY);
                out.extend_from_slice(&vertex.to_bits().to_le_bytes());
                out.extend_from_slice(&property.id().to_le_bytes());
            }
            Self::Properties(vertex) => {
                out.push(PROPERTIES);
                out.extend_from_slice(&vertex.to_bits().to_le_bytes());
            }
            Self::Labels(vertex) => {
                out.push(LABELS);
                out.extend_from_slice(&vertex.to_bits().to_le_bytes());
            }
            Self::Incident(vertex, most) => {
                out.push(INCIDENT);
                out.extend_from_slice(&vertex.to_bits().to_le_bytes());
                out.extend_from_slice(&most.to_le_bytes());
            }
            Self::Room(vgp) => {
                out.push(ROOM);
                vgp.encode(out);
            }
        }
    }

    /// Takes one read off the front of `reader`.
    ///
    /// # Errors
    ///
    /// [`DecodeError::Tag`] for a read or a direction this build does not
    /// know, [`DecodeError::Invalid`] for a vertex with a reserved bit set,
    /// and [`DecodeError::Truncated`] when the input ends inside the read.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(match reader.read::<u8>()? {
            NEIGHBORS => Self::Neighbors(Neighbors::decode(reader)?),
            EDGES => Self::Edges(Neighbors::decode(reader)?),
            DEGREE => Self::Degree(Neighbors::decode(reader)?),
            BETWEEN => Self::Between(Ends::decode(reader)?),
            PROPERTY => {
                let vertex = GlobalVertexId::decode(reader)?;
                Self::Property(vertex, AnyProperty::new(reader.read::<u16>()?))
            }
            PROPERTIES => Self::Properties(GlobalVertexId::decode(reader)?),
            LABELS => Self::Labels(GlobalVertexId::decode(reader)?),
            INCIDENT => {
                let vertex = GlobalVertexId::decode(reader)?;
                Self::Incident(vertex, reader.read::<u32>()?)
            }
            ROOM => Self::Room(Vgp::decode(reader)?),
            other => return Err(DecodeError::Tag(other)),
        })
    }
}

/// The vertices at the other end of a vertex's edges of one label in one
/// direction, once for each edge, in its graph's order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Neighbors {
    vertex: GlobalVertexId,
    step: Step,
}

impl Neighbors {
    /// The neighbors of `vertex` along its edges of `label` in
    /// `direction`.
    #[must_use]
    pub const fn new(vertex: GlobalVertexId, label: EdgeLabel, direction: Direction) -> Self {
        Self::along(vertex, Step::new(label, direction))
    }

    /// The vertices that `step` leads to from `vertex`.
    #[must_use]
    pub const fn along(vertex: GlobalVertexId, step: Step) -> Self {
        Self { vertex, step }
    }

    /// The vertex whose neighbors it reads.
    #[must_use]
    pub const fn vertex(&self) -> GlobalVertexId {
        self.vertex
    }

    /// The label of the edges it follows.
    #[must_use]
    pub const fn label(&self) -> EdgeLabel {
        self.step.label()
    }

    /// The direction it follows them in.
    #[must_use]
    pub const fn direction(&self) -> Direction {
        self.step.direction()
    }

    /// Appends `tag`, then these as the module docs write them.
    fn encode(&self, tag: u8, out: &mut Vec<u8>) {
        out.push(tag);
        out.extend_from_slice(&self.vertex.to_bits().to_le_bytes());
        self.step.encode(out);
    }

    /// Takes them off the front of `reader`.
    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let vertex = GlobalVertexId::decode(reader)?;
        let step = Step::decode(reader)?;
        Ok(Self { vertex, step })
    }
}

/// The vertices that one step leads to from both of two, each once,
/// ascending.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Common {
    of: [GlobalVertexId; 2],
    step: Step,
}

impl Common {
    /// The vertices that `step` leads to from both of `of`.
    #[must_use]
    pub const fn new(of: [GlobalVertexId; 2], step: Step) -> Self {
        Self { of, step }
    }

    /// The two vertices.
    pub(crate) const fn of(&self) -> [GlobalVertexId; 2] {
        self.of
    }

    /// The step.
    pub(crate) const fn step(&self) -> Step {
        self.step
    }

    /// What there is to read of each of the two, for [`Self::among`].
    #[must_use]
    pub fn reads(&self) -> [Neighbors; 2] {
        self.of.map(|vertex| Neighbors::along(vertex, self.step))
    }

    /// What it finds when its [`Self::reads`] find `one` and `other`.
    #[must_use]
    pub fn among(
        mut one: Vec<GlobalVertexId>,
        mut other: Vec<GlobalVertexId>,
    ) -> Vec<GlobalVertexId> {
        one.sort_unstable();
        one.dedup();
        other.sort_unstable();
        let mut ahead = other.into_iter().peekable();
        one.retain(|vertex| {
            while ahead.next_if(|next| next < vertex).is_some() {}
            ahead.peek() == Some(vertex)
        });
        one
    }

    /// Appends it as the module docs write it.
    pub fn encode(&self, out: &mut Vec<u8>) {
        for vertex in self.of {
            out.extend_from_slice(&vertex.to_bits().to_le_bytes());
        }
        self.step.encode(out);
    }

    /// Takes one off the front of `reader`.
    ///
    /// # Errors
    ///
    /// [`DecodeError::Invalid`] for a vertex with a reserved bit set, and as
    /// [`Step::decode`].
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let one = GlobalVertexId::decode(reader)?;
        let other = GlobalVertexId::decode(reader)?;
        Ok(Self::new([one, other], Step::decode(reader)?))
    }
}

/// The vertices of the partitions from one to another, or those of them
/// that carry a label, ascending, no more than so many.
///
/// Unlike a [`GraphRead`](crate::GraphRead) it names no vertex, so one
/// shard answers it for as many partitions in a row as it holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Roster {
    label: Option<NodeLabel>,
    from: GlobalVertexId,
    through: Vgp,
    most: u32,
}

impl Roster {
    /// Where the roster looks, as [`GraphRead::spots`] says of a read.
    #[must_use]
    pub fn spots(&self) -> Spots {
        spot::roster(self)
    }

    /// Where it looked to list `page`: no further than its last, if that is as
    /// many as it wants.
    #[must_use]
    pub fn spots_to(&self, page: &[GlobalVertexId]) -> Spots {
        spot::page(self, page)
    }

    /// The most vertices one finds.
    pub const MOST: u32 = 1 << 14;

    /// The vertices of `partitions` that carry `label`, or all of them with
    /// none: the first `most`, or [`Self::MOST`] when that is fewer.
    #[must_use]
    pub const fn new(label: Option<NodeLabel>, partitions: RangeInclusive<Vgp>, most: u32) -> Self {
        Self {
            label,
            from: partitions.start().first(),
            through: *partitions.end(),
            most: if most < Self::MOST { most } else { Self::MOST },
        }
    }

    /// The label the vertices carry, if it asks for one.
    #[must_use]
    pub const fn label(&self) -> Option<NodeLabel> {
        self.label
    }

    /// The partitions it reads: whoever answers it holds them all.
    #[must_use]
    pub const fn partitions(&self) -> RangeInclusive<Vgp> {
        self.from.vgp()..=self.through
    }

    /// As much of it as reads `partitions`: `None` when that is nothing.
    #[must_use]
    pub fn within(&self, partitions: &RangeInclusive<Vgp>) -> Option<Self> {
        let cut = Self {
            from: self.from.max(partitions.start().first()),
            through: self.through.min(*partitions.end()),
            ..*self
        };
        (cut.from.vgp() <= cut.through).then_some(cut)
    }

    /// What is left to read once it found `page`: `None` when that was all.
    #[must_use]
    pub fn rest(&self, page: &[GlobalVertexId]) -> Option<Self> {
        let full = u32::try_from(page.len()).is_ok_and(|found| found >= self.most);
        let from = page.last().filter(|_| full)?.next()?;
        (from.vgp() <= self.through).then_some(Self { from, ..*self })
    }

    /// All that it finds and what it leaves for more of its kind, as `page`
    /// finds each: `None` when that is more than `limit`.
    ///
    /// # Errors
    ///
    /// Why a page was not found.
    pub fn whole<E>(
        self,
        limit: usize,
        mut page: impl FnMut(&Self) -> Result<Vec<GlobalVertexId>, E>,
    ) -> Result<Option<Vec<GlobalVertexId>>, E> {
        let mut listed = Vec::new();
        let mut next = Some(self);
        while let Some(roster) = next {
            let found = page(&roster)?;
            next = roster.rest(&found);
            listed.extend(found);
            if listed.len() > limit {
                return Ok(None);
            }
        }
        Ok(Some(listed))
    }

    /// The label and the vertex it starts with, which tell it from others of
    /// its kind.
    pub(crate) fn start(&self) -> (Option<u16>, GlobalVertexId) {
        (self.label.map(NodeLabel::id), self.from)
    }

    /// What is left to read once `page`, which starts where it does and may
    /// end before it, found `listed`: `None` when that was all.
    pub(crate) fn after(&self, page: &Self, listed: &[GlobalVertexId]) -> Option<Self> {
        if let Some(rest) = page.rest(listed) {
            return Some(Self {
                from: rest.from,
                ..*self
            });
        }
        let from = page.through.next()?.first();
        (from.vgp() <= self.through).then_some(Self { from, ..*self })
    }

    /// The vertices it may find.
    pub(crate) fn vertices(&self) -> RangeInclusive<GlobalVertexId> {
        self.from..=GlobalVertexId::new(self.through, NodeId::new(u32::MAX))
    }

    /// Whether it may find `vertex`, of the labels `carries` says.
    pub(crate) fn may_find(
        &self,
        vertex: GlobalVertexId,
        carries: impl Fn(NodeLabel) -> bool,
    ) -> bool {
        self.vertices().contains(&vertex) && self.label.is_none_or(carries)
    }

    /// Whether it may find a vertex yet to be added to one of `vgps` with
    /// `labels`.
    pub(crate) fn may_gain(
        &self,
        mut vgps: impl Iterator<Item = Vgp>,
        labels: &[NodeLabel],
    ) -> bool {
        self.label.is_none_or(|label| labels.contains(&label))
            && vgps.any(|vgp| self.partitions().contains(&vgp))
    }

    /// How many it finds at most.
    pub(crate) fn most(&self) -> usize {
        usize::try_from(self.most).unwrap_or(usize::MAX)
    }

    /// Appends it as the module docs write it.
    pub fn encode(&self, out: &mut Vec<u8>) {
        if let Some(label) = self.label {
            out.push(LABELED);
            out.extend_from_slice(&label.id().to_le_bytes());
        } else {
            out.push(ANY);
        }
        out.extend_from_slice(&self.from.to_bits().to_le_bytes());
        out.extend_from_slice(&self.through.get().to_le_bytes());
        out.extend_from_slice(&self.most.to_le_bytes());
    }

    /// Takes one off the front of `reader`.
    ///
    /// # Errors
    ///
    /// [`DecodeError::Tag`] when it says neither that it asks for a label nor
    /// that it does not, [`DecodeError::Invalid`] for a vertex with a reserved
    /// bit set or more than [`Self::MOST`] vertices, and
    /// [`DecodeError::Truncated`] when the input ends inside it.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let label = match reader.read::<u8>()? {
            ANY => None,
            LABELED => Some(NodeLabel::new(reader.read::<u16>()?)),
            other => return Err(DecodeError::Tag(other)),
        };
        let from = GlobalVertexId::decode(reader)?;
        let through = Vgp::decode(reader)?;
        let most = reader.read::<u32>()?;
        if most > Self::MOST {
            return Err(DecodeError::Invalid);
        }
        Ok(Self {
            label,
            from,
            through,
            most,
        })
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    fn vertices() -> impl Strategy<Value = GlobalVertexId> {
        (0..Vgp::COUNT, any::<u32>())
            .prop_map(|(vgp, node)| GlobalVertexId::new(Vgp::new(vgp), NodeId::new(node)))
    }

    fn reads() -> impl Strategy<Value = GraphRead> {
        let neighbors = || {
            let directions = prop_oneof![
                Just(Direction::Outgoing),
                Just(Direction::Incoming),
                Just(Direction::Undirected),
            ];
            (vertices(), any::<u16>(), directions).prop_map(|(vertex, label, direction)| {
                Neighbors::new(vertex, EdgeLabel::new(label), direction)
            })
        };
        let ends = (vertices(), any::<u16>(), vertices())
            .prop_map(|(from, label, to)| Ends::new(from, EdgeLabel::new(label), to));
        prop_oneof![
            neighbors().prop_map(GraphRead::Neighbors),
            neighbors().prop_map(GraphRead::Edges),
            neighbors().prop_map(GraphRead::Degree),
            ends.prop_map(GraphRead::Between),
            (vertices(), any::<u16>())
                .prop_map(|(vertex, id)| GraphRead::Property(vertex, AnyProperty::new(id))),
            vertices().prop_map(GraphRead::Properties),
            vertices().prop_map(GraphRead::Labels),
            (vertices(), any::<u32>()).prop_map(|(vertex, most)| GraphRead::Incident(vertex, most)),
            (0..Vgp::COUNT).prop_map(|vgp| GraphRead::Room(Vgp::new(vgp))),
        ]
    }

    proptest! {
        #[test]
        fn a_read_comes_back_as_it_went(read in reads()) {
            let mut out = Vec::new();
            read.encode(&mut out);
            let mut reader = Reader::new(&out);
            prop_assert_eq!(GraphRead::decode(&mut reader), Ok(read));
            prop_assert!(reader.finish().is_ok(), "read whole");
        }

        #[test]
        fn what_two_share_is_asked_for_as_it_went(
            of in [vertices(), vertices()],
            label: u16,
            is_back: bool,
        ) {
            let back = [Direction::Outgoing, Direction::Incoming];
            let direction = back[usize::from(is_back)];
            let common = Common::new(of, Step::new(EdgeLabel::new(label), direction));
            let mut out = Vec::new();
            common.encode(&mut out);
            let mut reader = Reader::new(&out);
            prop_assert_eq!(Common::decode(&mut reader), Ok(common));
            prop_assert!(reader.finish().is_ok(), "read whole");
        }

        #[test]
        fn any_bytes_decode_or_fail_without_panicking(bytes in proptest::collection::vec(any::<u8>(), 0..64)) {
            let _read = GraphRead::decode(&mut Reader::new(&bytes));
        }
    }

    #[test]
    fn a_read_of_all_edges_of_a_kind_has_a_degree() {
        let of = Neighbors::new(vertex(1, 2), EdgeLabel::new(3), Direction::Outgoing);
        for whole in [GraphRead::Neighbors(of), GraphRead::Edges(of)] {
            assert_eq!(whole.degree(), Some(GraphRead::Degree(of)), "{whole:?}");
        }
        for other in [GraphRead::Degree(of), GraphRead::Labels(vertex(1, 2))] {
            assert_eq!(other.degree(), None, "{other:?}");
        }
    }

    #[test]
    fn reads_of_a_kind_along_one_step_go_together() {
        let step =
            |vertex, label, direction| Neighbors::new(vertex, EdgeLabel::new(label), direction);
        let of = step(vertex(1, 2), 3, Direction::Outgoing);
        let near = step(vertex(1, 9), 3, Direction::Outgoing);
        let kinds = [GraphRead::Neighbors, GraphRead::Edges];
        for (kind, another) in kinds.into_iter().zip(kinds.into_iter().rev()) {
            let one = kind(of);
            assert!(one.goes_with(&kind(near)), "{one:?}");
            let far = step(vertex(2, 2), 3, Direction::Outgoing);
            assert!(one.goes_with(&kind(far)), "of another partition");
            for other in [
                kind(step(vertex(1, 2), 4, Direction::Outgoing)),
                kind(step(vertex(1, 2), 3, Direction::Incoming)),
                another(near),
                GraphRead::Labels(vertex(1, 2)),
            ] {
                assert!(!one.goes_with(&other), "{other:?}");
                assert!(!other.goes_with(&one), "{other:?}");
            }
        }
    }

    #[test]
    fn reads_of_all_properties_go_together() {
        let one = GraphRead::Properties(vertex(1, 2));
        assert!(one.goes_with(&GraphRead::Properties(vertex(1, 9))));
        assert!(one.goes_with(&GraphRead::Properties(vertex(2, 2))));
        assert!(!one.goes_with(&GraphRead::Labels(vertex(1, 2))));
    }

    #[test]
    fn unknown_tags_are_refused() {
        let decode = |bytes: &[u8]| GraphRead::decode(&mut Reader::new(bytes));
        assert_eq!(decode(&[10]), Err(DecodeError::Tag(10)), "of a read");
        let mut out = vec![NEIGHBORS];
        out.extend_from_slice(&0_u64.to_le_bytes());
        out.extend_from_slice(&0_u16.to_le_bytes());
        out.push(9);
        assert_eq!(decode(&out), Err(DecodeError::Tag(9)), "of a direction");
    }

    const LAST: u32 = u32::MAX;

    fn vertex(vgp: u32, node: u32) -> GlobalVertexId {
        GlobalVertexId::new(Vgp::new(vgp), NodeId::new(node))
    }

    fn partitions(first: u32, last: u32) -> RangeInclusive<Vgp> {
        Vgp::new(first)..=Vgp::new(last)
    }

    proptest! {
        #[test]
        fn a_roster_comes_back_as_it_went(
            label in proptest::option::of(any::<u16>()),
            (first, last) in (0..Vgp::COUNT, 0..Vgp::COUNT),
            most in any::<u32>(),
        ) {
            let roster = Roster::new(label.map(NodeLabel::new), partitions(first, last), most);
            let mut out = Vec::new();
            roster.encode(&mut out);
            let mut reader = Reader::new(&out);
            prop_assert_eq!(Roster::decode(&mut reader), Ok(roster));
            prop_assert!(reader.finish().is_ok(), "read whole");
        }

        #[test]
        fn any_bytes_are_a_roster_or_none(bytes in proptest::collection::vec(any::<u8>(), 0..64)) {
            let _roster = Roster::decode(&mut Reader::new(&bytes));
        }
    }

    #[test]
    fn what_is_left_begins_past_a_full_page() {
        let two = Roster::new(None, partitions(3, 4), 2);
        assert_eq!(two.vertices(), vertex(3, 0)..=vertex(4, LAST));
        assert_eq!(two.rest(&[vertex(3, 1)]), None, "a page that is not full");
        let rest = two.rest(&[vertex(3, 1), vertex(3, 7)]).unwrap_or(two);
        assert_eq!(rest.vertices(), vertex(3, 8)..=vertex(4, LAST));
        assert_eq!(rest.partitions(), partitions(3, 4));
        let next = two.rest(&[vertex(3, 1), vertex(3, LAST)]).unwrap_or(two);
        assert_eq!(next.partitions(), partitions(4, 4), "in the next partition");
        assert_eq!(two.rest(&[vertex(3, 1), vertex(4, LAST)]), None, "the last");
        let end = Roster::new(None, partitions(3, Vgp::LAST.get()), 1);
        assert_eq!(
            end.rest(&[vertex(Vgp::LAST.get(), LAST)]),
            None,
            "none past it"
        );
        assert_eq!(Roster::new(None, partitions(3, 4), 0).rest(&[]), None);
    }

    #[test]
    fn a_whole_roster_is_found_a_page_at_a_time() {
        let all = [(3, 0), (3, 4), (4, 1), (4, 2), (4, 7)].map(|(vgp, node)| vertex(vgp, node));
        let two = Roster::new(None, partitions(3, 4), 2);
        let mut pages = 0_usize;
        let mut whole = |limit| {
            pages = 0;
            two.whole(limit, |page| {
                pages = pages.saturating_add(1);
                let found = all.iter().filter(|of| page.vertices().contains(of));
                Ok::<_, ()>(found.take(2).copied().collect())
            })
        };
        assert_eq!(whole(5), Ok(Some(all.to_vec())), "as many as it may");
        assert_eq!(whole(4), Ok(None), "one more");
        assert_eq!(whole(1), Ok(None));
        assert_eq!(pages, 1, "no more is read then");
        assert_eq!(two.whole(5, |_| Err("no")), Err("no"));
    }

    #[test]
    fn what_is_left_past_a_page_begins_where_that_ended() {
        let two = Roster::new(None, partitions(3, 9), 2);
        let page = Roster::new(None, partitions(3, 4), 2);
        let full = two.after(&page, &[vertex(3, 1), vertex(3, 7)]);
        let past = full.map(|rest| rest.vertices());
        assert_eq!(past, Some(vertex(3, 8)..=vertex(9, LAST)));
        let next = two.after(&page, &[vertex(3, 1)]);
        assert_eq!(next, Some(Roster::new(None, partitions(5, 9), 2)));
        assert_eq!(two.after(&two, &[vertex(3, 1)]), None, "the last page");
        let end = Roster::new(None, partitions(3, Vgp::LAST.get()), 2);
        assert_eq!(end.after(&end, &[]), None, "none past it");
    }

    #[test]
    fn one_is_cut_to_the_partitions_it_shares() {
        let label = Some(NodeLabel::new(5));
        let roster = |first, last| Roster::new(label, partitions(first, last), 2);
        let all = roster(3, 9);
        assert_eq!(all.within(&partitions(0, 5)), Some(roster(3, 5)));
        assert_eq!(all.within(&partitions(9, 12)), Some(roster(9, 9)));
        assert_eq!(all.within(&partitions(10, 12)), None, "past it");
        assert_eq!(all.within(&partitions(0, 2)), None, "before it");
        let rest = all.rest(&[vertex(3, 1), vertex(4, 7)]).unwrap_or(all);
        let cut = rest.within(&partitions(0, 4)).unwrap_or(all);
        assert_eq!(
            cut.vertices(),
            vertex(4, 8)..=vertex(4, LAST),
            "from where it stood"
        );
    }

    #[test]
    fn one_asks_for_no_more_than_the_most() {
        let all = Roster::new(None, partitions(0, 1), u32::MAX);
        assert_eq!(all, Roster::new(None, partitions(0, 1), Roster::MOST));
        let mut out = Vec::new();
        all.encode(&mut out);
        let most = out.len().saturating_sub(4);
        out.truncate(most);
        out.extend_from_slice(&Roster::MOST.saturating_add(1).to_le_bytes());
        assert_eq!(
            Roster::decode(&mut Reader::new(&out)),
            Err(DecodeError::Invalid)
        );
        assert_eq!(
            Roster::decode(&mut Reader::new(&[2])),
            Err(DecodeError::Tag(2))
        );
    }
}
