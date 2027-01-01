//! What a query has changed so far, over a graph that stays as it is.

use std::collections::BTreeSet;
use std::collections::btree_map::{BTreeMap, Entry};
use std::mem;

use lara_graph::{EdgeLabel, NodeId, NodeLabel};
use oleaph_data::Record;
use oleaph_graph::{EdgeValue, Ends, GlobalVertexId, Vgp};

use super::held::Properties;
use crate::catalog::columns::{Cell, Laying};
use crate::catalog::index::entry::{Place, Seen, Upkeep};
use crate::catalog::index::part::Reckons;
use crate::catalog::index::{IndexId, Indexes, Sharing};
use crate::catalog::layout::{Bond, Numbered};
use crate::catalog::mark::Mark;
use crate::catalog::numbers::{Form, as_named};
use crate::row::element::{Edge, Owner};
use crate::run::fault::Fault;
use crate::run::graph::RecordOf;

/// Whether no partition of the graph is `partition`.
pub(in crate::run) fn is_nowhere(partition: Vgp) -> bool {
    partition == Vgp::NOWHERE
}

/// Whether a query added `vertex`, which has no place in the graph yet.
pub(crate) fn is_new(vertex: GlobalVertexId) -> bool {
    is_nowhere(vertex.vgp())
}

/// The `nth` vertex a query adds, if it may add so many.
pub(crate) fn new_vertex(nth: usize) -> Option<GlobalVertexId> {
    let nth = u32::try_from(nth).ok()?;
    Some(GlobalVertexId::new(Vgp::NOWHERE, NodeId::new(nth)))
}

/// What a query that ran would change of the graph it ran over.
///
/// The vertices it adds have no place in the graph yet: they go by numbers
/// that no vertex has, here and in the ends of edges.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Changes {
    /// The vertices it adds.
    pub added: Vec<Added>,
    /// The vertices it writes other labels or properties for.
    pub rewritten: Vec<Rewritten>,
    /// The vertices that go.
    pub removed: Vec<GlobalVertexId>,
    /// The edges it adds, those alike as often as they come.
    pub linked: Vec<Linked>,
    /// The edges that go, likewise, those of vertices that go among them.
    pub unlinked: Vec<Unlinked>,
    /// The edges that had properties and keep others now.
    pub revised: Vec<Revised>,
    /// The vertices whose entries in indexes change.
    pub moved: Vec<Moved>,
    /// The edges that get an entry in an index though they stay as they are.
    pub entered: Vec<(Numbered, Place)>,
    /// Partitions that are marked though none of their vertices changes.
    pub marked: Vec<Vgp>,
    /// What keys of the space hold from now on that are no part of the
    /// graph, or nothing.
    pub beside: Vec<(Vec<u8>, Option<Vec<u8>>)>,
    /// What marks them from now on, and the partitions of all the vertices
    /// that change.
    pub mark: Mark,
}

impl Changes {
    /// Whether there are none.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.added.is_empty()
            && self.rewritten.is_empty()
            && self.removed.is_empty()
            && self.linked.is_empty()
            && self.unlinked.is_empty()
            && self.revised.is_empty()
            && self.moved.is_empty()
            && self.entered.is_empty()
            && self.marked.is_empty()
            && self.beside.is_empty()
    }

    /// Has the edges that it adds and that carry their properties be no two
    /// alike, nor like one that goes: that one stays instead.
    fn tell_apart(&mut self) {
        let packed = |linked: &Linked| Some((linked.ends, linked.packed?));
        let mut coming = BTreeSet::new();
        for linked in &mut self.linked {
            if packed(linked).is_some_and(|edge| !coming.insert(edge)) {
                linked.packed = None;
            }
        }
        let mut staying = BTreeSet::new();
        self.unlinked.retain(|unlinked| {
            let Bond::Packed(ends, value) = unlinked.edge else {
                return true;
            };
            let ends = Ends::new(ends.from(), as_named(ends.label()), ends.to());
            let stays = coming.contains(&(ends, value));
            if stays {
                let _new = staying.insert((ends, value));
            }
            !stays
        });
        self.linked
            .retain(|linked| packed(linked).is_none_or(|edge| !staying.contains(&edge)));
    }

    /// As [`Self::filling`], of edges.
    pub(in crate::run) fn entering(
        mark: Mark,
        entered: Vec<(Numbered, Place)>,
    ) -> Result<Self, Fault> {
        one_each(entered.iter().map(|(_, place)| place))?;
        Ok(Self {
            entered,
            ..Self::marking(mark, [])
        })
    }

    /// Those that mark each of `partitions` with `mark`, so that whoever
    /// changes a vertex there is to know of the indexes that it is of.
    #[must_use]
    pub fn marking(mark: Mark, partitions: impl IntoIterator<Item = Vgp>) -> Self {
        Self {
            marked: partitions.into_iter().collect(),
            mark,
            ..Self::default()
        }
    }

    /// Those that give each of `gained` the entry that belongs there, by the
    /// indexes that `mark` stands for.
    ///
    /// # Errors
    ///
    /// [`Fault::Taken`] when two have a value that only one may.
    pub(in crate::run) fn filling(
        mark: Mark,
        gained: impl IntoIterator<Item = (GlobalVertexId, Place)>,
    ) -> Result<Self, Fault> {
        let moved = gained.into_iter().map(|(vertex, place)| {
            let upkeep = Upkeep {
                gained: vec![place],
                ..Upkeep::default()
            };
            Moved { vertex, upkeep }
        });
        let moved: Vec<_> = moved.collect();
        one_each(moved.iter().flat_map(|moved| &moved.upkeep.gained))?;
        let partitions: BTreeSet<_> = moved.iter().map(|moved| moved.vertex.vgp()).collect();
        Ok(Self {
            moved,
            ..Self::marking(mark, partitions)
        })
    }
}

