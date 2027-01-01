//! What a query has read of the graph so far, all as of one moment, so that
//! nothing is read twice.

pub(crate) mod afar;
mod beside;
pub(crate) mod changed;
pub(crate) mod claims;
pub(crate) mod deeds;
pub(crate) mod gathered;
pub(crate) mod glimpse;
pub(crate) mod held;
pub(super) mod naming;
mod part;
pub(super) mod together;

use std::collections::{BTreeMap, BTreeSet};
use std::mem;
use std::sync::Arc;

use futures_util::future::try_join;
use lara_graph::{Direction, EdgeLabel, NodeLabel};
use leaph_gql::Value;
use leaph_gql::ast::{CmpOp, Expr as Said};
use leaph_gql::postgres::CatalogFunction;
use oleaph_data::{PropertyId, Record};
use oleaph_graph::{
    Bounds, Degree, EdgeValue, EdgesBetween, EdgesDirected, Ends, GlobalVertexId, Incident,
    Neighbors, PropertiesOf,
};

use self::afar::Afar;
use self::beside::Beside;
use self::changed::{Changed, Changes, Keeping, is_new};
use self::claims::{Claimed, Claims, Holding};
use self::deeds::{Deed, Deeds};
use self::glimpse::Glimpsed;
use self::held::{Properties, Read, Want};
use self::part::Part;
use super::Broken;
use super::fault::Fault;
use super::graph::{Graph, Listing};
use crate::catalog::Catalog;
use crate::catalog::columns::Cell;
use crate::catalog::index::by::By;
use crate::catalog::index::entry::{Holder, Place, Seen};
use crate::catalog::index::part::Reckons;
use crate::catalog::index::readable::Readable;
use crate::catalog::index::{Carriers, IndexId, Indexes, Sharing};
use crate::catalog::layout::{Bond, Layouts, Numbered};
use crate::catalog::mark::Mark;
use crate::catalog::numbers::Form;
use crate::catalog::system::{Lore, Untold, names};
use crate::catalog::table::alteration::Moving;
use crate::catalog::table::constraint::reference::Reference;
use crate::catalog::table::constraint::timing::Timed;
use crate::catalog::table::constraint::trigger::reactions::Reactions;
use crate::catalog::table::rules::{self, Breach, Doubt, Rule, Why};
use crate::catalog::table::{Orphan, Rows, Table, Tables};
use crate::plan::given::Given;
use crate::plan::{Along, Hop, Taken};
use crate::row::element::{Edge, Owner};
use crate::run::facts::gathered::Gathered;
use crate::run::facts::gathered::weight::Weigh;
use crate::run::facts::naming::{Party, Same, Through, Waiting};
use oleaph_shares::{Full, Lease, Room};

/// What is known of the graph: of the vertices what was read or written, and
/// how the rest differs from what a read finds.
#[derive(Debug, Clone, Default)]
pub(crate) struct Facts {
    /// The values of the query's parameters.
    given: Given,
    /// The memory for the query, and what of it this takes.
    lease: Lease,
    labels: BTreeMap<GlobalVertexId, Vec<NodeLabel>>,
    /// Those that the graph does not have.
    absent: BTreeSet<GlobalVertexId>,
    /// What vertices and edges have.
    properties: Properties,
    changed: Changed,
    /// Whose entries the changes are to keep.
    indexes: Indexes,
    /// Those of them that the graph knows nothing of yet.
    fresh: BTreeSet<IndexId>,
    /// What the changes are to keep to.
    tables: Tables,
    /// What the triggers of those do to what is changed.
    reactions: Arc<Reactions>,
    /// What was written and not yet held against the tables.
    touched: Touched,
    /// What the vertices were that were written since rows were last held
    /// against those they name: nothing for one that was not there.
    began: BTreeMap<GlobalVertexId, Option<Held>>,
    /// What only one may have that was written.
    claims: Claims,
    /// What is still to be looked at when all is over.
    waiting: Waiting,
    /// What the graph says of its indexes, once that is read.
    mark: Option<Mark>,
    /// The ids that new vertices are to get, where that is settled.
    numbers: Numbers,
    /// What to ask of the system, for a query of its tables.
    lore: Option<Arc<dyn Lore>>,
    /// What is known of the graph at another time, if the query looks at two.
    beside: Beside<Self>,
    /// What other parts of the graph told of theirs.
    afar: Arc<Afar>,
    /// What the query did.
    deeds: Deeds,
}

/// What a vertex is: its labels, and what it keeps.
pub(super) type Held = (Vec<NodeLabel>, Record);

/// A vertex that was written: what it was, and what it is.
#[derive(Debug)]
pub(super) struct Turned {
    /// Before, if it was there.
    pub was: Option<Held>,
    /// Now, if it is there.
    pub is: Option<Held>,
}

/// What a row keeps by what a column of its table is called now, where that is
/// something else.
#[derive(Debug)]
pub(super) struct Moved {
    owner: Owner,
    /// Before any of it was written, if it was there.
    was: Option<Record>,
    /// Now, if it is there.
    is: Option<Record>,
}

/// The ids that some new vertices are to get.
#[derive(Debug, Clone, Default)]
struct Numbers {
    /// By what the vertices go by.
    ids: BTreeMap<GlobalVertexId, GlobalVertexId>,
    /// What they go by, by the ids.
    vertices: BTreeMap<GlobalVertexId, GlobalVertexId>,
}

/// What an edit wrote, to be held against the tables.
#[derive(Debug, Clone, Default)]
struct Touched {
    /// The vertices and the edges that it wrote something of.
    owners: BTreeSet<Owner>,
    /// The vertices that it took a label off that edges may be there for.
    stripped: BTreeSet<GlobalVertexId>,
    /// A table whose rows a query says and that it took a row from.
    robbed: Option<NodeLabel>,
}

impl Facts {
    /// Nothing, of a graph whose edges and vertices have properties with them
    /// as `layouts` say.
    pub(crate) fn laid(layouts: Layouts) -> Self {
        Self {
            properties: Properties::laid(layouts),
            ..Self::default()
        }
    }

    /// These, for a query whose parameters have the values `given`.
    pub(super) fn for_given(self, given: Given) -> Self {
        Self { given, ..self }
    }

    /// The values of all its parameters.
    pub(super) fn all_given(&self) -> &BTreeMap<String, Value> {
        self.given.all()
    }

    /// Has the triggers do what `reactions` say from here on.
    pub(crate) fn react_by(&mut self, reactions: Arc<Reactions>) {
        self.reactions = reactions;
    }

    /// What the triggers of the tables do to what is changed.
    pub(crate) fn reactions(&self) -> &Reactions {
        &self.reactions
    }

    /// These, for a query that takes its memory of `room`.
    pub(crate) fn in_room(self, room: &Room) -> Self {
        let mut lease = room.keep();
        lease.owe(self.lease.bytes());
        Self { lease, ..self }
    }

    /// Nothing, unless what is known and was changed takes more than there is
    /// room for.
    pub(crate) fn settled(&mut self) -> Result<(), Full> {
        self.lease.settle()
    }

    /// What these take so far, which stays taken as long as that is held.
    pub(crate) fn staying(&mut self) -> Lease {
        let next = self.lease();
        mem::replace(&mut self.lease, next)
    }

    /// Nothing yet, of the memory for the query.
    pub(super) fn lease(&self) -> Lease {
        self.lease.beside()
    }

    /// So many `bytes` of that memory.
    pub(super) fn take(&self, bytes: usize) -> Result<Lease, Full> {
        let mut lease = self.lease();
        lease.hold(bytes)?;
        Ok(lease)
    }

    /// No rows yet, which take of that memory.
    pub(super) fn gather<T: Weigh>(&self) -> Gathered<T> {
        Gathered::of(self.lease())
    }

    /// These, and what is known `afar`.
    pub(super) fn with_afar(self, afar: Arc<Afar>) -> Self {
        Self { afar, ..self }
    }

    /// What other parts of the graph told of theirs.
    pub(super) fn afar(&self) -> &Afar {
        &self.afar
    }

    /// Where the columns for `property` have what compares as `compared` says.
    pub(super) fn bounds(
        &self,
        property: PropertyId,
        compared: &[(CmpOp, Value)],
    ) -> impl Iterator<Item = Bounds> {
        self.properties.bounds(property, compared)
    }

    /// The value of the query's parameter `name`.
    pub(super) fn given(&self, name: &str) -> Result<&Value, Fault> {
        self.given.get(name).ok_or(Fault::NotGiven)
    }

    /// Nothing, of the system's tables, of which `lore` can tell more.
    pub(super) fn of_system(lore: Arc<dyn Lore>) -> Self {
        Self {
            lore: Some(lore),
            ..Self::laid(names().layouts())
        }
    }

    /// These, where what is done from here on is noted.
    pub(crate) fn noting(self) -> Self {
        let deeds = Deeds::Noted(Vec::new());
        Self { deeds, ..self }
    }

    /// `what`, if it is.
    pub(super) fn noted<T>(&self, what: impl FnOnce() -> T) -> Option<T> {
        matches!(self.deeds, Deeds::Noted(_)).then(what)
    }

