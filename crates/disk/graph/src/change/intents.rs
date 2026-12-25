//! What a shard does in a transaction across shards: its part of it.
//!
//! ```text
//! intents = u32(count) intent* u32(count) removal* u32(count) own*
//!           u32(count) addition* sightings
//! ```
//!
//! `intent` is as [`EdgeIntent`]'s module writes it, `removal` as
//! [`Removal`]'s, `own` a [`Change`] to a label or a property, `addition` the
//! `u64` of a vertex and `sightings` as [`Sightings`]'.

use std::num::TryFromIntError;
use std::ops::RangeInclusive;

use oleaph_codec::{DecodeError, Reader};

use crate::change::Change;
use crate::change::own::OwnChange;
use crate::change::seen::{Sightings, Sought};
use crate::found::Finding;
use crate::id::{GlobalVertexId, Vgp};
use crate::intent::EdgeIntent;
use crate::read::GraphRead;
use crate::read::Roster;
use crate::removal::{Removal, Removals};

/// What one shard means to change in one transaction, and what that read of
/// the graph there.
///
/// It adds vertices, changes edges, removes vertices with theirs, and changes
/// what vertices have of their own.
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
    /// In the order they are made in.
    owned: Vec<OwnChange>,
    /// The vertices added, in the order their partitions number them in.
    /// Their labels are among what is `owned`.
    additions: Vec<GlobalVertexId>,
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

impl From<OwnChange> for EdgeIntents {
    fn from(change: OwnChange) -> Self {
        Self {
            owned: vec![change],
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
        owned: Vec::new(),
        additions: Vec::new(),
        seen: Sightings::NONE,
    };

    /// What `change` does to an edge, or to what a vertex has of its own, on
    /// a shard that holds all of it; `None` when it adds or removes a vertex.
    #[must_use]
    pub fn of(change: &Change) -> Option<Self> {
        let edge = change.intent().map(Self::from);
        edge.or_else(|| OwnChange::of(change).map(Self::from))
    }

    /// Puts the changes to edges in the order they are kept in. Those alike
    /// in all it goes by keep the order given, whatever they carry.
    fn sort(&mut self) {
        self.edges.sort_by_key(EdgeIntent::order);
    }

    /// These and `removal`, unless one of them changes its vertex or an edge
    /// of it, or removes it already.
    #[must_use]
    pub fn removing(mut self, removal: Removal) -> Option<Self> {
        let apart = !self.removes(removal.vertex()) && !self.changes_of(&removal);
        self.removals = self.removals.and(removal);
        apart.then_some(self)
    }

    /// These and `change`, after them, unless it is of no label and no
    /// property, or one of them removes its vertex.
    #[must_use]
    pub fn owning(mut self, change: &Change) -> Option<Self> {
        let change = OwnChange::of(change)?;
        let apart = !self.removes(change.vertex());
        self.owned.push(change);
        apart.then_some(self)
    }

    /// These and the addition of `vertex`, under the number its call was told
    /// it has, after them. What it gets of its own is changed besides
    /// ([`Self::owning`]).
    #[must_use]
    pub fn adding(mut self, vertex: GlobalVertexId) -> Self {
        self.additions.push(vertex);
        self
    }

    /// These, of a transaction that read `seen` there.
    #[must_use]
    pub fn having_seen(self, seen: Sightings) -> Self {
        Self { seen, ..self }
    }

    /// These and those of `other`, unless one changes a vertex, or an edge of
    /// it, that the other removes.
    #[must_use]
    pub fn and(mut self, other: Self) -> Option<Self> {
        self.edges.extend(other.edges);
        self.owned.extend(other.owned);
        self.additions.extend(other.additions);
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
        let owned = self.owned.iter().filter(|of| holds(of.vertex().vgp()));
        let additions = self.additions.iter();
        let additions = additions.filter(|of| holds(of.vgp()));
        Self {
            edges: edges.collect(),
            removals: removals
                .filter(|of| of.vgps().next().is_some())
                .fold(Removals::NONE, Removals::and),
            owned: owned.cloned().collect(),
            additions: additions.copied().collect(),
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
        self.edges.is_empty()
            && self.removals.is_empty()
            && self.owned.is_empty()
            && self.additions.is_empty()
    }

    /// Each change to an edge named, of those alike the removals first.
    pub fn iter(&self) -> impl Iterator<Item = &EdgeIntent> {
        self.edges.iter()
    }

    /// The changes to edges, those with the same ends together, the removals
    /// first.
    pub(crate) fn alike(&self) -> impl Iterator<Item = &[EdgeIntent]> {
        self.edges.chunk_by(|one, next| one.ends() == next.ends())
    }

    /// Each removal of a vertex.
    pub fn removals(&self) -> impl Iterator<Item = &Removal> {
        self.removals.iter()
    }

    /// Each change to what a vertex has of its own, in the order they are
    /// made in.
    pub fn owned(&self) -> impl Iterator<Item = &Change> {
        self.owned.iter().map(OwnChange::change)
    }

    /// Each vertex added, in the order its partition numbers them in.
    pub fn additions(&self) -> impl Iterator<Item = GlobalVertexId> {
        self.additions.iter().copied()
    }

    /// Whether what was read is the same still, as `find` and `list` find it
    /// now.
    pub(crate) fn is_borne_out(
        &self,
        find: impl Fn(&GraphRead) -> Finding,
        list: impl Fn(&Roster) -> Vec<GlobalVertexId>,
    ) -> bool {
        self.seen.bear_out(find, list)
    }

    /// The partitions they change, in no order, some more than once.
    pub fn vgps(&self) -> impl Iterator<Item = Vgp> + '_ {
        let edges = self.edges.iter().flat_map(EdgeIntent::vgps);
        let owned = self.owned.iter().map(|of| of.vertex().vgp());
        let additions = self.additions.iter().map(|of| of.vgp());
        edges
            .chain(self.removals.iter().flat_map(Removal::vgps))
            .chain(owned)
            .chain(additions)
    }

    /// The partitions they change, as [`Self::vgps`] tells them, and those
    /// that were read: together, those that were read at once.
    pub fn reached(&self) -> impl Iterator<Item = RangeInclusive<Vgp>> + '_ {
        self.vgps().map(|vgp| vgp..=vgp).chain(self.seen.vgps())
    }