/// A vertex whose entries in indexes change.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Moved {
    /// The vertex, by the number it has or goes by.
    pub vertex: GlobalVertexId,
    /// How they change.
    pub upkeep: Upkeep,
}

/// A vertex that a query adds.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Added {
    /// What it goes by until it has a place.
    pub vertex: GlobalVertexId,
    /// Its labels, ascending.
    pub labels: Vec<NodeLabel>,
    /// Its properties.
    pub record: Record,
    /// How it is to have them.
    pub laying: Laying,
    /// The vertices that the query held as it added it: near them is a good
    /// place for it, if no edge says a better one.
    pub near: Vec<GlobalVertexId>,
}

/// A vertex that a query writes something else for.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Rewritten {
    /// The vertex.
    pub vertex: GlobalVertexId,
    /// Its labels, ascending, if they change.
    pub labels: Option<Shift<Vec<NodeLabel>>>,
    /// Its properties, if they change.
    pub record: Option<Shift<Record>>,
    /// How it is to have them.
    pub laying: Laying,
}

/// An edge that a query adds: also one that was there without properties and
/// is to have some, which goes and comes back.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Linked {
    /// Its ends and its label.
    pub ends: Ends,
    /// Its properties.
    pub record: Record,
    /// What it carries where that is to say what they are.
    pub packed: Option<EdgeValue>,
    /// What it carries for the program that numbered its label.
    pub valued: Option<EdgeValue>,
    /// Where indexes are to have an entry of it.
    pub gained: Vec<Place>,
}

impl Linked {
    /// It `between` those, where it carries its properties: `None` when it
    /// cannot. A graph has no two alike, so one that has it already refuses it.
    #[must_use]
    pub fn packed(&self, [from, to]: [GlobalVertexId; 2]) -> Option<Bond> {
        let label = Form::Packed.label(self.ends.label())?;
        Some(Bond::Packed(Ends::new(from, label, to), self.packed?))
    }

    /// It between those, where its properties are kept beside the first of
    /// them, by `number`: that is to be one below 2^63 that no other edge from
    /// there has. `None` when it has none.
    #[must_use]
    pub fn numbered(&self, [from, to]: [GlobalVertexId; 2], number: u64) -> Option<Bond> {
        let label = Form::Numbered.label(self.ends.label())?;
        let ends = Ends::new(from, label, to);
        (!self.record.is_empty()).then_some(Bond::Numbered(Numbered { ends, number }))
    }

    /// It between those, where it has no properties.
    pub(crate) fn alone(&self, [from, to]: [GlobalVertexId; 2]) -> Bond {
        let ends = Ends::new(from, self.ends.label(), to);
        self.valued
            .map_or(Bond::Bare(ends), |value| Bond::Valued(ends, value))
    }
}

/// An edge that a query takes away.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Unlinked {
    /// The edge. Its properties go too.
    pub edge: Bond,
    /// Where indexes have an entry of it.
    pub lost: Vec<Place>,
}

/// An edge with properties that a query writes others for.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Revised {
    /// The edge.
    pub edge: Numbered,
    /// The properties.
    pub record: Shift<Record>,
    /// How its entries in indexes change.
    pub upkeep: Upkeep,
}

impl Revised {
    /// Where its properties are.
    #[must_use]
    pub const fn place(&self) -> RecordOf {
        RecordOf::edge(self.edge.ends, self.edge.number)
    }
}

/// What something was and what it is to be.
#[derive(Debug, Clone, PartialEq, Eq)]
#[expect(clippy::exhaustive_structs, reason = "there is no third")]
pub struct Shift<T> {
    /// What it was.
    pub from: T,
    /// What it is to be.
    pub to: T,
}

impl<T: PartialEq> Shift<T> {
    /// The way from `from` to `to`, unless they are the same.
    fn between(from: T, to: T) -> Option<Self> {
        (from != to).then_some(Self { from, to })
    }
}

