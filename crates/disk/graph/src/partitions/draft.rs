//! Changes to a shard's partitions that may yet come to nothing: what a
//! call of a procedure makes of its graph as it runs.

use std::collections::{BTreeMap, BTreeSet};
use std::convert::Infallible;
use std::ops::RangeInclusive;

use crate::change::Change;
use crate::change::intents::EdgeIntents;
use crate::found::Finding;
use crate::id::{GlobalVertexId, Vgp};
use crate::intent::EdgeIntent;
use crate::partitions::{Applied, Effect, Error, Partitions};
use crate::read::{GraphRead, Roster};

/// Partitions as a run of reads and changes finds and leaves them, over
/// those a shard holds, which stay as they are until they take it in
/// ([`Drafted::adopt_into`]).
///
/// It copies them the first time it changes one, and a copy shares the pages
/// it does not write, so what a run costs is told by what it
/// changes. A change adds its vertices under the numbers they will have, and
/// the reads after a change see it.
#[derive(Debug)]
pub struct Draft<'held> {
    held: &'held Partitions,
    drafted: Drafted,
}

/// What a [`Draft`] made, once it no longer looks at the partitions it is
/// over.
#[derive(Debug, Default)]
pub struct Drafted {
    /// All of them as it left them, once it changed one.
    left: Option<Partitions>,
    /// The vertices added whose numbers are to be kept, while it did nothing
    /// else: that takes no copy.
    kept: Vec<GlobalVertexId>,
    /// Those it changed, or was to.
    changed: BTreeSet<Vgp>,
    made: Vec<(Change, Effect)>,
}

impl<'held> Draft<'held> {
    /// Nothing done yet over `held`.
    #[must_use]
    pub fn over(held: &'held Partitions) -> Self {
        Self {
            held,
            drafted: Drafted::default(),
        }
    }

    /// Runs `read` as [`Partitions::read`] does, after the changes made, and
    /// notes in `touched` what it reads.
    ///
    /// # Errors
    ///
    /// As [`Partitions::read`].
    pub fn read(&self, read: &GraphRead, touched: &mut Touched) -> Finding {
        touched.note_read(read);
        self.now().read(read)
    }

    /// Runs each of `reads` as [`Partitions::read_each`] does, after the
    /// changes made, and notes in `touched` what they read.
    pub fn read_each(&self, reads: &[GraphRead], touched: &mut Touched) -> Vec<Finding> {
        for read in reads {
            touched.note_read(read);
        }
        self.now().read_each(reads)
    }

    /// What `roster` finds after the changes made, which it notes in
    /// `touched`.
    pub fn list(&self, roster: &Roster, touched: &mut Touched) -> Vec<GlobalVertexId> {
        touched.note_roster(*roster);
        self.now().list(roster, |_| true)
    }

    /// Makes `change` as [`Partitions::make_beside`] does, after those made,
    /// and notes in `touched` what it changes, refused or not.
    ///
    /// # Errors
    ///
    /// As [`Partitions::make_beside`].
    pub fn make(
        &mut self,
        change: Change,
        promised: &[EdgeIntent],
        touched: &mut Touched,
    ) -> Result<Applied, Error> {
        if !self.drafted.kept.is_empty() {
            // Another goes after them.
            let _kept = self.changing();
        }
        let change = self.placed(change);
        self.drafted.changed.extend(self.vgps_of(&change));
        let left = self.changing();
        touched.note(&change, left);
        let effect = left.make_beside(&change, promised)?;
        let applied = effect.applied();
        self.drafted.made.push((change, effect));
        Ok(applied)
    }

    /// Keeps the numbers of the vertices `part`, of a transaction, adds
    /// until it is decided. It made no change.
    ///
    /// # Errors
    ///
    /// [`Error::Graph`] when a partition's graph has no room.
    pub fn reserve(&mut self, part: &EdgeIntents) -> Result<(), Error> {
        let added = part.additions().map(GlobalVertexId::vgp);
        self.drafted.changed.extend(added);
        let is_first = self.drafted.left.is_none() && self.drafted.kept.is_empty();
        if is_first && self.held.has_room_for(part) {
            self.drafted.kept.extend(part.additions());
            return Ok(());
        }
        self.changing().reserve(part.additions())
    }