    /// Notes `deed`, if anyone wants to know.
    pub(super) fn note(&mut self, deed: impl FnOnce() -> Deed) {
        self.deeds.note(deed);
    }

    /// What was done since this was [noting](Self::noting).
    pub(crate) fn into_deeds(mut self) -> Vec<Deed> {
        self.move_on();
        match self.deeds {
            Deeds::Unnoted => Vec::new(),
            Deeds::Noted(deeds) => deeds,
        }
    }

    /// What `function` of the system is for `arguments`.
    pub(super) fn tell(
        &self,
        function: CatalogFunction,
        arguments: &[Value],
    ) -> Result<Value, Untold> {
        let lore = self.lore.as_ref().ok_or(Untold::Elsewhere)?;
        lore.tell(function, arguments)
    }

    /// Whether some of the edges `taken` may be there by another number than
    /// the catalog says, once none are by that one: a table that stores
    /// columns inline and is dropped takes its number with it.
    pub(super) fn may_go_by_another(&self, taken: &Taken) -> bool {
        self.properties.may_lie_elsewhere(taken)
    }

    /// Nothing, of a graph whose edges have them as those of this one do.
    pub(super) fn apart(&self) -> Self {
        Self {
            given: self.given.clone(),
            lease: self.lease(),
            properties: self.properties.apart(),
            ..Self::default()
        }
    }

    /// Nothing, where changes keep the entries of the indexes in `catalog`
    /// and keep to its tables.
    pub(crate) fn keeping(catalog: &Catalog) -> Self {
        Self {
            indexes: catalog.indexes().clone(),
            tables: catalog.tables().clone(),
            ..Self::laid(catalog.layouts())
        }
    }

    /// Has the changes keep the entries of the indexes in `catalog` from here
    /// on, and keep to its tables, whatever they went by before.
    pub(crate) fn go_by(&mut self, catalog: &Catalog) {
        let before = mem::replace(&mut self.tables, catalog.tables().clone());
        let now = |(rows, place): Through| {
            let was = before.get(rows)?.references().get(place)?;
            let mut all = self.tables.get(rows)?.references().iter();
            Some((rows, all.position(|reference| reference.is_as(was))?))
        };
        self.waiting = mem::take(&mut self.waiting).moved(now);
        self.heed(catalog);
    }

    /// Has changes keep to the indexes and the layouts of `catalog` from here on.
    fn heed(&mut self, catalog: &Catalog) {
        self.indexes = catalog.indexes().clone();
        let had = |owner| self.changed.had(owner);
        self.properties = mem::take(&mut self.properties).laid_anew(catalog.layouts(), had);
    }

    /// Goes by `catalog` from here on, which calls something otherwise and has the
    /// same tables, their references each in its place.
    pub(super) fn recall(&mut self, catalog: &Catalog) {
        self.tables = catalog.tables().clone();
        self.heed(catalog);
    }

    /// What each of `owners` keeps, and what was written of it or is gone kept,
    /// once a column is as `moving` says. All rows of its table are among them.
    ///
    /// # Errors
    ///
    /// [`Fault::Shared`].
    pub(super) fn moved(
        &self,
        moving: Moving,
        mut owners: BTreeSet<Owner>,
    ) -> Result<Vec<Moved>, Fault> {
        owners.extend(self.changed.met().into_iter().map(Owner::Node));
        let edges = self
            .changed
            .written_edges()
            .chain(self.changed.gone_edges());
        owners.extend(edges.map(Owner::Edge));
        let moved = owners.into_iter().filter_map(|owner| {
            let now = self.last(owner)?;
            let before = self.changed.before(owner, now);
            let is_there = self.shift(owner).is_some();
            let now = is_there.then_some(now);
            if now.is_some_and(|now| self.is_shared(moving, now)) {
                return Some(Err(Fault::Shared));
            }
            let record = |seen| moving.record(rules::row(moving.rows(), seen)?);
            Some(Ok(Moved {
                owner,
                was: record(before),
                is: record(now),
            }))
        });
        moved.collect()
    }

    /// Whether `now`, if it is a row of the table that `moving` is of, has
    /// something under one of the two properties for anything else.
    fn is_shared(&self, moving: Moving, now: Seen<'_>) -> bool {
        let [from, to] = moving.properties();
        let Some(record) = rules::row(moving.rows(), Some(now)) else {
            return false;
        };
        let labels = match now {
            Seen::Node(labels, _) => labels,
            Seen::Edge(..) => &[],
        };
        let others = labels.iter().map(|label| Rows::Nodes(*label));
        let mut others = others.filter(|rows| *rows != moving.rows());
        let mut is_of_others = || {
            others.any(|rows| {
                let table = self.tables.get(rows);
                let has = |property| table.is_some_and(|table| table.column(property).is_some());
                let is_by = |property| self.indexes.are_by(|of| rows.are(of), property);
                [from, to].into_iter().any(|one| has(one) || is_by(one))
            })
        };
        record.get(to).is_some() || (record.get(from).is_some() && is_of_others())
    }

    /// Has what was `moved` be so.
    pub(super) fn settle_moved(&mut self, moving: Moving, moved: Vec<Moved>) {
        for Moved { owner, was, is } in moved {
            if let Some(was) = was {
                self.changed.restate(owner, was);
            }
            let Some(is) = is else { continue };
            self.replace(owner, is);
        }
        for (labels, record) in self.began.values_mut().flatten() {
            let kept = rules::row(moving.rows(), Some(Seen::Node(labels, record)));
            if let Some(kept) = kept.and_then(|kept| moving.record(kept)) {
                *record = kept;
            }
        }
    }

    /// Has index `id`, which the graph knows nothing of, have its entry of each
    /// of `owners`, which are all known.
    pub(super) fn fill(&mut self, id: IndexId, owners: impl IntoIterator<Item = Owner>) {
        let _new = self.fresh.insert(id);
        let owners: Vec<_> = owners.into_iter().collect();
        self.claims.write(owners.iter().copied());
        self.changed.fill(owners);
    }

    /// The edges of `label` that were written and are there.
    pub(super) fn own_edges(&self, label: EdgeLabel) -> BTreeSet<Edge> {
        self.told_edges(label, std::iter::empty())
            .into_iter()
            .collect()
    }

    /// Has the new vertices in `numbers` get the ids there.
    pub(crate) fn number(&mut self, numbers: BTreeMap<GlobalVertexId, GlobalVertexId>) {
        let vertices = numbers.iter().map(|(vertex, id)| (*id, *vertex));
        self.numbers = Numbers {
            vertices: vertices.collect(),
            ids: numbers,
        };
    }

    /// The id of `vertex`, unless it is new and that is not settled.
    pub(crate) fn id(&self, vertex: GlobalVertexId) -> Option<GlobalVertexId> {
        let id = self.numbers.ids.get(&vertex).copied();
        id.or_else(|| (!is_new(vertex)).then_some(vertex))
    }

    /// What the vertex whose id is `id` goes by here.
    pub(super) fn vertex(&self, id: GlobalVertexId) -> GlobalVertexId {
        self.numbers.vertices.get(&id).copied().unwrap_or(id)
    }

    /// What the graph says of its indexes, if that was read.
    pub(super) const fn mark(&self) -> Option<Mark> {
        self.mark
    }

    /// What something keeps that was `before` and is to be `after`, once its
    /// values are of the types that its tables declare; `None` when they are.
    pub(super) fn typed(
        &self,
        before: Option<Seen<'_>>,
        after: Seen<'_>,
    ) -> Result<Option<Record>, Breach> {
        rules::typed(&self.tables, before, after)
    }

    /// What `now`, if it is to keep `whole`, keeps once it is as the table of
    /// `rows` says, which it was there before.
    pub(super) fn adapted(
        &self,
        rows: Rows,
        (now, whole): (Seen<'_>, Record),
        reckons: &dyn Reckons<Error = Fault>,
    ) -> Result<Record, Fault> {
        rules::adapted(&self.tables, rows, (now, whole), reckons)
    }

    /// What `after` keeps once it has what its tables have computed of the rest;
    /// `None` when they have nothing.
    pub(super) fn computed(
        &self,
        after: Seen<'_>,
        reckons: &dyn Reckons<Error = Fault>,
    ) -> Result<Option<Record>, Fault> {
        rules::computed(&self.tables, after, reckons)
    }

    /// The properties that the tables of vertices with `labels` compute.
    pub(super) fn computes(&self, labels: &BTreeSet<NodeLabel>) -> BTreeSet<PropertyId> {
        rules::computes(&self.tables, labels)
    }

    /// Nothing, unless one of the properties that something `said` to have is
    /// computed by a table that `after` is in.
    pub(super) fn unsaid(
        &self,
        after: Seen<'_>,
        said: &BTreeSet<PropertyId>,
    ) -> Result<(), Breach> {
        rules::unsaid(&self.tables, after, said)
    }

    /// The tables, if one of them is on its way out.
    pub(super) fn going(&self) -> Option<&Tables> {
        Some(&self.tables).filter(|tables| tables.some_go())
    }

    /// Whether something is declared of the edges of `label`.
    pub(super) fn is_declared(&self, label: EdgeLabel) -> bool {
        self.tables.are_of_edges(label)
    }

    /// Nothing, unless an edge of `label` may not go between vertices that
    /// carry `from` and `to`.
    pub(super) fn joins(
        &self,
        label: EdgeLabel,
        (from, to): (&[NodeLabel], &[NodeLabel]),
    ) -> Result<(), Breach> {
        rules::joins(&self.tables, label, (from, to))
    }

    /// What becomes of an edge of `label` when an end of it leaves.
    pub(super) fn orphans(&self, label: EdgeLabel) -> Orphan {
        self.tables.orphans(label)
    }

    /// The vertices that lost a label that edges may be there for, since
    /// [`Self::added`] was last asked.
    pub(super) fn adrift(&self) -> BTreeSet<GlobalVertexId> {
        let stripped = self.touched.stripped.iter().copied();
        stripped
            .filter(|vertex| self.is_there(*vertex).is_ok())
            .collect()
    }

    /// Nothing, unless what was written since [`Self::added`] was last asked does
    /// not keep to the columns of its tables.
    pub(super) fn keep(&self) -> Result<(), Breach> {
        if let Some(robbed) = self.touched.robbed {
            return Err(Breach::new(Rows::Nodes(robbed), Why::Kept));
        }
        let mut shifts = self.shifts();
        shifts.try_for_each(|(before, after)| rules::check(&self.tables, before, after))
    }

    /// What was written since [`Self::added`] was last asked and may not meet a
    /// condition of its tables.
    pub(super) fn doubted(&self) -> impl Iterator<Item = Doubt<'_>> {
        let shifts = self.shifts();
        shifts.flat_map(|(before, after)| rules::doubted(&self.tables, before, after))
    }