/// What differs from the graph, but for what the vertices are now.
#[derive(Debug, Clone, Default)]
pub(super) struct Changed {
    /// How many vertices were added, those that are gone again included.
    added: usize,
    /// Those of them that are there.
    there: BTreeSet<GlobalVertexId>,
    /// The vertices that a new one was added beside, if any.
    near: BTreeMap<GlobalVertexId, Vec<GlobalVertexId>>,
    /// What the labels of a vertex were, if they were written.
    labels: BTreeMap<GlobalVertexId, Vec<NodeLabel>>,
    /// What the properties of a vertex or an edge were, if they were
    /// written.
    records: BTreeMap<Owner, Record>,
    /// The same, as it is said by what columns are called now, where one was
    /// called otherwise: also of what is gone.
    terms: BTreeMap<Owner, Record>,
    /// The vertices of the graph that are gone.
    gone: BTreeSet<GlobalVertexId>,
    /// The new edges that are there, under both of their ends.
    linked: BTreeMap<GlobalVertexId, BTreeSet<Edge>>,
    /// What new edges carry for the program that numbered their label.
    valued: BTreeMap<Edge, EdgeValue>,
    /// What vertices get of properties that a program numbered.
    cells: BTreeMap<GlobalVertexId, Vec<Cell>>,
    /// The edges of the graph that are gone.
    unlinked: BTreeSet<Edge>,
    /// What was added and is gone, of which something may be kept still.
    bygone: Vec<Owner>,
    /// What tells the next new edge from any other.
    next: Unlike,
    /// What indexes are to have an entry of that had none of anything before,
    /// also if it stays as it is.
    filled: BTreeSet<Owner>,
}

/// What changes are to keep.
#[derive(Clone, Copy)]
pub(super) struct Keeping<'f> {
    indexes: &'f Indexes,
    /// Those that had no entry of anything before.
    fresh: &'f BTreeSet<IndexId>,
    properties: &'f Properties,
    /// What indexes have of something that is computed.
    reckons: &'f dyn Reckons<Error = Fault>,
}

impl<'f> Keeping<'f> {
    /// `indexes`, of which `fresh` had no entry of anything before, and
    /// what there is where `properties` know it to be.
    pub(super) const fn of(
        (indexes, fresh): (&'f Indexes, &'f BTreeSet<IndexId>),
        properties: &'f Properties,
        reckons: &'f dyn Reckons<Error = Fault>,
    ) -> Self {
        Self {
            indexes,
            fresh,
            properties,
            reckons,
        }
    }

    /// What the entries are marked with.
    const fn mark(self) -> Mark {
        self.indexes.mark()
    }

    /// These, if vertices have entries.
    fn of_vertices(self) -> Option<Self> {
        self.indexes.are_of(None).then_some(self)
    }

    /// `record` as an edge of `label` carries it.
    fn packed(self, label: EdgeLabel, record: &Record) -> Option<EdgeValue> {
        self.properties.packed(label, record)
    }

    /// What has a new vertex keep `record`.
    fn laying(self, record: &Record) -> Laying {
        self.properties.laying(record)
    }

    /// What has `vertex` keep its properties once they change as `shift` says.
    fn relaying(self, vertex: GlobalVertexId, shift: &Shift<Record>) -> Laying {
        self.properties.relaying(vertex, &shift.from, &shift.to)
    }

    /// `edge` as the graph has it.
    fn bond(self, edge: Edge) -> Option<Bond> {
        self.properties.bond(edge)
    }

    /// How the entries of something change that was `before` and is `after`.
    fn upkeep(self, before: Option<Seen<'_>>, after: Option<Seen<'_>>) -> Result<Upkeep, Fault> {
        let indexes = self.indexes;
        indexes.upkeep_but(self.fresh, [before, after], self.reckons)
    }
}

/// Numbers for new edges, from the last down: those that the graph has are
/// told apart from zero up, or carry a number of the lower half.
#[derive(Debug, Clone)]
struct Unlike(u64);

impl Default for Unlike {
    fn default() -> Self {
        Self(u64::MAX)
    }
}

impl Changed {
    /// Another vertex, added beside `near`, if there may be one more.
    pub(super) fn add_vertex(&mut self, near: Vec<GlobalVertexId>) -> Option<GlobalVertexId> {
        let vertex = new_vertex(self.added)?;
        self.added = self.added.saturating_add(1);
        let _new = self.there.insert(vertex);
        if !near.is_empty() {
            let _none = self.near.insert(vertex, near);
        }
        Some(vertex)
    }

    /// Another edge `ends`, which carries `value` for the program that
    /// numbered its label, if one did.
    pub(super) fn add_edge(&mut self, ends: Ends, value: Option<EdgeValue>) -> Edge {
        let edge = Edge::new(ends, self.next.0);
        self.next.0 = self.next.0.saturating_sub(1);
        for end in [edge.from(), edge.to()] {
            let _new = self.linked.entry(end).or_default().insert(edge);
        }
        self.valued.extend(value.map(|value| (edge, value)));
        edge
    }

    /// What the new `edge` carries for the program that numbered its label, if
    /// anything.
    pub(super) fn valued(&self, edge: Edge) -> Option<EdgeValue> {
        self.valued.get(&edge).copied()
    }

    /// `vertex` gets `cells`, of properties that a program numbered.
    pub(super) fn give(&mut self, vertex: GlobalVertexId, cells: Vec<Cell>) {
        self.cells.entry(vertex).or_default().extend(cells);
    }