    /// The partitions `change` would change, those the edges of a vertex it
    /// removes lead to among them.
    #[must_use]
    pub fn vgps_of(&self, change: &Change) -> BTreeSet<Vgp> {
        let mut vgps: BTreeSet<Vgp> = change.vgps().collect();
        if let Change::RemoveNode(vertex) = change
            && let Ok(removal) = self.now().removal_of(*vertex)
        {
            vgps.extend(removal.vgps());
        }
        vgps
    }

    /// What it made, for the partitions it is over to take in.
    #[must_use]
    pub fn into_drafted(self) -> Drafted {
        self.drafted
    }

    /// `change`, which adds a vertex where it says if it left that to the
    /// partitions.
    fn placed(&self, change: Change) -> Change {
        if let Change::PlaceNode { place, labels } = change {
            let grown = |vgp| Ok::<_, Infallible>(self.now().grown(vgp));
            let Ok(vgp) = place.choose(grown);
            Change::AddNode { vgp, labels }
        } else {
            change
        }
    }

    /// The partitions as the changes made left them.
    fn now(&self) -> &Partitions {
        self.drafted.left.as_ref().unwrap_or(self.held)
    }

    /// As [`Self::now`], to change.
    fn changing(&mut self) -> &mut Partitions {
        let Drafted { left, kept, .. } = &mut self.drafted;
        left.get_or_insert_with(|| {
            let mut copy = self.held.clone();
            copy.keep(std::mem::take(kept));
            copy
        })
    }
}

impl Drafted {
    /// Whether it changed nothing.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.made.is_empty()
    }

    /// The partitions it changed, or was to.
    pub fn vgps(&self) -> impl Iterator<Item = Vgp> + '_ {
        self.changed.iter().copied()
    }

    /// Has `held`, those it was drafted over as they were left, take it in:
    /// the changes made, each with its effect, in order.
    pub fn adopt_into(self, held: &mut Partitions) -> Vec<(Change, Effect)> {
        if let Some(left) = self.left {
            held.go_on_as(left);
        }
        held.keep(self.kept);
        self.made
    }
}

/// What a run read and changed through a [`Draft`]: what a part of a transaction not
/// decided yet may be in the way of.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Touched {
    /// What it read, by the reads' bytes.
    read: BTreeMap<Vec<u8>, GraphRead>,
    /// The vertices it looked for.
    rosters: Vec<Roster>,
    /// The edges, and labels and properties of vertices, it changed, and the
    /// vertices it removed.
    changes: Vec<EdgeIntents>,
    /// The additions of vertices.
    additions: Vec<Change>,
    /// The partitions it changed.
    vgps: BTreeSet<Vgp>,
}

impl Touched {
    /// Nothing read or changed.
    pub const NONE: Self = Self {
        read: BTreeMap::new(),
        rosters: Vec::new(),
        changes: Vec::new(),
        additions: Vec::new(),
        vgps: BTreeSet::new(),
    };

    /// Whether nothing was changed, nor was to be: a change refused counts.
    #[must_use]
    pub fn is_read_only(&self) -> bool {
        self.vgps.is_empty()
    }

    /// Whether `part`, of a transaction not decided yet, is in its way: it
    /// changes what was read, or what was changed in another way, or it read
    /// what was changed.
    #[must_use]
    pub fn contends(&self, part: &EdgeIntents) -> bool {
        self.read.values().any(|read| part.changes(read))
            || self.rosters.iter().any(|roster| part.moves_on(roster))
            || self.changes.iter().any(|changes| part.contends(changes))
            || self.additions.iter().any(|adds| part.listed_before(adds))
    }