    /// Whether a list that was read may be another once `addition`, of a
    /// vertex not numbered yet, is made: another change is told by
    /// [`Self::contends`].
    #[must_use]
    pub fn listed_before(&self, addition: &Change) -> bool {
        let gains = |labels| {
            self.seen.sought().any(|sought| match sought {
                Sought::Roster(roster) => roster.may_gain(addition.vgps(), labels),
                Sought::Read(_) => false,
            })
        };
        addition.newcomer().is_some_and(gains)
    }

    /// Whether one of these removes `vertex`: nothing else may change what
    /// it has until that is decided.
    fn removes(&self, vertex: GlobalVertexId) -> bool {
        self.removals.iter().any(|of| of.vertex() == vertex)
    }

    /// Whether `sought` may be found otherwise once these are carried out.
    fn turns(&self, sought: &Sought) -> bool {
        match sought {
            Sought::Read(read) => self.changes(read),
            Sought::Roster(roster) => self.moves_on(roster),
        }
    }

    /// Whether `roster` may find other vertices once these are carried out.
    pub(crate) fn moves_on(&self, roster: &Roster) -> bool {
        // A vertex added has its labels among what is owned.
        let mut owned = self.owned.iter();
        let mut additions = self.additions.iter();
        let mut removals = self.removals.iter();
        owned.any(|change| roster.may_find(change.vertex(), |label| change.is_of_label(label)))
            || additions.any(|vertex| roster.may_find(*vertex, |_| false))
            || removals.any(|of| roster.may_find(of.vertex(), |_| true))
    }

    /// Whether `read` may find something else once these are carried out.
    #[must_use]
    pub fn changes(&self, read: &GraphRead) -> bool {
        // How many vertices a partition numbered changed as these were
        // prepared.
        let Some(vertex) = read.vertex() else {
            return false;
        };
        let own = matches!(read, GraphRead::Property(..) | GraphRead::Labels(_));
        // A vertex removed may have edges in every partition its removal
        // reaches.
        let mut removals = self.removals.iter();
        self.edges.iter().any(|edge| edge.changes(read))
            || self.owned.iter().any(|change| change.changes(read))
            || self.additions.contains(&vertex)
            || removals.any(|of| of.vertex() == vertex || (!own && of.reaches(vertex.vgp())))
    }