    /// What `vertex` got so.
    pub(super) fn given(&self, vertex: GlobalVertexId) -> &[Cell] {
        self.cells.get(&vertex).map_or(&[], Vec::as_slice)
    }

    /// How many of the edges `ends` that the graph has are gone.
    pub(super) fn count_unlinked(&self, ends: Ends) -> usize {
        let gone = self.unlinked.iter();
        gone.filter(|edge| edge.ends() == ends).count()
    }

    /// The edges of `vertex` that the graph has and that are gone.
    pub(super) fn unlinked(&self, vertex: GlobalVertexId) -> impl Iterator<Item = Edge> {
        let gone = self.unlinked.iter().copied();
        gone.filter(move |edge| edge.from() == vertex || edge.to() == vertex)
    }

    /// It, where only what `is_seen` is there, and what was in a record is what
    /// `shown` says. What is added next has the same number as here.
    pub(super) fn only(
        &self,
        is_seen: impl Fn(&Owner) -> bool,
        shown: impl Fn(Owner, &Record) -> Record,
    ) -> Self {
        let hidden = |vertex: &GlobalVertexId| !is_seen(&Owner::Node(*vertex));
        let seen = |records: &BTreeMap<Owner, Record>| {
            let records = records.iter().filter(|(owner, _)| is_seen(owner));
            records
                .map(|(owner, record)| (*owner, shown(*owner, record)))
                .collect()
        };
        let linked = self.linked.iter().map(|(vertex, edges)| {
            let edges = edges.iter().copied();
            let edges = edges.filter(|edge| is_seen(&Owner::Edge(*edge)));
            (*vertex, edges.collect())
        });
        Self {
            added: self.added,
            there: self.there.iter().copied().filter(|v| !hidden(v)).collect(),
            near: BTreeMap::new(),
            labels: self.labels.clone(),
            records: seen(&self.records),
            terms: seen(&self.terms),
            gone: self.met_before().into_iter().filter(hidden).collect(),
            linked: linked.collect(),
            valued: self.valued.clone(),
            cells: BTreeMap::new(),
            unlinked: self.unlinked.clone(),
            bygone: Vec::new(),
            next: self.next.clone(),
            filled: BTreeSet::new(),
        }
    }

    /// `vertex` is gone.
    pub(super) fn remove_vertex(&mut self, vertex: GlobalVertexId) {
        if !is_new(vertex) {
            let _new = self.gone.insert(vertex);
        } else if self.there.remove(&vertex) {
            self.bygone.push(Owner::Node(vertex));
        }
    }

    /// `edge` is gone.
    pub(super) fn remove_edge(&mut self, edge: Edge) {
        if self.is_old(edge) {
            let _new = self.unlinked.insert(edge);
        } else if self.is_new_edge(edge) {
            for end in [edge.from(), edge.to()] {
                self.unlink(end, edge);
            }
            self.bygone.push(Owner::Edge(edge));
        }
    }

    /// The new `edge` is not under `end` any more.
    fn unlink(&mut self, end: GlobalVertexId, edge: Edge) {
        let Entry::Occupied(mut edges) = self.linked.entry(end) else {
            return;
        };
        let _was = edges.get_mut().remove(&edge);
        if edges.get().is_empty() {
            let _none = edges.remove();
        }
    }

    /// Forgets what was added and is gone, for whoever keeps something of that
    /// to do so as well: once it is as much as what is there of what was
    /// written, as looking for it goes over all of that.
    pub(super) fn forget(&mut self) -> Vec<Owner> {
        let all = [self.there.len(), self.linked.len(), self.records.len()];
        if self.bygone.len() < all.into_iter().fold(0, usize::saturating_add) {
            return Vec::new();
        }
        let bygone = mem::take(&mut self.bygone);
        for owner in &bygone {
            match owner {
                Owner::Node(vertex) => {
                    let _near = self.near.remove(vertex);
                    let _given = self.cells.remove(vertex);
                }
                Owner::Edge(edge) => {
                    let _valued = self.valued.remove(edge);
                }
            }
        }
        bygone
    }

    /// Notes that the labels of `vertex` were `before`.
    pub(super) fn relabeled(&mut self, vertex: GlobalVertexId, before: Vec<NodeLabel>) {
        if !is_new(vertex) {
            let _first = self.labels.entry(vertex).or_insert(before);
        }
    }

    /// Notes that the properties of `owner` were `before`: gives that back where
    /// it is not what the graph has.
    pub(super) fn rewritten(&mut self, owner: Owner, before: Record) -> Option<Record> {
        let is_old = match owner {
            Owner::Node(vertex) => !is_new(vertex),
            Owner::Edge(edge) => self.is_old(edge),
        };
        match self.records.entry(owner) {
            Entry::Vacant(first) if is_old => {
                let _first = first.insert(before);
                None
            }
            Entry::Vacant(_) | Entry::Occupied(_) => Some(before),
        }
    }

    /// The properties that `owner` had before they were written, if they were.
    pub(super) fn had(&self, owner: Owner) -> Option<&Record> {
        self.records.get(&owner)
    }