    /// Each that was written since [`Self::added`] was last asked, as by
    /// [`Self::shift`].
    fn shifts(&self) -> impl Iterator<Item = (Option<Seen<'_>>, Seen<'_>)> {
        let owners = self.touched.owners.iter();
        owners.filter_map(|owner| self.shift(*owner))
    }

    /// The new edges among what was written since this was last asked, whose
    /// ends are still to be looked at.
    pub(super) fn added(&mut self) -> BTreeSet<Edge> {
        let owners = mem::take(&mut self.touched).owners;
        let edges = owners.iter().filter_map(|owner| {
            let (before, _) = self.shift(*owner)?;
            if let (Owner::Edge(edge), None) = (*owner, before) {
                Some(edge)
            } else {
                None
            }
        });
        let edges = edges.collect();
        self.claims.write(owners);
        edges
    }

    /// The rules of the table of `rows`, and of the types of its columns, that `record`,
    /// what a row of it keeps that was there before them, may not meet.
    pub(super) fn unmet<'s>(
        &'s self,
        rows: Rows,
        record: &'s Record,
    ) -> impl Iterator<Item = Doubt<'s>> {
        let table = self.tables.get(rows).into_iter();
        let domains = table.clone().flat_map(Table::unruled);
        let domains = domains.map(move |rules| (Rule::Domain, rules, record));
        let unmet = table.flat_map(Table::unmet);
        domains.chain(unmet.map(move |(place, condition)| {
            (Rule::Condition(rows, place), condition.says(), record)
        }))
    }

    /// Has what was written since [`Self::added`] was last asked keep values of
    /// the types that its tables declare: a [`Breach`] when it has others. What
    /// they have computed it has as `reckons` says.
    pub(super) fn retype(&mut self, reckons: &dyn Reckons<Error = Fault>) -> Result<(), Fault> {
        let mut retyped = Vec::new();
        for owner in &self.touched.owners {
            let Some((before, after)) = self.shift(*owner) else {
                continue;
            };
            let typed = self.typed(before, after)?;
            let now = typed.as_ref().map_or(after, |typed| after.keeping(typed));
            let computed = self.computed(now, reckons)?;
            retyped.extend(computed.or(typed).map(|record| (*owner, record)));
        }
        for (owner, typed) in retyped {
            self.rewrite(owner, typed);
        }
        Ok(())
    }

    fn touch(&mut self, owner: Owner) {
        if self.is_indexed(owner) {
            let _new = self.touched.owners.insert(owner);
        }
    }

    /// Notes what `vertex` is, before that changes.
    fn begin(&mut self, vertex: GlobalVertexId) {
        if self.tables.are_referring() && !self.began.contains_key(&vertex) {
            let held = self.held(vertex);
            let _none = self.began.insert(vertex, held);
        }
    }

    /// What `vertex` is, if it is there and all of it is known.
    pub(super) fn held(&self, vertex: GlobalVertexId) -> Option<Held> {
        self.is_there(vertex).ok()?;
        let labels = self.labels(vertex)?.to_vec();
        Some((labels, self.record(Owner::Node(vertex))?.clone()))
    }

    /// The vertices that were written since this was last asked.
    pub(super) fn turned(&mut self) -> Vec<Turned> {
        let began = mem::take(&mut self.began).into_iter();
        let turned = began.map(|(vertex, was)| Turned {
            was,
            is: self.held(vertex),
        });
        turned.collect()
    }

    /// Has nobody look at what names a vertex that is gone, all of whose labels
    /// were such that `nothing_names` one.
    pub(super) fn unlearn_turned(&mut self, nothing_names: impl Fn(&NodeLabel) -> bool) {
        let mut began = mem::take(&mut self.began);
        began.retain(|vertex, was| {
            let labels = was.iter().flat_map(|(labels, _)| labels);
            self.held(*vertex).is_some() || !labels.into_iter().all(&nothing_names)
        });
        self.began = began;
    }

    /// The vertices that were written, each with what it is now, if it is
    /// there.
    pub(super) fn written(&self) -> impl Iterator<Item = (GlobalVertexId, Option<Held>)> {
        let written = self.changed.met().into_iter();
        written.map(|vertex| (vertex, self.held(vertex)))
    }

    /// Each way in which rows name others.
    pub(super) fn references(&self) -> Vec<(Through, Reference)> {
        let all = self.tables.iter().flat_map(|(rows, table)| {
            let references = table.references().iter().enumerate();
            references.map(move |(place, reference)| ((rows, place), reference.clone()))
        });
        all.collect()
    }

    /// Those of the table of `rows` that rows which were there before are still
    /// to be held against.
    pub(super) fn unproven(&self, rows: Rows) -> Vec<(Through, Reference)> {
        let table = self.tables.get(rows).into_iter();
        let unproven = table.flat_map(Table::unproven);
        unproven
            .map(|(place, reference)| ((rows, place), reference.clone()))
            .collect()
    }

    /// The reference in that place of that table.
    pub(super) fn reference(&self, (rows, place): Through) -> Option<&Reference> {
        self.tables.get(rows)?.references().get(place)
    }

    /// What a row of the table of `rows` has under `property` that says nothing
    /// of it, if that is the same each time.
    pub(super) fn preset(&self, rows: Rows, property: PropertyId) -> Option<&Said> {
        self.tables.get(rows)?.column(property)?.preset()
    }

    /// An index in which the vertices of `label` that have the same under all of
    /// `by` lie together, if there is one to go by: the least that would do.
    pub(super) fn leading(&self, label: NodeLabel, by: &By) -> Option<Readable> {
        let all = self.indexes.readable(Carriers::Nodes(label));
        let is_led = |index: &Readable| index.plain().is_some_and(|own| own.leads(by));
        let leading = all.filter(is_led);
        leading.min_by_key(|index| index.by().sorted().len())
    }

    /// Has `same` be there for what names it `through` a reference once all is
    /// over, as something was changed on this `side`.
    pub(super) fn owe(&mut self, through: Through, same: Same, side: Party) {
        self.waiting.owe(through, same, side);
    }

    /// Whether what goes `through` that `reference` is owed until then.
    pub(super) fn is_put_off(&self, through: Through, reference: &Reference) -> bool {
        self.waiting.is_put_off(through, reference)
    }

    /// Has references wait as `timed` says: what waits no longer.
    pub(super) fn heed_timed(&mut self, timed: &Timed) -> Vec<(Through, Party, Same)> {
        let references = self.references();
        self.waiting.heed(timed, &references)
    }

    /// What is owed, all being over.
    pub(super) fn due(&mut self) -> Vec<(Through, Party, Same)> {
        self.waiting.due()
    }

    /// What `owner` was before any change, if it was there, and what it is,
    /// if all of that is known and it is not gone.
    pub(super) fn shift(&self, owner: Owner) -> Option<(Option<Seen<'_>>, Seen<'_>)> {
        match owner {
            Owner::Node(vertex) => self.is_there(vertex).ok()?,
            Owner::Edge(edge) => self.is_linked(edge).ok()?,
        }
        let now = self.last(owner)?;
        Some((self.changed.before(owner, now), now))
    }

    /// What `owner` is, or was when it went, if all of that is known.
    fn last(&self, owner: Owner) -> Option<Seen<'_>> {
        let record = self.record(owner)?;
        Some(match owner {
            Owner::Node(vertex) => Seen::Node(self.labels(vertex)?, record),
            Owner::Edge(edge) => Seen::Edge(edge.label(), record),
        })
    }

    /// Whether changes keep the entries of indexes of `owner` or keep to a
    /// table it may be in, so that all of it is to be known where some of it
    /// is written. That holds of every edge as long as some table goes, as its ends
    /// may go with that.
    pub(super) fn is_indexed(&self, owner: Owner) -> bool {
        match owner {
            Owner::Node(_) => self.indexes.are_of(None) || self.tables.are_of_nodes(),
            Owner::Edge(edge) => {
                let label = edge.label();
                let is_told = self.indexes.are_of(Some(label)) || self.tables.are_of_edges(label);
                is_told || self.tables.some_go()
            }
        }
    }

    /// Another vertex, which carries `labels`, ascending, and keeps `record`
    /// beside it, for whoever holds `held`; `None` when there are too many.
    pub(super) fn add_vertex(
        &mut self,
        labels: Vec<NodeLabel>,
        record: Record,
        held: impl Iterator<Item = GlobalVertexId>,
    ) -> Option<GlobalVertexId> {
        self.lease.owe(of_one(&record));
        let near = held.filter(|vertex| !is_new(*vertex)).collect();
        let vertex = self.changed.add_vertex(near)?;
        self.begin(vertex);
        self.touch(Owner::Node(vertex));
        let _none = self.labels.insert(vertex, labels);
        self.properties.write(Owner::Node(vertex), record);
        Some(vertex)
    }

    /// Another edge `ends`, which keeps `record`, and carries `value` for the
    /// program that numbered its label, if one did.
    pub(super) fn add_edge(
        &mut self,
        ends: Ends,
        record: Record,
        value: Option<EdgeValue>,
    ) -> Edge {
        self.lease.owe(of_one(&record));
        let edge = self.changed.add_edge(ends, value);
        self.properties.write(Owner::Edge(edge), record);
        self.touch(Owner::Edge(edge));
        edge
    }

    /// `vertex`, whose labels are known, carries `labels` instead.
    pub(super) fn relabel(&mut self, vertex: GlobalVertexId, labels: Vec<NodeLabel>) {
        self.lease.owe(of_one(&Record::default()));
        self.begin(vertex);
        self.touch(Owner::Node(vertex));
        let now: BTreeSet<_> = labels.iter().copied().collect();
        if let Some(before) = self.labels.insert(vertex, labels) {
            let is_lost = |label: &&NodeLabel| !now.contains(label);
            self.rob(before.iter().copied().filter(|label| is_lost(&label)));
            let mut lost = before.iter().filter(is_lost);
            if lost.any(|label| self.tables.anchored(&[*label]).next().is_some()) {
                let _new = self.touched.stripped.insert(vertex);
            }
            self.changed.relabeled(vertex, before);
        }
    }

    /// `owner` keeps `record` instead of what is known.
    pub(super) fn rewrite(&mut self, owner: Owner, record: Record) {
        if let Owner::Node(vertex) = owner {
            self.begin(vertex);
        }
        self.replace(owner, record);
        self.touch(owner);
    }

    /// `owner` keeps `record`, and what it kept is known as long as that is what
    /// the graph has.
    fn replace(&mut self, owner: Owner, record: Record) {
        self.lease.owe(of_one(&record));
        let before = self.record(owner).cloned();
        self.properties.write(owner, record);
        let idle = before.and_then(|before| self.changed.rewritten(owner, before));
        if let Some(idle) = idle {
            self.lease.spare(of_one(&idle));
        }
    }

    /// Notes that something does not carry `labels` any more.
    fn rob(&mut self, labels: impl IntoIterator<Item = NodeLabel>) {
        let is_of_query = |label: &NodeLabel| {
            let table = self.tables.get(Rows::Nodes(*label));
            table.is_some_and(|table| table.openness().is_of_query())
        };
        let robbed = labels.into_iter().find(is_of_query);
        self.touched.robbed = self.touched.robbed.or(robbed);
    }

    /// `vertex` is gone.
    pub(super) fn remove_vertex(&mut self, vertex: GlobalVertexId) {
        self.lease.owe(of_one(&Record::default()));
        self.begin(vertex);
        let labels = self.labels(vertex).map(<[_]>::to_vec);
        self.rob(labels.unwrap_or_default());
        self.changed.remove_vertex(vertex);
    }

    /// `edge` is gone.
    pub(super) fn remove_edge(&mut self, edge: Edge) {
        self.lease.owe(of_one(&Record::default()));
        self.changed.remove_edge(edge);
    }

    /// Forgets what was added and is gone, some of it later than now: whoever
    /// adds and removes for long has room for what is there.
    pub(crate) fn forget(&mut self) {
        let bygone: BTreeSet<_> = self.changed.forget().into_iter().collect();
        if bygone.is_empty() {
            return;
        }
        for owner in &bygone {
            let _labels = owner
                .vertex()
                .and_then(|vertex| self.labels.remove(&vertex));
            let record = self.properties.forget(*owner).unwrap_or_default();
            let gone = of_one(&Record::default());
            self.lease.spare(of_one(&record).saturating_add(gone));
        }
        self.claims.forget(&bygone);
    }

    /// Nothing, unless `vertex` is gone.
    pub(super) fn is_there(&self, vertex: GlobalVertexId) -> Result<(), Fault> {
        if self.changed.is_gone(vertex) {
            Err(Fault::Gone)
        } else {
            Ok(())
        }
    }

    /// Nothing, unless `edge` is gone.
    pub(super) fn is_linked(&self, edge: Edge) -> Result<(), Fault> {
        if self.changed.is_unlinked(edge) {
            Err(Fault::Gone)
        } else {
            Ok(())
        }
    }

    /// What came to have a value that only one may since this was last asked, where
    /// nothing else that was written has it.
    ///
    /// # Errors
    ///
    /// [`Fault::Taken`] when something else has, and [`Fault::Unordered`].
    pub(crate) fn claim(&mut self, reckons: &dyn Reckons<Error = Fault>) -> Result<Claimed, Fault> {
        let mut claims = mem::take(&mut self.claims);
        let facts = &*self;
        let claimed = claims.claim(&Reckoned { facts, reckons })?;
        self.claims = claims;
        Ok(claimed)
    }

    /// Nothing, if nothing else has what is `claimed`, where the graph has `told`
    /// under each of its keys.
    ///
    /// # Errors
    ///
    /// [`Fault::Taken`] when something does.
    pub(crate) fn grant(
        &self,
        (claimed, told): (&Claimed, &[Option<Vec<u8>>]),
        reckons: &dyn Reckons<Error = Fault>,
    ) -> Result<(), Fault> {
        let facts = self;
        claimed.granted(told, &Reckoned { facts, reckons })
    }

    /// All that was changed, where `reckons` says what indexes have of it that is
    /// computed.
    pub(crate) fn changes(&self, reckons: &dyn Reckons<Error = Fault>) -> Result<Changes, Fault> {
        self.changed.all(
            Keeping::of((&self.indexes, &self.fresh), &self.properties, reckons),
            |vertex| self.labels(vertex),
            |owner| self.record(owner),
        )
    }

    /// The vertices that carry `label`, or all of them without one, where
    /// the graph lists `listed`.
    pub(super) fn vertices(
        &self,
        label: Option<NodeLabel>,
        listed: Vec<GlobalVertexId>,
    ) -> Vec<GlobalVertexId> {
        let carries = |vertex: &GlobalVertexId| {
            label.is_none_or(|label| {
                let labels = self.labels(*vertex).unwrap_or_default();
                labels.contains(&label)
            })
        };
        let written = self.changed.relabeled_vertices();
        let written = written.chain(self.changed.new_vertices()).filter(carries);
        let mut vertices = listed;
        vertices.retain(|vertex| !self.changed.is_outdated(*vertex));
        vertices.extend(written);
        vertices.sort_unstable();
        vertices
    }

    /// Takes note of a `mark` of the graph: the newest tells whether there
    /// are newer indexes.
    pub(super) fn meet(&mut self, mark: Option<Mark>) {
        self.mark = self.mark.max(mark);
    }

    /// Whether `index` is to go by, now that a partition of the graph is
    /// marked `mark`.
    pub(super) fn trusts(&mut self, index: &Readable, mark: Mark) -> bool {
        self.meet(Some(mark));
        index.is_whole_by(mark)
    }

    /// The vertices that carry `label`, or all of them without one, where the
    /// graph lists `listed`, and what it has of its indexes is `listing`.
    pub(super) fn listed(
        &mut self,
        label: Option<NodeLabel>,
        listed: Vec<GlobalVertexId>,
        listing: &Listing,
    ) -> Vec<GlobalVertexId> {
        self.meet(Some(listing.mark));
        self.vertices(label, listed)
    }

    /// The edges with `label` among those that an index `told` of and those
    /// that were written, whose values may be others since.
    pub(super) fn told_edges(
        &self,
        label: EdgeLabel,
        told: impl Iterator<Item = Numbered>,
    ) -> Vec<Edge> {
        let told = told.map(|edge| Edge::new(edge.ends, edge.number));
        let written = self.changed.written_edges();
        let written = written.filter(|edge| edge.label() == label);
        let all = told.chain(written);
        let edges: BTreeSet<_> = all
            .filter(|edge| !self.changed.is_unlinked(*edge))
            .collect();
        edges.into_iter().collect()
    }

    /// The vertices that carry `label` among those that an index `told` of
    /// and those that were written, whose values may be others since.
    pub(super) fn told(
        &self,
        label: NodeLabel,
        told: impl Iterator<Item = GlobalVertexId>,
    ) -> Vec<GlobalVertexId> {
        let carries = |vertex: &GlobalVertexId| {
            let labels = self.labels(*vertex).unwrap_or_default();
            labels.contains(&label)
        };
        let written = self.changed.rewritten_vertices().filter(carries);
        let listed = told.chain(written).collect();
        let mut vertices = self.vertices(Some(label), listed);
        vertices.dedup();
        vertices
    }

    /// Whether there is such a vertex as `vertex`, if that is known.
    pub(crate) fn has(&self, vertex: GlobalVertexId) -> Option<bool> {
        if self.changed.is_gone(vertex) || self.absent.contains(&vertex) {
            Some(false)
        } else {
            self.labels(vertex).map(|_| true)
        }
    }

    /// The labels of `vertex`, if they are known.
    pub(crate) fn labels(&self, vertex: GlobalVertexId) -> Option<&[NodeLabel]> {
        self.labels.get(&vertex).map(Vec::as_slice)
    }

    /// What `owner` has under `property`, or what is to be read to know it.
    pub(super) fn property(
        &self,
        owner: Owner,
        property: PropertyId,
    ) -> Result<Option<&[u8]>, Want> {
        self.properties.get(owner, property)
    }

    /// The record of `owner`, if it is known.
    pub(super) fn record(&self, owner: Owner) -> Option<&Record> {
        self.properties.record(owner)
    }

    /// Reads `missing` from `graph`, for this to [`learn`](Self::learn) it.
    pub(super) async fn look<G: Graph>(
        &self,
        graph: &G,
        missing: BTreeSet<Want>,
    ) -> Result<Read, Broken<G::Error>> {
        Read::of(graph, missing, &self.properties).await
    }

    /// Knows what is `missing`, as `graph` has it: a part of it after another
    /// where that is much, for there to be room for each before it is read.
    pub(super) async fn find<G: Graph>(
        &mut self,
        graph: &G,
        mut missing: BTreeSet<Want>,
    ) -> Result<(), Broken<G::Error>> {
        let mut part = Part::default();
        while !missing.is_empty() {
            let last = missing.iter().nth(part.most().get()).copied();
            let later = last.map(|next| missing.split_off(&next));
            let read = self.look(graph, missing).await?;
            part = part.after(read.weight());
            self.learn(read)?;
            missing = later.unwrap_or_default();
        }
        Ok(())
    }

    /// Knows what was `read`.
    pub(super) fn learn<E>(&mut self, read: Read) -> Result<(), Broken<E>> {
        self.lease.add(read.weight())?;
        for (vertex, labels) in read.teach(&mut self.properties)? {
            if let Some(labels) = labels {
                let _none = self.labels.insert(vertex, labels);
            } else {
                let _is_new = self.absent.insert(vertex);
            }
        }
        Ok(())
    }

    /// Goes by the graph as it was when this was first asked, since
    /// [`Self::move_on`] was.
    pub(super) fn look_back(&mut self) {
        self.beside = mem::take(&mut self.beside).look_back(self);
    }

    /// Goes by the graph as it was changed.
    pub(super) fn catch_up(&mut self) {
        self.beside = mem::take(&mut self.beside).catch_up(self, Self::take_in);
    }

    /// Goes by the graph as it was changed from here on, whatever is asked
    /// next.
    pub(super) fn move_on(&mut self) {
        self.catch_up();
        self.beside = Beside::Nothing;
    }

    /// Knows what was read by `before`, which is of the same graph before some
    /// of what was changed here.
    fn take_in(&mut self, before: &Self) {
        held::add_unknown(&mut self.labels, &before.labels);
        self.absent.extend(&before.absent);
        self.properties.take_in(&before.properties);
        self.meet(before.mark);
    }

    /// What is not known of `owners` and has to be, for the entries of indexes
    /// to be kept when they are gone.
    pub(super) fn unindexed(&self, owners: impl IntoIterator<Item = Owner>) -> BTreeSet<Want> {
        let mut wants = BTreeSet::new();
        for owner in owners {
            if !self.is_indexed(owner) {
                continue;
            }
            if let Owner::Node(vertex) = owner
                && self.labels(vertex).is_none()
            {
                let _new = wants.insert(Want::Labels(vertex));
            }
            if self.record(owner).is_none() {
                let _new = wants.insert(Want::Record(owner));
            }
        }
        wants
    }

    /// The edges that a hop `along` takes, of those `taken`, from each of
    /// `vertices`.
    pub(super) async fn edges<G: Graph>(
        &self,
        graph: &G,
        vertices: &BTreeSet<GlobalVertexId>,
        along: Along,
        taken: &Taken,
    ) -> Result<Edges, Broken<G::Error>> {
        let ways = ways(along);
        let old: Vec<_> = vertices
            .iter()
            .copied()
            .filter(|vertex| !is_new(*vertex))
            .collect();
        let mut edges = read(graph, &old, ways, taken).await?;
        for found in edges.values_mut() {
            found.retain(|edge| !self.changed.is_unlinked(*edge));
        }
        for vertex in vertices {
            let linked = self.changed.linked(*vertex);
            let linked = linked.filter(|edge| is_taken(*edge, *vertex, ways, taken));
            edges.entry(*vertex).or_default().extend(linked);
        }
        Ok(edges)
    }

    /// Where the edges of each of `vertices` lead, whichever way they go and whatever their
    /// label: of all of them, or of as many as the number beside it.
    pub(super) async fn linked<G: Graph>(
        &self,
        graph: &G,
        vertices: &BTreeMap<GlobalVertexId, u32>,
    ) -> Result<BTreeMap<GlobalVertexId, Vec<GlobalVertexId>>, Broken<G::Error>> {
        let kept = vertices.iter().filter(|(vertex, _)| !is_new(**vertex));
        let asks = kept.map(|(vertex, most)| {
            let gone = self.changed.unlinked(*vertex).count();
            let gone = u32::try_from(gone).unwrap_or(u32::MAX);
            Incident::new(*vertex, most.saturating_add(gone))
        });
        let asks: Vec<_> = asks.collect();
        let read = if asks.is_empty() {
            Vec::new()
        } else {
            graph.read(&asks).await.map_err(Broken::Unread)?
        };
        let old = vertices.keys().filter(|vertex| !is_new(**vertex));
        let mut found = BTreeMap::new();
        for (vertex, ends) in old.zip(read) {
            let _none = found.insert(*vertex, ends?);
        }
        let linked = vertices.keys().map(|vertex| {
            let ends = found.remove(vertex).unwrap_or_default();
            (*vertex, self.led_to(*vertex, ends))
        });
        Ok(linked.collect())
    }

    /// Where the edges of `vertex` lead once all is changed: those with `ends` were there.
    fn led_to(&self, vertex: GlobalVertexId, mut ends: Vec<Ends>) -> Vec<GlobalVertexId> {
        for gone in self.changed.unlinked(vertex) {
            let at = ends.iter().position(|ends| *ends == gone.ends());
            let _gone = at.map(|at| ends.swap_remove(at));
        }
        let new = self.changed.linked(vertex).map(Edge::ends);
        let led = ends.into_iter().chain(new);
        let led = led.map(|edge| {
            if edge.from() == vertex {
                edge.to()
            } else {
                edge.from()
            }
        });
        led.collect()
    }

    /// The edges without properties that `hop` takes from each of `vertices`,
    /// of a graph that nothing changes.
    pub(super) async fn bare_edges<G: Graph>(
        graph: &G,
        vertices: &BTreeSet<GlobalVertexId>,
        hop: &Hop,
    ) -> Result<Edges, Broken<G::Error>> {
        let Taken::Of(label) = hop.taken else {
            return Ok(Edges::new());
        };
        // One way after the other, as a graph reads many vertices one way
        // faster together.
        let sides = ways(hop.along).iter().flat_map(|way| {
            let vertices = vertices.iter();
            vertices.map(move |vertex| (*vertex, *way, label))
        });
        Ok(told_apart(&bare(graph, sides.collect()).await?))
    }

    /// How many edges a hop `along` takes, of those `taken`, if that is by
    /// their label, from each of `vertices`, of a graph that nothing changes.
    /// One that goes both ways has a loop twice.
    pub(super) async fn degrees<G: Graph>(
        graph: &G,
        vertices: &BTreeSet<GlobalVertexId>,
        along: Along,
        taken: &Taken,
    ) -> Result<BTreeMap<GlobalVertexId, u64>, Broken<G::Error>> {
        let Taken::Of(label) = *taken else {
            return Ok(BTreeMap::new());
        };
        let vertices: Vec<_> = vertices.iter().copied().collect();
        let numbers = std::iter::once(label).chain(carrying(label));
        let sides = numbers.flat_map(|number| sides(&vertices, ways(along), number));
        let sides: Vec<_> = sides.collect();
        let asks: Vec<_> = sides
            .iter()
            .map(|side| Degree::new(neighbors(side)))
            .collect();
        let found = graph.read(&asks).await.map_err(Broken::Unread)?;
        let mut degrees = BTreeMap::new();
        for ((vertex, ..), degree) in sides.into_iter().zip(found) {
            let sum: &mut u64 = degrees.entry(vertex).or_default();
            *sum = sum.saturating_add(degree?.into());
        }
        Ok(degrees)
    }

    /// The edges between each two that `all` say, by their label, whatever
    /// they have for properties.
    pub(super) async fn between<G: Graph>(
        &self,
        graph: &G,
        all: &BTreeSet<Ends>,
    ) -> Result<BTreeMap<Ends, Vec<Edge>>, Broken<G::Error>> {
        let old = all
            .iter()
            .copied()
            .filter(|ends| !is_new(ends.from()) && !is_new(ends.to()));
        let mut edges = between(graph, old).await?;
        for found in edges.values_mut() {
            found.retain(|edge| !self.changed.is_unlinked(*edge));
        }
        for ends in all {
            let linked = self.changed.linked(ends.from());
            let linked =
                linked.filter(|edge| edge.to() == ends.to() && edge.label() == ends.label());
            edges.entry(*ends).or_default().extend(linked);
        }
        Ok(edges)
    }

    /// What each of `edges` carries for the program that numbered its label.
    /// Of several alike, those that go first are those that carry the least.
    pub(super) async fn values<G: Graph>(
        &self,
        graph: &G,
        edges: &BTreeSet<Edge>,
    ) -> Result<BTreeMap<Edge, EdgeValue>, Broken<G::Error>> {
        let of_programs = edges.iter().filter(|edge| Form::of(edge.label()).is_none());
        let (old, new): (Vec<Edge>, Vec<_>) =
            of_programs.partition(|edge| self.changed.is_old(**edge));
        let mut alike: BTreeMap<Ends, Vec<Edge>> = BTreeMap::new();
        for edge in old {
            alike.entry(edge.ends()).or_default().push(edge);
        }
        let asks: Vec<_> = alike.keys().copied().map(EdgesBetween::new).collect();
        let found = graph.read(&asks).await.map_err(Broken::Unread)?;
        let mut values = BTreeMap::new();
        for ((ends, those), carried) in alike.into_iter().zip(found) {
            let left = carried?.into_iter().skip(self.changed.count_unlinked(ends));
            let carrying = those.into_iter().zip(left);
            values.extend(carrying.filter_map(|(edge, value)| Some((edge, value?))));
        }
        let new = new.into_iter();
        values.extend(new.filter_map(|edge| Some((edge, self.changed.valued(edge)?))));
        Ok(values)
    }

    /// `vertex` gets `cells`, of properties that a program numbered.
    pub(super) fn give(&mut self, vertex: GlobalVertexId, cells: Vec<Cell>) {
        self.changed.give(vertex, cells);
    }

    /// Has each vertex that others go `into` get what these have of
    /// properties that a program numbered and that it lacks. Of several that
    /// have it, the first by their numbers says what that is.
    pub(super) async fn hand_down<G: Graph>(
        &mut self,
        graph: &G,
        into: &BTreeMap<GlobalVertexId, GlobalVertexId>,
    ) -> Result<(), Broken<G::Error>> {
        let all: BTreeSet<_> = into
            .iter()
            .flat_map(|(other, keep)| [*other, *keep])
            .collect();
        let old: Vec<_> = all.into_iter().filter(|vertex| !is_new(*vertex)).collect();
        let asks: Vec<_> = old.iter().copied().map(PropertiesOf::new).collect();
        let found = graph.read(&asks).await.map_err(Broken::Unread)?;
        let mut held: BTreeMap<GlobalVertexId, Vec<Cell>> = BTreeMap::new();
        for (vertex, cells) in old.into_iter().zip(found) {
            let cells = cells?.into_iter();
            let cells = cells.map(|(column, value)| Cell::new(column, value));
            let of_programs = cells.filter(Cell::is_of_program).collect();
            let _none = held.insert(vertex, of_programs);
        }
        for (other, keep) in into {
            let mut handed = held.remove(other).unwrap_or_default();
            handed.extend_from_slice(self.changed.given(*other));
            let kept = held.get(keep).into_iter().flatten();
            let kept: Vec<_> = kept.chain(self.changed.given(*keep)).copied().collect();
            handed.retain(|cell| !kept.iter().any(|has| has.is_beside(cell)));
            if !handed.is_empty() {
                self.changed.give(*keep, handed);
            }
        }
        Ok(())
    }

    /// The vertices and the edges that were changed and are there, and the ends
    /// of these: whether those are seen says what is seen of the changes.
    pub(crate) fn changing(&self) -> (BTreeSet<GlobalVertexId>, BTreeSet<Edge>) {
        let edges = self.changed.written_edges();
        let edges: BTreeSet<_> = edges.filter(|edge| self.is_linked(*edge).is_ok()).collect();
        let ends = edges.iter().flat_map(|edge| [edge.from(), edge.to()]);
        let mut vertices: BTreeSet<_> = self.changed.met().into_iter().chain(ends).collect();
        vertices.retain(|vertex| self.is_there(*vertex).is_ok());
        (vertices, edges)
    }

    /// What is left of the changes to whoever goes by `catalog` and sees what
    /// is `glimpsed`: what is not is not there. Whatever they add goes by the
    /// numbers by which it would here.
    pub(crate) fn seen_by(&self, catalog: &Catalog, glimpsed: &impl Glimpsed) -> Self {
        let is_seen = |owner: &Owner| match owner {
            Owner::Node(vertex) => glimpsed.labels(*vertex).is_some(),
            Owner::Edge(edge) => glimpsed.has(*edge),
        };
        let mut seen = Self {
            changed: self
                .changed
                .only(is_seen, |owner, record| glimpsed.record(owner, record)),
            numbers: self.numbers.clone(),
            mark: self.mark,
            ..Self::keeping(catalog)
        };
        let (vertices, edges) = self.changing();
        for vertex in vertices {
            if let Some(labels) = glimpsed.labels(vertex) {
                let _none = seen.labels.insert(vertex, labels);
                seen.know(self, Owner::Node(vertex), glimpsed);
            }
        }
        for edge in edges.into_iter().filter(|edge| glimpsed.has(*edge)) {
            seen.know(self, Owner::Edge(edge), glimpsed);
        }
        seen
    }

    /// Knows what is seen of what `whole` knows that `owner` has.
    fn know(&mut self, whole: &Self, owner: Owner, glimpsed: &impl Glimpsed) {
        if let Some(record) = whole.record(owner) {
            self.properties.write(owner, glimpsed.record(owner, record));
        }
    }
}