    /// Every partition it read or changed, each run of them by its ends.
    pub fn reached(&self) -> impl Iterator<Item = RangeInclusive<Vgp>> + '_ {
        let read = self.read.values().map(GraphRead::vgp);
        let alone = self.vgps.iter().copied().chain(read);
        let listed = self.rosters.iter().map(Roster::partitions);
        alone.map(|vgp| vgp..=vgp).chain(listed)
    }

    /// Notes that `read` is made.
    fn note_read(&mut self, read: &GraphRead) {
        let _before = self.read.insert(read.key(), *read);
    }

    /// Notes that `roster` lists its vertices.
    fn note_roster(&mut self, roster: Roster) {
        self.rosters.push(roster);
    }

    /// Notes that `change` is to be made in `held`.
    fn note(&mut self, change: &Change, held: &Partitions) {
        self.vgps.extend(change.vgps());
        self.changes.extend(EdgeIntents::of(change));
        self.additions
            .extend(change.newcomer().map(|_| change.clone()));
        if let Change::RemoveNode(vertex) = change {
            // One refused was looked at all the same.
            self.note_read(&GraphRead::Incident(*vertex, u32::MAX));
            if let Ok(removal) = held.removal_of(*vertex) {
                self.vgps.extend(removal.vgps());
                self.changes.push(removal.into());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::ops::RangeInclusive;

    use lara_graph::{Direction, EdgeLabel, NodeId, NodeLabel};

    use super::{Draft, Touched};
    use crate::change::Change;
    use crate::change::intents::EdgeIntents;
    use crate::change::place::Place;
    use crate::id::{Ends, GlobalVertexId, Vgp};
    use crate::intent::EdgeIntent;
    use crate::partitions::{Applied, Error, Partitions};
    use crate::read::{GraphRead, Neighbors, Roster};
    use crate::removal::Removal;
    use crate::value::{AnyProperty, PropertyValue};

    const LABEL: EdgeLabel = EdgeLabel::new(3);
    const TAG: NodeLabel = NodeLabel::new(1);

    fn vertex(vgp: u32, node: u32) -> GlobalVertexId {
        GlobalVertexId::new(Vgp::new(vgp), NodeId::new(node))
    }

    fn partitions(first: u32, last: u32) -> RangeInclusive<Vgp> {
        Vgp::new(first)..=Vgp::new(last)
    }

    fn node(vgp: u32) -> Change {
        Change::AddNode {
            vgp: Vgp::new(vgp),
            labels: vec![TAG],
        }
    }

    fn edge(from: GlobalVertexId, to: GlobalVertexId) -> Ends {
        Ends::new(from, LABEL, to)
    }

    fn neighbors(of: GlobalVertexId) -> GraphRead {
        GraphRead::Neighbors(Neighbors::new(of, LABEL, Direction::Outgoing))
    }

    /// The first `most` vertices of partitions 1 to 3 with `label`, or any.
    fn roster(label: Option<NodeLabel>, most: u32) -> Roster {
        Roster::new(label, Vgp::new(1)..=Vgp::new(3), most)
    }

    /// Two vertices of partition 1 and one of partition 2, with edges from
    /// the first to the others.
    fn held() -> (Partitions, [GlobalVertexId; 3]) {
        let mut held = Partitions::default();
        let mut vertices = [1, 1, 2].map(|vgp| {
            let Ok(Applied::Added(vertex)) = held.apply(&node(vgp)) else {
                panic!("a vertex");
            };
            vertex
        });
        let [a, b, c] = vertices;
        for to in [b, c] {
            assert_eq!(
                held.apply(&Change::AddEdge(edge(a, to))),
                Ok(Applied::Linked)
            );
        }
        vertices.sort();
        (held, vertices)
    }

    #[test]
    fn a_draft_makes_what_the_partitions_would_and_leaves_them_until_adopted() {
        let (mut held, [a, b, c]) = held();
        let before = held.clone();
        let mut direct = held.clone();
        let property = AnyProperty::new(0);
        let value = PropertyValue::of(&7_u32).unwrap();
        let changes = [
            node(1),
            Change::AddEdge(edge(vertex(1, 2), a)),
            Change::SetProperty {
                vertex: b,
                property,
                value,
            },
            // Nowhere until now.
            node(3),
            Change::AddEdge(edge(vertex(3, 0), c)),
            Change::RemoveEdge(edge(a, c)),
            Change::RemoveNode(a),
        ];
        let mut draft = Draft::over(&held);
        let mut touched = Touched::NONE;
        for change in &changes {
            let made = draft.make(change.clone(), &[], &mut touched);
            assert_eq!(made, direct.apply(change), "{change:?}");
            for read in [neighbors(a), neighbors(vertex(1, 2)), neighbors(c)] {
                assert_eq!(
                    draft.read(&read, &mut touched),
                    direct.read(&read),
                    "after {change:?}"
                );
            }
            let reads = [a, b, vertex(1, 2), c, vertex(3, 0)].map(neighbors);
            let mut noted = Touched::NONE;
            assert_eq!(
                draft.read_each(&reads, &mut noted),
                direct.read_each(&reads),
                "after {change:?}"
            );
            let mut one_by_one = Touched::NONE;
            for read in &reads {
                one_by_one.note_read(read);
            }
            assert_eq!(noted, one_by_one, "it notes each");
            for (label, most) in [(None, 9), (Some(TAG), 9), (None, 3), (None, 1)] {
                let all = roster(label, most);
                let listed = draft.list(&all, &mut touched);
                assert_eq!(listed, direct.list(&all, |_| true), "after {change:?}");
            }
        }
        let drafted = draft.into_drafted();
        assert!(!drafted.is_empty());
        assert!(drafted.vgps().eq([1, 2, 3].map(Vgp::new)));
        assert_eq!(held, before, "as it was");
        let made: Vec<Change> = drafted
            .adopt_into(&mut held)
            .into_iter()
            .map(|(of, _)| of)
            .collect();
        assert_eq!(made, changes);
        assert_eq!(held, direct);
    }

    #[test]
    fn a_draft_copies_only_what_it_changes_and_a_change_refused_is_none() {
        let (mut held, [a, _, _]) = held();
        let mut draft = Draft::over(&held);
        let mut touched = Touched::NONE;
        assert!(draft.read(&neighbors(a), &mut touched).is_ok());
        let missing = Change::AddEdge(edge(a, vertex(1, 9)));
        assert!(matches!(
            draft.make(missing, &[], &mut touched),
            Err(Error::Graph { .. })
        ));
        let drafted = draft.into_drafted();
        assert!(drafted.is_empty());
        assert!(drafted.vgps().eq([Vgp::new(1)]), "not partition 2");
        let before = held.clone();
        assert!(drafted.adopt_into(&mut held).is_empty());
        assert_eq!(held, before);
        assert_eq!(
            held.read(&neighbors(a)),
            before.read(&neighbors(a)),
            "as it was"
        );
    }

    #[test]
    fn a_draft_that_only_keeps_numbers_copies_nothing() {
        let (held, _) = held();
        let of = |vertex| EdgeIntents::NONE.adding(vertex);
        let (next, after) = (vertex(2, 1), vertex(2, 2));
        let mut draft = Draft::over(&held);
        assert_eq!(draft.reserve(&of(next)), Ok(()));
        assert!(draft.drafted.left.is_none(), "no copy");

        let mut kept = held.clone();
        let drafted = draft.into_drafted();
        assert!(drafted.vgps().eq([Vgp::new(2)]));
        assert!(drafted.adopt_into(&mut kept).is_empty());
        assert_ne!(kept, held);
        assert!(kept.fill(next).is_ok() && kept.fill(after).is_err());

        let mut going_on = Draft::over(&held);
        assert_eq!(going_on.reserve(&of(next)), Ok(()));
        let mut touched = Touched::NONE;
        let more = going_on.make(node(2), &[], &mut touched);
        assert_eq!(more, Ok(Applied::Added(after)), "after the one kept");
        let mut both = held.clone();
        assert_eq!(going_on.into_drafted().adopt_into(&mut both).len(), 1);
        assert!(both.fill(next).is_ok(), "kept once");
        assert!(both.numbers(&of(vertex(2, 3))));
    }

    #[test]
    fn a_vertex_goes_where_its_neighbors_are_as_the_draft_left_them() {
        let (mut held, _) = held();
        let mut draft = Draft::over(&held);
        let mut touched = Touched::NONE;
        let near = Place::near([Vgp::new(2)], Vgp::new(5));
        let placed = Change::PlaceNode {
            place: near,
            labels: Vec::new(),
        };
        assert_eq!(
            draft.make(placed, &[], &mut touched),
            Ok(Applied::Added(vertex(2, 1))),
            "the next there"
        );
        let made = draft.into_drafted().adopt_into(&mut held);
        assert!(matches!(
            made.first(),
            Some((Change::AddNode { vgp, .. }, _)) if *vgp == Vgp::new(2)
        ));
    }

    #[test]
    fn what_a_part_changes_is_in_the_way_of_what_was_read_or_changed() {
        let (held, [a, b, c]) = held();
        let adds = |from, to| EdgeIntents::from(EdgeIntent::link(edge(from, to)));
        let removes = |of: GlobalVertexId, at: &[u32]| {
            EdgeIntents::from(Removal::new(of, at.iter().copied().map(Vgp::new)))
        };
        let away = vertex(8, 0);

        let mut reads = Touched::NONE;
        assert!(Draft::over(&held).read(&neighbors(b), &mut reads).is_ok());
        assert!(reads.contends(&adds(b, away)), "an edge of it");
        assert!(!reads.contends(&adds(away, b)), "the other way");
        assert!(!reads.contends(&adds(a, away)), "of another");
        let entering = EdgeIntent::link(edge(b, c)).halves()[1];
        assert!(!reads.contends(&entering.into()), "the other end");
        assert!(reads.contends(&removes(b, &[8])));
        assert!(reads.contends(&removes(away, &[1])));
        assert!(!reads.contends(&removes(away, &[2])));
        assert!(reads.reached().eq([partitions(1, 1)]));
        assert!(reads.is_read_only());

        let mut listed = Touched::NONE;
        let _vertices = Draft::over(&held).list(&roster(Some(TAG), 9), &mut listed);
        let labeling =
            |vertex, label| EdgeIntents::of(&Change::AddNodeLabel { vertex, label }).unwrap();
        assert!(listed.contends(&labeling(b, TAG)), "another vertex to find");
        assert!(!listed.contends(&labeling(b, NodeLabel::new(2))));
        assert!(
            !listed.contends(&labeling(away, TAG)),
            "of no partition of its"
        );
        assert!(listed.reached().eq([partitions(1, 3)]));
        assert!(listed.is_read_only());

        let mut labels = Touched::NONE;
        let label = Change::AddNodeLabel {
            vertex: b,
            label: NodeLabel::new(2),
        };
        assert!(Draft::over(&held).make(label, &[], &mut labels).is_ok());
        assert!(!labels.is_read_only());
        assert!(labels.contends(&removes(b, &[1])));
        assert!(!labels.contends(&adds(a, b)), "its edges alone");

        let mut links = Touched::NONE;
        assert!(
            Draft::over(&held)
                .make(Change::AddEdge(edge(b, c)), &[], &mut links)
                .is_ok()
        );
        assert!(!links.contends(&adds(b, c)), "beside another");
        let unlinks = EdgeIntents::from(EdgeIntent::unlink(edge(b, c)));
        assert!(links.contends(&unlinks));
        assert!(links.reached().eq([partitions(1, 1), partitions(2, 2)]));

        let mut gone = Touched::NONE;
        assert!(
            Draft::over(&held)
                .make(Change::RemoveNode(a), &[], &mut gone)
                .is_ok()
        );
        assert!(gone.contends(&adds(away, a)));
        assert!(gone.contends(&removes(c, &[2])), "it led there");
        let mut reached = [1, 2].map(|vgp| partitions(vgp, vgp)).into_iter();
        assert!(reached.all(|at| gone.reached().any(|vgps| vgps == at)));
    }

    #[test]
    fn a_change_leaves_the_room_promised_to_others() {
        let (held, [a, b, _]) = held();
        let promised: Vec<EdgeIntent> = (0..70_000).map(|_| EdgeIntent::link(edge(a, b))).collect();
        let mut draft = Draft::over(&held);
        let mut touched = Touched::NONE;
        let add = Change::AddEdge(edge(a, b));
        assert!(
            draft.make(add.clone(), &promised, &mut touched).is_err(),
            "all taken"
        );
        assert_eq!(draft.make(add, &[], &mut touched), Ok(Applied::Linked));
    }
}