    /// Has `before` be what `owner` had, by what columns are called now.
    pub(super) fn restate(&mut self, owner: Owner, before: Record) {
        let _older = self.terms.insert(owner, before);
    }

    /// What `owner` had before it was written, by what columns are called now.
    fn told(&self, owner: Owner) -> Option<&Record> {
        self.terms.get(&owner).or_else(|| self.had(owner))
    }

    /// The edges that the graph has and that are gone.
    pub(super) fn gone_edges(&self) -> impl Iterator<Item = Edge> {
        self.unlinked.iter().copied()
    }

    /// What `owner`, which is `now`, was before any of it was written; `None`
    /// for one that is new.
    pub(super) fn before<'s>(&'s self, owner: Owner, now: Seen<'s>) -> Option<Seen<'s>> {
        let held = self.told(owner);
        match (owner, now) {
            (Owner::Node(vertex), Seen::Node(carries, holds)) if !is_new(vertex) => {
                let labels = self.labels.get(&vertex).map(Vec::as_slice);
                Some(Seen::Node(labels.unwrap_or(carries), held.unwrap_or(holds)))
            }
            (Owner::Edge(edge), Seen::Edge(label, holds)) if self.is_old(edge) => {
                Some(Seen::Edge(label, held.unwrap_or(holds)))
            }
            (Owner::Node(_) | Owner::Edge(_), _) => None,
        }
    }

    /// Whether the graph has `edge`.
    pub(super) fn is_old(&self, edge: Edge) -> bool {
        // One that carries its properties may have any number, and a new one
        // carries nothing yet.
        edge.packed().is_some() || edge.nth() <= self.next.0
    }

    /// Has each index that is new have its entry of each of `owners`.
    pub(super) fn fill(&mut self, owners: impl IntoIterator<Item = Owner>) {
        self.filled.extend(owners);
    }

    /// Whether `vertex` is gone.
    pub(super) fn is_gone(&self, vertex: GlobalVertexId) -> bool {
        if is_new(vertex) {
            let next = new_vertex(self.added);
            let is_added = next.is_none_or(|next| vertex < next);
            is_added && !self.there.contains(&vertex)
        } else {
            self.gone.contains(&vertex)
        }
    }

    /// Whether `edge` is gone.
    pub(super) fn is_unlinked(&self, edge: Edge) -> bool {
        if self.is_old(edge) {
            self.unlinked.contains(&edge)
        } else {
            !self.is_new_edge(edge)
        }
    }

    /// Whether `edge` was added and is there.
    fn is_new_edge(&self, edge: Edge) -> bool {
        let linked = self.linked.get(&edge.from());
        linked.is_some_and(|edges| edges.contains(&edge))
    }

    /// The new edges of `vertex`.
    pub(super) fn linked(&self, vertex: GlobalVertexId) -> impl Iterator<Item = Edge> {
        self.linked.get(&vertex).into_iter().flatten().copied()
    }

    /// The edges that are new or whose properties were written, those that are
    /// gone since among them.
    pub(super) fn written_edges(&self) -> impl Iterator<Item = Edge> {
        let old = self.records.keys().filter_map(|owner| match owner {
            Owner::Node(_) => None,
            Owner::Edge(edge) => Some(*edge),
        });
        self.linked.values().flatten().copied().chain(old)
    }

    /// The new vertices that are not gone.
    pub(super) fn new_vertices(&self) -> impl Iterator<Item = GlobalVertexId> {
        self.there.iter().copied()
    }

    /// The vertices of the graph whose labels were written and that are not
    /// gone.
    pub(super) fn relabeled_vertices(&self) -> impl Iterator<Item = GlobalVertexId> {
        let vertices = self.labels.keys().copied();
        vertices.filter(|vertex| !self.is_gone(*vertex))
    }

    /// The vertices of the graph whose properties were written.
    pub(super) fn rewritten_vertices(&self) -> impl Iterator<Item = GlobalVertexId> {
        self.records.keys().filter_map(|owner| match owner {
            Owner::Node(vertex) => Some(*vertex),
            Owner::Edge(_) => None,
        })
    }

    /// The vertices of the graph some of which was written, those that are
    /// gone since among them.
    fn written_vertices(&self) -> BTreeSet<GlobalVertexId> {
        let relabeled = self.labels.keys();
        let given = self.cells.keys().filter(|vertex| !is_new(**vertex));
        let written = relabeled.chain(given).copied();
        written.chain(self.rewritten_vertices()).collect()
    }

    /// The vertices that are new or some of which was written, and those that
    /// are gone.
    pub(super) fn met(&self) -> BTreeSet<GlobalVertexId> {
        let mut met = self.met_before();
        met.extend(self.new_vertices());
        met
    }

    /// Those of them that the graph had.
    fn met_before(&self) -> BTreeSet<GlobalVertexId> {
        let mut met = self.written_vertices();
        met.extend(&self.gone);
        met
    }

    /// Whether what the graph says of the labels of `vertex` holds no more.
    pub(super) fn is_outdated(&self, vertex: GlobalVertexId) -> bool {
        self.is_gone(vertex) || self.labels.contains_key(&vertex)
    }