/// About how many bytes it takes to know what one vertex or edge was, or is,
/// if that keeps `record`.
fn of_one(record: &Record) -> usize {
    let bytes = record.as_bytes().len();
    bytes.saturating_add(held::EACH)
}

/// One way to take an edge.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Way {
    Out,
    In,
    /// In, but for a loop: it is taken the other way already.
    Back,
}

impl Way {
    /// It, as the graph says it.
    pub(super) const fn direction(self) -> Direction {
        match self {
            Self::Out => Direction::Outgoing,
            Self::In | Self::Back => Direction::Incoming,
        }
    }

    /// Whether it takes `edge` from `vertex`, or the other way does that it
    /// goes with.
    fn takes(self, edge: Edge, vertex: GlobalVertexId) -> bool {
        match self {
            Self::Out => edge.from() == vertex,
            Self::In | Self::Back => edge.to() == vertex,
        }
    }

    /// The edge it takes from `vertex` to `other`, of `label`.
    fn edge(self, vertex: GlobalVertexId, label: EdgeLabel, other: GlobalVertexId) -> Option<Ends> {
        match self {
            Self::Out => Some(Ends::new(vertex, label, other)),
            Self::In => Some(Ends::new(other, label, vertex)),
            Self::Back => (other != vertex).then(|| Ends::new(other, label, vertex)),
        }
    }
}