    /// Whether any change of `other` is in the way of one of these, or of
    /// what was read, or one of these of what `other` read.
    ///
    /// Two that add a vertex under one number are not in each other's way:
    /// the shard keeps the number for the part it prepared, and refuses the
    /// other at once.
    #[must_use]
    pub fn contends(&self, other: &Self) -> bool {
        if self.additions.iter().any(|of| other.additions.contains(of)) {
            return false;
        }
        self.edges.iter().any(|intent| other.has_contending(intent))
            || self
                .owned
                .iter()
                .any(|change| other.owns_contending(change))
            || self.removals.iter().any(|removal| other.hinders(removal))
            || other.removals.iter().any(|removal| self.hinders(removal))
            || self.seen.sought().any(|sought| other.turns(sought))
            || other.seen.sought().any(|sought| self.turns(sought))
    }

    /// Whether one of these changes the edge of `intent` in its way.
    fn has_contending(&self, intent: &EdgeIntent) -> bool {
        let first = self.edges.partition_point(|at| at.ends() < intent.ends());
        let alike = self.edges.iter().skip(first);
        let mut alike = alike.take_while(|at| at.ends() == intent.ends());
        alike.any(|at| at.contends(intent))
    }

    /// Whether one of these changes a vertex's own in the way of `change`.
    fn owns_contending(&self, change: &OwnChange) -> bool {
        self.owned.iter().any(|other| other.contends(change))
    }

    /// Whether one of these is in the way of `removal`.
    fn hinders(&self, removal: &Removal) -> bool {
        self.changes_of(removal) || self.removals.iter().any(|other| other.contends(removal))
    }

    /// Whether one of these changes the vertex of `removal`, or an edge of
    /// it.
    fn changes_of(&self, removal: &Removal) -> bool {
        let mut owned = self.owned.iter();
        self.edges.iter().any(|edge| edge.goes_with(removal))
            || owned.any(|change| change.vertex() == removal.vertex())
    }

    /// Appends the changes as the module docs write them.
    ///
    /// # Errors
    ///
    /// When there are more than a `u32` counts.
    pub fn encode(&self, out: &mut Vec<u8>) -> Result<(), TryFromIntError> {
        put_count(out, self.edges.len())?;
        self.edges.iter().for_each(|intent| intent.encode(out));
        self.removals.encode(out)?;
        put_count(out, self.owned.len())?;
        self.owned.iter().for_each(|change| change.encode(out));
        put_count(out, self.additions.len())?;
        for addition in &self.additions {
            out.extend_from_slice(&addition.to_bits().to_le_bytes());
        }
        self.seen.encode(out)?;
        Ok(())
    }

    /// Takes the changes off the front of `reader`.
    ///
    /// # Errors
    ///
    /// As [`EdgeIntent::decode`], and [`DecodeError::Invalid`] when a
    /// removal names its partitions out of order or a vertex removed before,
    /// or that is changed or whose edge is.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let count = reader.read::<u32>()?;
        let edges = (0..count).map(|_| EdgeIntent::decode(reader));
        let mut intents = edges.collect::<Result<Self, _>>()?;
        for removal in Removals::decode(reader)? {
            intents = intents.removing(removal).ok_or(DecodeError::Invalid)?;
        }
        for _ in 0..reader.read::<u32>()? {
            intents = intents
                .owning(&Change::decode(reader)?)
                .ok_or(DecodeError::Invalid)?;
        }
        for _ in 0..reader.read::<u32>()? {
            intents = intents.adding(GlobalVertexId::decode(reader)?);
        }
        Ok(intents.having_seen(Sightings::decode(reader)?))
    }
}

/// Appends `count`, of what comes next.
fn put_count(out: &mut Vec<u8>, count: usize) -> Result<(), TryFromIntError> {
    out.extend_from_slice(&u32::try_from(count)?.to_le_bytes());
    Ok(())
}

#[cfg(test)]
mod tests {
    use lara_graph::{EdgeLabel, NodeId, NodeLabel};
    use proptest::prelude::*;

    use super::*;
    use crate::id::Ends;