    /// All of it, where a vertex carries `labels` and a vertex or an edge
    /// keeps `record` now.
    ///
    /// Of each vertex that is written or gone, all is known if indexes are
    /// kept.
    pub(super) fn all<'f>(
        &'f self,
        keeping: Keeping<'_>,
        labels: impl Fn(GlobalVertexId) -> Option<&'f [NodeLabel]>,
        record: impl Fn(Owner) -> Option<&'f Record>,
    ) -> Result<Changes, Fault> {
        let added = self.new_vertices().filter_map(|vertex| {
            let record = record(Owner::Node(vertex))?;
            Some(Added {
                vertex,
                labels: labels(vertex)?.to_vec(),
                laying: keeping.laying(record).beside(self.given(vertex)),
                record: record.clone(),
                near: self.near.get(&vertex).cloned().unwrap_or_default(),
            })
        });
        let written = self.written_vertices().into_iter();
        let rewritten = written.filter(|vertex| !self.is_gone(*vertex));
        let rewritten = rewritten.map(|vertex| {
            let owner = Owner::Node(vertex);
            let shift = self.records.get(&owner);
            let shift = shift.and_then(|from| Shift::between(from.clone(), record(owner)?.clone()));
            Rewritten {
                vertex,
                labels: self
                    .labels
                    .get(&vertex)
                    .and_then(|from| Shift::between(ascending(from), labels(vertex)?.to_vec())),
                laying: shift
                    .as_ref()
                    .map(|shift| keeping.relaying(vertex, shift))
                    .unwrap_or_default()
                    .beside(self.given(vertex)),
                record: shift,
            }
        });
        let mut linking = self.edges(keeping, &record)?;
        // Each is under both of its ends, and counts at the one it leaves.
        let new = self.linked.iter().flat_map(|(vertex, edges)| {
            let edges = edges.iter().filter(|edge| edge.from() == *vertex);
            edges.filter_map(|edge| Some((*edge, record(Owner::Edge(*edge))?)))
        });
        for (edge, kept) in new {
            let all = linked(keeping, edge, kept)?;
            let valued = self.valued(edge);
            linking
                .linked
                .extend(all.map(|linked| Linked { valued, ..linked }));
        }
        for edge in self.gone_edges() {
            let owner = Owner::Edge(edge);
            let before = self.told(owner).or_else(|| record(owner));
            let unlinked = unlinked(keeping, edge, before)?;
            linking.unlinked.push(unlinked);
        }
        linking.tell_apart();
        let linked = linking.linked.iter().flat_map(|linked| &linked.gained);
        let revised = &linking.revised;
        let revised = revised.iter().flat_map(|revised| &revised.upkeep.gained);
        let entered = self.entered(keeping, &record)?;
        let gained = entered.iter().map(|(_, place)| place);
        one_each(linked.chain(revised).chain(gained))?;
        Ok(Changes {
            added: added.collect(),
            rewritten: rewritten
                .filter(|vertex| {
                    let is_same = vertex.labels.is_none() && vertex.record.is_none();
                    !(is_same && vertex.laying.is_empty())
                })
                .collect(),
            removed: self.gone.iter().copied().collect(),
            moved: self.moved(keeping, &labels, &record)?,
            entered,
            mark: keeping.mark(),
            ..linking
        })
    }

    /// Where the new indexes are to have an entry of edges that stay as they
    /// are and keep `record`.
    fn entered<'f>(
        &self,
        keeping: Keeping<'_>,
        record: impl Fn(Owner) -> Option<&'f Record>,
    ) -> Result<Vec<(Numbered, Place)>, Fault> {
        let mut entered = Vec::new();
        for owner in &self.filled {
            let Owner::Edge(edge) = *owner else { continue };
            let Some(kept) = record(*owner).filter(|_| self.stays(edge)) else {
                continue;
            };
            // Where it is written, whatever that is by, it has its entry with that.
            let is_as_it_was = self.records.get(owner).is_none_or(|was| was == kept);
            let Some(told) = edge.told().filter(|_| is_as_it_was) else {
                continue;
            };
            let seen = Some(Seen::Edge(edge.label(), kept));
            let gained = keeping.upkeep(seen, seen)?.gained;
            entered.extend(gained.into_iter().map(|place| (told, place)));
        }
        Ok(entered)
    }

    /// Whether the graph has `edge` and it is not gone.
    fn stays(&self, edge: Edge) -> bool {
        self.is_old(edge) && !self.is_unlinked(edge)
    }

    /// The vertices whose entries in indexes change, where they carry
    /// `labels` and keep `record` now, those that are gone what they did last.
    fn moved<'f>(
        &'f self,
        keeping: Keeping<'_>,
        labels: impl Fn(GlobalVertexId) -> Option<&'f [NodeLabel]>,
        record: impl Fn(Owner) -> Option<&'f Record>,
    ) -> Result<Vec<Moved>, Fault> {
        let Some(keeping) = keeping.of_vertices() else {
            return Ok(Vec::new());
        };
        let mut all = self.met();
        all.extend(self.filled.iter().filter_map(|owner| owner.vertex()));
        let mut moved = Vec::new();
        for vertex in all {
            let owner = Owner::Node(vertex);
            let now = labels(vertex).zip(record(owner));
            let now = now.map(|(carries, holds)| Seen::Node(carries, holds));
            let before = now.and_then(|now| self.before(owner, now));
            let after = now.filter(|_| !self.is_gone(vertex));
            let upkeep = keeping.upkeep(before, after)?;
            if !upkeep.is_empty() {
                moved.push(Moved { vertex, upkeep });
            }
        }
        one_each(moved.iter().flat_map(|moved| &moved.upkeep.gained))?;
        Ok(moved)
    }

    /// What was written of the properties of edges that the graph has, which
    /// keep `record` now.
    fn edges<'f>(
        &self,
        keeping: Keeping<'_>,
        record: impl Fn(Owner) -> Option<&'f Record>,
    ) -> Result<Changes, Fault> {
        let mut changes = Changes::default();
        for (owner, before) in &self.records {
            let Owner::Edge(edge) = *owner else { continue };
            let now = record(*owner).filter(|_| !self.is_unlinked(edge));
            let shift = now.and_then(|now| Shift::between(before.clone(), now.clone()));
            let Some(shift) = shift else { continue };
            let before = self.told(*owner).unwrap_or(before);
            if let Some(number) = edge.number() {
                let seen = |kept| Some(Seen::Edge(edge.label(), kept));
                changes.revised.push(Revised {
                    edge: Numbered {
                        ends: edge.ends(),
                        number,
                    },
                    upkeep: keeping.upkeep(seen(before), seen(&shift.to))?,
                    record: shift,
                });
            } else {
                changes
                    .unlinked
                    .push(unlinked(keeping, edge, Some(before))?);
                changes.linked.extend(linked(keeping, edge, &shift.to)?);
            }
        }
        Ok(changes)
    }
}