/// The ways that a hop `along` takes edges.
pub(super) const fn ways(along: Along) -> &'static [Way] {
    match along {
        Along::Out => &[Way::Out],
        Along::In => &[Way::In],
        Along::Either => &[Way::Out, Way::Back],
        Along::Neither => &[],
    }
}

/// The edges a hop takes from each vertex.
pub(super) type Edges = BTreeMap<GlobalVertexId, Vec<Edge>>;

/// Whether a hop takes `edge` from `vertex` in one of `ways`, if it takes
/// those `taken`.
fn is_taken(edge: Edge, vertex: GlobalVertexId, ways: &[Way], taken: &Taken) -> bool {
    let fits = match taken {
        Taken::Of(label) => edge.label() == *label,
        Taken::Fitting(labels) => labels.fit_edge(edge.label()),
        Taken::None => false,
    };
    fits && ways.iter().any(|way| way.takes(edge, vertex))
}

/// Edges, each with the vertex that a hop takes it from.
type Hops = Vec<(GlobalVertexId, Edge)>;

/// A vertex, and the edges of one number that a hop takes from it one way.
type Side = (GlobalVertexId, Way, EdgeLabel);

/// What to read for the edges that lead from `side`, or to it.
const fn neighbors((vertex, way, label): &Side) -> Neighbors {
    Neighbors::new(*vertex, *label, way.direction())
}