    fn ends(from: u16, to: u16) -> Ends {
        let vertex = |vgp| GlobalVertexId::new(Vgp::new(vgp), NodeId::new(4));
        Ends::new(vertex(from), EdgeLabel::new(2), vertex(to))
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
        fn a_shards_changes_contend_with_another_s_where_one_does(
            some in proptest::collection::vec(few(), 0..4),
            others in proptest::collection::vec(few(), 0..4),
        ) {
            let set: EdgeIntents = some.iter().copied().collect();
            let alike = set.iter().zip(set.iter().skip(1)).filter(|(one, next)| one.ends() == next.ends());
            for (one, next) in alike {
                prop_assert!(one.pick().is_some() || next.pick().is_none(), "those removed first");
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
    fn a_part_tells_the_vertices_it_adds() {
        let of = |vgp| GlobalVertexId::new(Vgp::new(vgp), NodeId::new(9));
        let both = EdgeIntents::NONE.adding(of(4)).adding(of(3));
        assert!(!both.is_read_only() && !both.is_empty());
        assert!(both.additions().eq([of(4), of(3)]), "in order");
        assert_eq!(both.vgps().map(Vgp::get).collect::<Vec<_>>(), [4, 3]);
        let mut out = Vec::new();
        both.encode(&mut out).unwrap();
        assert_eq!(
            EdgeIntents::decode(&mut Reader::new(&out)),
            Ok(both.clone())
        );
        let share = both.share(|vgp| vgp == Vgp::new(3));
        assert_eq!(share, EdgeIntents::NONE.adding(of(3)));
        assert_eq!(EdgeIntents::NONE.adding(of(4)).and(share), Some(both));
        let labeled = |vgp| {
            let (vertex, label) = (of(vgp), NodeLabel::new(1));
            let label = Change::AddNodeLabel { vertex, label };
            EdgeIntents::NONE.owning(&label).unwrap()
        };
        assert!(labeled(3).contends(&labeled(3)), "one vertex");
        let added = labeled(3).adding(of(3));
        assert!(!added.contends(&added), "one of them is refused at once");
        assert!(added.contends(&labeled(3).adding(of(4))), "of another");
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

    fn labels(vgp: u16) -> EdgeIntents {
        EdgeIntents::from(owned(vgp))
    }

    fn owned(vgp: u16) -> OwnChange {
        let vertex = GlobalVertexId::new(Vgp::new(vgp), NodeId::new(4));
        let label = NodeLabel::new(1);
        OwnChange::of(&Change::AddNodeLabel { vertex, label }).unwrap()
    }

    #[test]
    fn a_change_to_a_vertex_is_in_the_way_of_its_removal_and_of_its_like() {
        let removal = |vgp| Removal::new(GlobalVertexId::new(Vgp::new(vgp), NodeId::new(4)), []);
        let change = labels(1);
        assert!(!change.is_read_only() && change.vgps().eq([Vgp::new(1)]));
        assert!(change.contends(&labels(1)) && !change.contends(&labels(2)));
        let edge = EdgeIntents::from(EdgeIntent::unlink(ends(1, 2)));
        assert!(!change.contends_either_way(&edge), "an edge of it");
        for (vgp, waits) in [(1, true), (2, false)] {
            let removal = EdgeIntents::from(removal(vgp));
            assert_eq!(removal.contends(&change), waits, "at {vgp}");
            assert_eq!(change.contends(&removal), waits, "at {vgp}");
        }
        assert!(change.clone().removing(removal(1)).is_none());
        assert!(
            EdgeIntents::from(removal(1))
                .owning(owned(1).change())
                .is_none()
        );
        let read = |vgp| GraphRead::Labels(owned(vgp).vertex());
        assert!(change.changes(&read(1)) && !change.changes(&read(2)));

        let both = change.clone().and(labels(2)).unwrap();
        assert!(both.owned().eq([owned(1).change(), owned(2).change()]));
        assert_eq!(both.share(|vgp| vgp == Vgp::new(1)), change);
        let mut out = Vec::new();
        both.encode(&mut out).unwrap();
        assert_eq!(EdgeIntents::decode(&mut Reader::new(&out)), Ok(both));
    }

    #[test]
    fn a_change_to_no_label_and_no_property_is_no_part_of_one() {
        let removed = Change::RemoveNode(owned(1).vertex());
        assert_eq!(EdgeIntents::NONE.owning(&removed), None);
        let mut out = Vec::new();
        EdgeIntents::NONE.encode(&mut out).unwrap();
        // Before the counts of the vertices added and of the reads.
        let end = out.len() - 12;
        out.truncate(end);
        out.extend_from_slice(&1_u32.to_le_bytes());
        removed.encode(&mut out).unwrap();
        let decoded = EdgeIntents::decode(&mut Reader::new(&out));
        assert_eq!(decoded, Err(DecodeError::Invalid));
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
}