/// Nothing, unless a place that only one may have is twice among `gained`.
fn one_each<'p>(mut gained: impl Iterator<Item = &'p Place>) -> Result<(), Fault> {
    let mut taken = BTreeSet::new();
    let twice = gained.find(|place| place.sharing() == Sharing::One && !taken.insert(*place));
    twice.map_or(Ok(()), |place| Err(Fault::Taken(Some(place.doubled()))))
}

/// `edge` added with the properties of `record`; `None` where edges of its label
/// cannot have them.
fn linked(keeping: Keeping<'_>, edge: Edge, record: &Record) -> Result<Option<Linked>, Fault> {
    let label = edge.label();
    if !record.is_empty() && Form::of(label).is_none() {
        return Ok(None);
    }
    // One without properties has no number to be told by.
    let seen = (!record.is_empty()).then(|| Seen::Edge(edge.label(), record));
    Ok(Some(Linked {
        ends: Ends::new(edge.from(), label, edge.to()),
        packed: keeping.packed(label, record),
        valued: None,
        gained: keeping.upkeep(None, seen)?.gained,
        record: record.clone(),
    }))
}

/// `edge`, which kept `record` if it had properties, taken away.
fn unlinked(keeping: Keeping<'_>, edge: Edge, record: Option<&Record>) -> Result<Unlinked, Fault> {
    let kept = edge.told().and(record);
    let seen = kept.map(|kept| Seen::Edge(edge.label(), kept));
    Ok(Unlinked {
        edge: keeping.bond(edge).ok_or(Fault::Unlaid)?,
        lost: keeping.upkeep(seen, None)?.lost,
    })
}