/// The edges of one `number` at each of `vertices` in `ways`: one way after the
/// other, as a graph reads many vertices one way faster together.
fn sides(vertices: &[GlobalVertexId], ways: &[Way], number: EdgeLabel) -> Vec<Side> {
    let sides = ways
        .iter()
        .flat_map(|way| vertices.iter().map(move |vertex| (*vertex, *way, number)));
    sides.collect()
}

/// The numbers of the edges of `label` that carry something.
pub(super) fn carrying(label: EdgeLabel) -> impl Iterator<Item = EdgeLabel> {
    let forms = [Form::Numbered, Form::Packed].into_iter();
    forms.filter_map(move |form| form.label(label))
}

/// The edges of `graph` that a hop takes from each of `vertices` in `ways`,
/// of those `taken`.
async fn read<G: Graph>(
    graph: &G,
    vertices: &[GlobalVertexId],
    ways: &[Way],
    taken: &Taken,
) -> Result<Edges, Broken<G::Error>> {
    let (bare, with) = match taken {
        Taken::None => (Hops::new(), Hops::new()),
        Taken::Of(label) => {
            let all = |number| sides(vertices, ways, number);
            let with = carrying(*label).flat_map(all).collect();
            try_join(bare(graph, all(*label)), numbered(graph, with)).await?
        }
        Taken::Fitting(_) => {
            let (with, bare): (Hops, Hops) = incident(graph, vertices)
                .await?
                .into_iter()
                .filter(|(vertex, edge)| is_taken(*edge, *vertex, ways, taken))
                .partition(|(_, edge)| edge.told().is_some());
            // The numbers of these are still to be read.
            let sides = with.iter().flat_map(|(vertex, edge)| {
                let by = ways.iter().filter(|way| way.takes(*edge, *vertex));
                by.map(|way| (*vertex, *way, edge.ends().label()))
            });
            let sides: BTreeSet<Side> = sides.collect();
            (bare, numbered(graph, sides.into_iter().collect()).await?)
        }
    };
    let mut edges = told_apart(&bare);
    for (vertex, edge) in with {
        edges.entry(vertex).or_default().push(edge);
    }
    Ok(edges)
}

/// All the edges of each of `vertices` in `graph`: each the first of those
/// alike, whatever it carries.
async fn incident<G: Graph>(
    graph: &G,
    vertices: &[GlobalVertexId],
) -> Result<Hops, Broken<G::Error>> {
    let asks: Vec<_> = vertices
        .iter()
        .map(|vertex| Incident::new(*vertex, u32::MAX))
        .collect();
    let found = graph.read(&asks).await.map_err(Broken::Unread)?;
    let mut edges = Hops::new();
    for (vertex, all) in vertices.iter().zip(found) {
        let all = all?.into_iter();
        edges.extend(all.map(|ends| (*vertex, Edge::new(ends, 0))));
    }
    Ok(edges)
}

/// The edges of `graph` at `sides`, whose numbers are of edges that carry
/// nothing: each the first of those alike.
async fn bare<G: Graph>(graph: &G, sides: Vec<Side>) -> Result<Hops, Broken<G::Error>> {
    let asks: Vec<_> = sides.iter().map(neighbors).collect();
    let found = graph.read(&asks).await.map_err(Broken::Unread)?;
    let mut edges = Hops::new();
    for ((vertex, way, label), others) in sides.into_iter().zip(found) {
        let ends = others?.into_iter();
        let ends = ends.filter_map(|other| way.edge(vertex, label, other));
        edges.extend(ends.map(|ends| (vertex, Edge::new(ends, 0))));
    }
    Ok(edges)
}

/// The edges of `graph` at `sides`, whose numbers are of edges with
/// properties.
async fn numbered<G: Graph>(graph: &G, sides: Vec<Side>) -> Result<Hops, Broken<G::Error>> {
    let asks: Vec<_> = sides
        .iter()
        .map(|side| EdgesDirected::new(neighbors(side)))
        .collect();
    let found = graph.read(&asks).await.map_err(Broken::Unread)?;
    let mut edges = Hops::new();
    for ((vertex, way, label), others) in sides.into_iter().zip(found) {
        for (other, carried) in others? {
            let number = carried.and_then(|value| number(label, &value));
            let number = number.ok_or(Broken::Unnumbered)?;
            let ends = way.edge(vertex, label, other);
            edges.extend(ends.map(|ends| (vertex, Edge::new(ends, number))));
        }
    }
    Ok(edges)
}

/// The number that an edge under `label`, one of those with properties, carries
/// as `value`.
pub(crate) fn number(label: EdgeLabel, value: &EdgeValue) -> Option<u64> {
    match Form::of(label)? {
        Form::Bare => None,
        Form::Numbered => value.read(),
        Form::Packed => Bond::carried(value),
    }
}

/// The edges of `graph` between each two that `all` say, by their label, as
/// what they have for properties. None leave a vertex that is not there,
/// which only an id may have named.
async fn between<G: Graph>(
    graph: &G,
    all: impl Iterator<Item = Ends>,
) -> Result<BTreeMap<Ends, Vec<Edge>>, Broken<G::Error>> {
    let asked = all.flat_map(|ends| {
        let given = Form::ALL.map(|form| form.label(ends.label()));
        let of_program = Form::of(ends.label()).is_none().then_some(ends.label());
        let labels = given.into_iter().chain([of_program]).flatten();
        labels.map(move |label| (ends, Ends::new(ends.from(), label, ends.to())))
    });
    let asked: Vec<_> = asked.collect();
    let asks: Vec<_> = asked
        .iter()
        .map(|(_, held)| EdgesBetween::new(*held))
        .collect();
    let found = graph.read(&asks).await.map_err(Broken::Unread)?;
    let mut edges: BTreeMap<_, Vec<_>> = BTreeMap::new();
    for ((ends, held), carried) in asked.into_iter().zip(found) {
        let carried = match carried {
            Err(refusal) if refusal.is_no_vertex() => Vec::new(),
            carried => carried?,
        };
        // Those without properties are told apart by their place, and so are
        // those of a program, whatever they carry.
        let number_of = |(nth, value): (u64, Option<EdgeValue>)| match value {
            Some(value) if Form::of(held.label()).is_some() => number(held.label(), &value),
            _ => (held == ends).then_some(nth),
        };
        let numbers = (0..).zip(carried).map(number_of);
        let between = numbers.map(|number| Some(Edge::new(held, number?)));
        let between: Option<Vec<_>> = between.collect();
        let between = between.ok_or(Broken::Unnumbered)?;
        edges.entry(ends).or_default().extend(between);
    }
    Ok(edges)
}

/// `found` by the vertex that each was taken from, and those alike told
/// apart by their place among them. Those alike of one vertex come from one
/// side of it, so one right after another of the same vertex.
fn told_apart(found: &Hops) -> Edges {
    let mut edges = Edges::new();
    let mut sorted = Vec::new();
    for side in found.chunk_by(|(one, _), (other, _)| one == other) {
        let Some((vertex, _)) = side.first() else {
            continue;
        };
        let firsts = side.iter().map(|(_, first)| *first);
        let all: &mut Vec<_> = edges.entry(*vertex).or_default();
        // Few vertices have any alike, and to sort is less than to count.
        sorted.clear();
        sorted.extend(firsts.clone());
        sorted.sort_unstable();
        sorted.dedup();
        if sorted.len() == side.len() {
            all.extend(firsts);
        } else {
            all.extend(numbered_alike(firsts));
        }
    }
    edges
}

/// `edges`, each the first of those alike, by their place among those.
fn numbered_alike(edges: impl Iterator<Item = Edge>) -> impl Iterator<Item = Edge> {
    let mut alike = BTreeMap::new();
    edges.map(move |first| {
        let nth = alike.entry(first).or_insert(0_u64);
        let edge = Edge::new(first.ends(), *nth);
        *nth = nth.saturating_add(1);
        edge
    })
}

/// What is known of the graph, and who says what indexes have of it that is
/// computed.
struct Reckoned<'f> {
    facts: &'f Facts,
    reckons: &'f dyn Reckons<Error = Fault>,
}

impl Reckoned<'_> {
    /// What `seen` has that only one may.
    fn all(&self, seen: Seen<'_>) -> Result<Vec<Place>, Fault> {
        let indexes = &self.facts.indexes;
        let all = indexes.upkeep_but(&BTreeSet::new(), [None, Some(seen)], self.reckons)?;
        let all = all.gained.into_iter();
        Ok(all
            .filter(|place| place.sharing() == Sharing::One)
            .collect())
    }
}