/// `labels` in order.
fn ascending(labels: &[NodeLabel]) -> Vec<NodeLabel> {
    let mut labels = labels.to_vec();
    labels.sort_unstable();
    labels
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

    use lara_graph::{EdgeLabel, NodeId, NodeLabel};
    use leaph_gql::Value;
    use oleaph_data::{PropertyId, Record};
    use oleaph_graph::{Ends, GlobalVertexId, Vgp};

    use super::{
        Added, Bond, Changed, Changes, Keeping, Linked, Numbered, Owner, Revised, Rewritten, Seen,
        Shift, Unlinked, Upkeep, new_vertex,
    };
    use crate::catalog::columns::Laying;
    use crate::catalog::index::{Indexes, Purpose, Sharing};
    use crate::run::change::reckon::Reckoner;
    use crate::run::facts::held::Properties;
    use crate::run::fault::Fault;

    #[test]
    fn what_is_gone_is_forgotten_once_it_is_as_much_as_what_is_there() {
        let mut changed = Changed::default();
        let vertices = [0; 5].map(|_| changed.add_vertex(Vec::new()).unwrap());
        for gone in &vertices[..2] {
            changed.remove_vertex(*gone);
            assert_eq!(changed.forget(), [], "more are there");
        }
        changed.remove_vertex(vertices[2]);
        changed.remove_vertex(vertices[3]);
        assert_eq!(
            changed.forget(),
            vertices[..4]
                .iter()
                .copied()
                .map(Owner::Node)
                .collect::<Vec<_>>()
        );
        assert_eq!(changed.forget(), []);
        // As many are gone as are there.
        let _another = changed.add_vertex(Vec::new());
        changed.remove_vertex(vertices[4]);
        assert_eq!(changed.forget(), [Owner::Node(vertices[4])]);
    }

    #[test]
    fn a_new_edge_is_gone_once() {
        let mut changed = Changed::default();
        let vertex = changed.add_vertex(Vec::new()).unwrap();
        assert!(
            !changed.is_gone(new_vertex(1).unwrap()),
            "it is still to come"
        );
        let ends = Ends::new(vertex, EdgeLabel::new(1), vertex);
        let edge = changed.add_edge(ends, None);
        assert!(!changed.is_unlinked(edge));
        changed.remove_edge(edge);
        changed.remove_edge(edge);
        assert!(changed.is_unlinked(edge));
        assert_eq!(changed.forget(), [Owner::Edge(edge)]);
    }

    #[test]
    fn there_are_changes_as_soon_as_there_is_one_of_any_kind() {
        let vertex = new_vertex(0).unwrap();
        let ends = Ends::new(vertex, EdgeLabel::new(1), vertex);
        let none = Changes::default;
        assert!(none().is_empty());
        let added = Added {
            vertex,
            labels: Vec::new(),
            record: Record::default(),
            laying: Laying::default(),
            near: Vec::new(),
        };
        let rewritten = Rewritten {
            vertex,
            labels: None,
            record: None,
            laying: Laying::default(),
        };
        let linked = Linked {
            ends,
            record: Record::default(),
            packed: None,
            valued: None,
            gained: Vec::new(),
        };
        let revised = Revised {
            edge: Numbered { ends, number: 0 },
            upkeep: Upkeep::default(),
            record: Shift {
                from: Record::default(),
                to: Record::default(),
            },
        };
        let some = [
            Changes {
                added: vec![added],
                ..none()
            },
            Changes {
                rewritten: vec![rewritten],
                ..none()
            },
            Changes {
                removed: vec![vertex],
                ..none()
            },
            Changes {
                linked: vec![linked],
                ..none()
            },
            Changes {
                unlinked: vec![Unlinked {
                    edge: Bond::Bare(ends),
                    lost: Vec::new(),
                }],
                ..none()
            },
            Changes {
                revised: vec![revised],
                ..none()
            },
        ];
        for changes in some {
            assert!(!changes.is_empty(), "{changes:?}");
        }
    }
    #[test]
    fn a_new_vertex_says_what_it_was_added_beside() {
        let old = GlobalVertexId::new(Vgp::new(1), NodeId::new(0));
        let mut changed = Changed::default();
        let beside = changed.add_vertex(vec![old]).unwrap();
        let alone = changed.add_vertex(Vec::new()).unwrap();
        let record = Record::default();
        let (indexes, properties) = (Indexes::default(), Properties::default());
        let (none, reckoner) = (BTreeSet::new(), Reckoner::default());
        let keeping = Keeping::of((&indexes, &none), &properties, &reckoner);
        let written = changed.all(keeping, |_| Some(&[]), |_| Some(&record));
        let added = written.unwrap().added;
        let near = added.into_iter().map(|added| (added.vertex, added.near));
        let near: BTreeMap<_, _> = near.collect();
        assert_eq!(
            near,
            BTreeMap::from([(beside, vec![old]), (alone, Vec::new())])
        );
    }

    #[test]
    fn what_marks_partitions_and_what_fills_an_index_says_so() {
        let (label, property) = (NodeLabel::new(0x8000), PropertyId::new(0x8000));
        let name = "i".parse().unwrap();
        let made = Indexes::default().with(
            (&name, Purpose::Asked),
            (label.into(), property),
            Sharing::One,
        );
        let (indexes, id) = made.unwrap();
        let partitions = [1, 2].map(Vgp::new);
        let vertices = partitions.map(|vgp| GlobalVertexId::new(vgp, NodeId::new(0)));
        let marking = Changes::marking(indexes.mark(), partitions);
        assert!(!marking.is_empty());
        assert_eq!(marking.mark, indexes.mark());
        assert_ne!(marking.mark, Changes::default().mark);

        let place = |value| {
            let value = Value::Int64(value).to_binary_bytes().unwrap();
            let record = Record::of([(property, value)]).unwrap();
            let building = indexes.building(id).unwrap().unwrap();
            building
                .places(Seen::Node(&[label], &record), &Reckoner::default())
                .unwrap()
                .pop()
                .unwrap()
        };
        let [one, other] = vertices;
        let filling = Changes::filling(indexes.mark(), [(one, place(1)), (other, place(2))]);
        let filling = filling.unwrap();
        let moved = filling.moved.iter().map(|moved| moved.vertex);
        assert_eq!(moved.collect::<Vec<_>>(), vertices);
        assert_eq!(filling.mark, indexes.mark());
        assert_eq!(filling.marked, partitions);
        let twice = Changes::filling(indexes.mark(), [(one, place(1)), (other, place(1))]);
        assert!(matches!(twice, Err(Fault::Taken(Some(_)))), "{twice:?}");
    }
}