impl Holding for Reckoned<'_> {
    fn turned(&self, owner: Owner) -> Result<Option<claims::Turned>, Fault> {
        let Some((before, after)) = self.facts.shift(owner) else {
            return Ok(None);
        };
        let (indexes, fresh) = (&self.facts.indexes, &self.facts.fresh);
        let was = indexes.upkeep_but(fresh, [before, None], self.reckons)?;
        let lost = was.lost.into_iter().collect();
        let has = self.all(after)?;
        Ok(Some(claims::Turned { lost, has }))
    }

    fn has(&self, owner: Owner, place: &Place) -> Result<bool, Fault> {
        let there = match owner {
            Owner::Node(vertex) => self.facts.is_there(vertex),
            Owner::Edge(edge) => self.facts.is_linked(edge),
        };
        if there.is_err() {
            return Ok(false);
        }
        // All is known of what something was written of.
        let Some(now) = self.facts.last(owner) else {
            return Ok(true);
        };
        Ok(self.all(now)?.contains(place))
    }

    fn is_new(&self, place: &Place) -> bool {
        self.facts.fresh.contains(&place.index())
    }

    fn told(&self, place: &Place, kept: &[u8]) -> Option<Owner> {
        let index = self.facts.indexes.get(place.index())?;
        Some(match Holder::of(index.carriers(), kept)? {
            Holder::Vertex(vertex) => Owner::Node(vertex),
            Holder::Edge(edge) => Owner::Edge(Edge::new(edge.ends, edge.number)),
        })
    }
}

#[cfg(test)]
mod tests {
    use lara_graph::{EdgeLabel, NodeId, NodeLabel};
    use leaph_gql::Value;
    use oleaph_data::{PropertyId, Record};
    use oleaph_graph::{Ends, GlobalVertexId, Vgp};

    use super::{Edge, Edges, Facts, Fault, Glimpsed, Owner, Want, told_apart};
    use oleaph_shares::Room;

    use crate::catalog::Catalog;
    use crate::catalog::index::part::Reckons;
    use crate::catalog::index::{Indexes, Purpose, Sharing};
    use crate::catalog::name::Name;
    use crate::catalog::numbers::Form;
    use crate::catalog::source::Clause;
    use crate::catalog::table::Rows;
    use crate::catalog::table::alteration::tests::done;
    use crate::plan::Taken;
    use crate::plan::expr::Labels;

    #[test]
    fn edges_alike_are_told_apart_by_their_place_and_stay_in_order() {
        let vertex = |number| GlobalVertexId::new(Vgp::new(3), NodeId::new(number));
        let label = EdgeLabel::new(0x8000);
        let edge = |from, to, nth| Edge::new(Ends::new(vertex(from), label, vertex(to)), nth);
        let found = [(1, 9), (1, 8), (1, 9), (1, 9), (2, 9), (2, 7)];
        let found = found.map(|(from, to)| (vertex(from), edge(from, to, 0)));
        let alike = vec![edge(1, 9, 0), edge(1, 8, 0), edge(1, 9, 1), edge(1, 9, 2)];
        let others = vec![edge(2, 9, 0), edge(2, 7, 0)];
        let wanted = Edges::from([(vertex(1), alike), (vertex(2), others)]);
        assert_eq!(told_apart(&found.to_vec()), wanted);
    }

    #[test]
    fn only_edges_of_an_index_are_to_be_known_and_only_once() {
        let vertex = |number| GlobalVertexId::new(Vgp::new(3), NodeId::new(number));
        let [known, other] = [0x8000, 0x8004].map(EdgeLabel::new);
        let edge = |label, number| {
            let with = Form::Numbered.label(label).unwrap();
            Edge::new(Ends::new(vertex(1), with, vertex(2)), number)
        };
        let of = (known.into(), PropertyId::new(1));
        let name = Name::new("i").unwrap();
        let (indexes, _) = Indexes::default()
            .with((&name, Purpose::Asked), of, Sharing::Many)
            .unwrap();
        let mut facts = Facts {
            indexes,
            ..Facts::default()
        };
        facts.rewrite(Owner::Edge(edge(known, 1)), Record::default());
        let edges = [edge(known, 1), edge(known, 2), edge(other, 3)];
        let unknown = Want::Record(Owner::Edge(edge(known, 2)));
        assert_eq!(facts.unindexed(edges.map(Owner::Edge)), [unknown].into());
    }

    #[test]
    fn what_names_a_row_that_is_gone_is_looked_for_if_anything_may_name_it() {
        let vertex = |number| GlobalVertexId::new(Vgp::new(3), NodeId::new(number));
        let [emptied, other] = [5, 6].map(NodeLabel::new);
        let had = |labels: &[NodeLabel]| Some((labels.to_vec(), Record::default()));
        let mut facts = Facts {
            began: [
                (vertex(1), had(&[emptied])),
                (vertex(2), had(&[emptied, other])),
                (vertex(3), had(&[other])),
            ]
            .into(),
            ..Facts::default()
        };
        facts.unlearn_turned(|label| *label == emptied);
        let left = facts.turned().into_iter().map(|turned| turned.was);
        let left: Vec<_> = left.collect();
        assert_eq!(left, [had(&[emptied, other]), had(&[other])]);
    }

    /// Nothing here is computed.
    struct Nothing;

    impl Reckons for Nothing {
        type Error = Fault;

        fn value(&self, _clause: &Clause, _record: &Record) -> Result<Value, Fault> {
            Ok(Value::Null)
        }
    }

    #[test]
    fn the_graph_is_asked_nothing_of_an_index_that_is_new() {
        let vertex = |number| GlobalVertexId::new(Vgp::new(3), NodeId::new(number));
        let known = EdgeLabel::new(0x8000);
        let since = PropertyId::new(1);
        let name = Name::new("i").unwrap();
        let (indexes, id) = Indexes::default()
            .with((&name, Purpose::Asked), (known.into(), since), Sharing::One)
            .unwrap();
        let seven = Value::Int32(7).to_binary_bytes().unwrap();
        let has = Record::of([(since, seven)]).unwrap();
        let written = || {
            let mut facts = Facts {
                indexes: indexes.clone(),
                ..Facts::default()
            };
            let edge = facts.add_edge(Ends::new(vertex(1), known, vertex(2)), has.clone(), None);
            assert_eq!(facts.added(), [edge].into());
            (facts, edge)
        };
        let (mut held, _) = written();
        assert_eq!(held.claim(&Nothing).unwrap().keys().len(), 1);
        let (mut new, edge) = written();
        new.fill(id, [Owner::Edge(edge)]);
        assert_eq!(new.claim(&Nothing).unwrap().keys().len(), 0);
    }

    /// Sees nothing.
    struct Blind;

    impl Glimpsed for Blind {
        fn labels(&self, _vertex: GlobalVertexId) -> Option<Vec<NodeLabel>> {
            None
        }

        fn has(&self, _edge: Edge) -> bool {
            false
        }

        fn record(&self, _owner: Owner, _record: &Record) -> Record {
            Record::default()
        }
    }

    #[test]
    fn who_sees_little_of_the_changes_hears_what_the_graph_said_of_its_indexes() {
        let catalog = Catalog::default();
        let mut facts = Facts::keeping(&catalog);
        assert_eq!(facts.seen_by(&catalog, &Blind).mark(), None);
        let mark = Some(catalog.mark().next());
        facts.meet(mark);
        assert_eq!(facts.seen_by(&catalog, &Blind).mark(), mark);
    }

    #[test]
    fn what_was_there_before_a_column_leaves_the_record() {
        let person = "CREATE TABLE person (age INTEGER)";
        let (older, _) = done(&Catalog::default(), person);
        let pet = "CREATE TABLE pet (age INTEGER STORAGE INLINE)";
        let (newer, _) = done(&older, pet);
        let age = older.property(&Name::new("age").unwrap()).unwrap();
        let seven = Value::Int32(7).to_binary_bytes().unwrap();
        let had = Record::of([(age, seven)]).unwrap();
        let vertex = GlobalVertexId::new(Vgp::new(3), NodeId::new(1));
        let node = Owner::Node(vertex);

        let mut facts = Facts::laid(older.layouts());
        facts.properties.write(node, had.clone());
        facts.rewrite(node, Record::default());
        facts.go_by(&newer);
        // The graph has it in the record, whatever was written since.
        let empty = Record::default();
        for (after, cells) in [(&empty, 0), (&had, 1)] {
            let laying = facts.properties.relaying(vertex, &had, after);
            assert_eq!(laying.record(), Some(&empty));
            assert_eq!(laying.changes(vertex).count(), cells);
        }
    }

    #[test]
    fn edges_may_go_by_another_number_where_some_have_columns_with_them() {
        let person = "CREATE TABLE person (no INTEGER PRIMARY KEY)";
        let (people, _) = done(&Catalog::default(), person);
        let edges = "CREATE EDGE TABLE met (FROM person TO person, at INTEGER STORAGE INLINE)";
        let (catalog, rows) = done(&people, edges);
        let Rows::Edges(met) = rows else {
            panic!("{rows:?} are no edges");
        };
        let taken = [
            Taken::Of(met),
            Taken::Of(EdgeLabel::new(met.id() + 4)),
            Taken::Fitting(Labels::Any),
            Taken::None,
        ];
        let may = |facts: &Facts| taken.each_ref().map(|taken| facts.may_go_by_another(taken));
        let facts = Facts::laid(catalog.layouts());
        assert_eq!(may(&facts), [true, false, true, false]);
        assert_eq!(may(&facts.apart()), may(&facts));
        let facts = facts.in_room(&Room::for_most(1 << 20));
        assert!(facts.apart().take(1 << 21).is_err(), "they share the room");
        assert_eq!(may(&Facts::laid(people.layouts())), [false; 4]);
    }
}
