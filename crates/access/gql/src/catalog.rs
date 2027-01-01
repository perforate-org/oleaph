//! The names of a graph's labels and properties.

pub(crate) mod columns;
pub(crate) mod index;
pub(crate) mod layout;
pub(crate) mod mark;
pub(crate) mod name;
pub(crate) mod numbers;
pub(crate) mod permit;
pub(crate) mod source;
pub(crate) mod spelled;
pub(crate) mod system;
pub(crate) mod table;

use std::collections::BTreeSet;
use std::sync::Arc;

use lara_graph::{EdgeLabel, NodeLabel};
use oleaph_codec::{DecodeError, Reader};
use oleaph_data::{Likeness, PropertyId, Reading, Record, Shape};
use oleaph_graph::{AnyProperty, EdgeValue, PropertyValue, Vgp};

use self::columns::Cell;
use self::index::by::By;
use self::index::entry::{Place, Seen, Stretch};
use self::index::fence::Fences;
use self::index::part::{Extent, Reckons};
use self::index::readable::Readable;
use self::index::{
    Building, Carriers, Finds, Index, IndexId, Indexes, Nearing, Phase, Purpose, Sharing, Unindexed,
};
use self::layout::{Bond, Layouts};
use self::mark::Mark;
use self::name::{BadName, Name, PUBLIC, Path, Schemas};
use self::numbers::{Form, Kind, Numbers, as_named, is_given};
pub use self::numbers::{Named, Unnamed};
use self::permit::Allowed;
use self::permit::visible::Visible;
use self::permit::writable::{Heard, Writable};
use self::source::Clause;
use self::table::alteration::Alteration;
use self::table::comment::{Comments, Subject};
use self::table::condition::{Binds, Condition};
use self::table::domain::{Domain, Domains};
use self::table::kind::Enumerated;
use self::table::preset::{Filling, Occasion};
use self::table::reference::key::Key;
use self::table::reference::{Reference, left_by, serving};
use self::table::rows::{Discarded, Owner};
use self::table::sequence::{Separate, Sequence, Unsequenced};
use self::table::view::{Instead, Virtual, Virtuals};
use self::table::{Column, More, Openness, Rows, Step, Storage, Table, Tables, Teller, Undeclared};

/// Which number each name of a space's graph goes by: its node labels,
/// its edge labels and its properties, each kind apart.
///
/// A graph keeps numbers alone. A name is given one when it is first
/// written ([`Catalog::learn`]), from 32,768 on, and goes by it for good,
/// so what a reader finds in an older catalog still holds, and all that it
/// can lack are names given since. A program that numbers its labels
/// itself, below that, can say what a number is called
/// ([`Catalog::call`]): then a query and the program find the same edges.
///
/// A label of edges is given four numbers, of which it goes by the first. By
/// the others go its edges that have properties ([`Linked`](crate::Linked)):
/// the graph keeps edges apart by what they carry. A label whose edges ever
/// had columns with them (`STORAGE INLINE`) gives its number up when its table
/// goes, and the name is given another.
///
/// Two labels of a kind never differ in the case of their ASCII letters
/// alone, for SQL would not tell them apart.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Catalog {
    version: u64,
    // One that comes of another shares what is the same, so that it is told at once
    // that it is.
    node_labels: Arc<Numbers>,
    edge_labels: Arc<Numbers>,
    properties: Arc<Numbers>,
    indexes: Arc<Indexes>,
    tables: Arc<Tables>,
    layouts: Arc<Layouts>,
    comments: Arc<Comments>,
    views: Arc<Virtuals>,
    schemas: Arc<Schemas>,
}

impl Default for Catalog {
    /// The catalog of a graph in which nothing was named.
    fn default() -> Self {
        Self {
            version: 0,
            node_labels: Arc::new(Numbers::new(Kind::NodeLabel)),
            edge_labels: Arc::new(Numbers::new(Kind::EdgeLabel)),
            properties: Arc::new(Numbers::new(Kind::Property)),
            indexes: Arc::default(),
            tables: Arc::default(),
            layouts: Arc::default(),
            comments: Arc::default(),
            views: Arc::default(),
            schemas: Arc::default(),
        }
    }
}

impl Catalog {
    /// How many changes made it: of two catalogs of one space, the one
    /// with the higher version is newer.
    #[must_use]
    pub const fn version(&self) -> u64 {
        self.version
    }

    /// The label of nodes called `name`.
    #[must_use]
    pub fn node_label(&self, name: &Name) -> Option<NodeLabel> {
        self.node_labels.number(name).map(NodeLabel::new)
    }

    /// The label of edges called `name`.
    #[must_use]
    pub fn edge_label(&self, name: &Name) -> Option<EdgeLabel> {
        self.edge_labels.number(name).map(EdgeLabel::new)
    }

    /// The property called `name`.
    #[must_use]
    pub fn property(&self, name: &Name) -> Option<PropertyId> {
        self.properties.number(name).map(PropertyId::new)
    }

    /// Whether something goes by each name in what is `allowed`.
    #[must_use]
    pub fn knows(&self, allowed: &Allowed) -> bool {
        allowed.named().all(|named| match named {
            Named::NodeLabel(name) => self.node_label(&name).is_some(),
            Named::EdgeLabel(name) => self.edge_label(&name).is_some(),
            Named::Property(name) => self.property(&name).is_some(),
        })
    }

    /// What `label` is called.
    #[must_use]
    pub fn node_label_name(&self, label: NodeLabel) -> Option<&Name> {
        self.node_labels.name(label.id())
    }

    /// What `label` is called.
    #[must_use]
    pub fn edge_label_name(&self, label: EdgeLabel) -> Option<&Name> {
        self.edge_labels.name(label.id())
    }

    /// What `property` is called.
    #[must_use]
    pub fn property_name(&self, property: PropertyId) -> Option<&Name> {
        self.properties.name(property.get())
    }

    /// The labels of nodes with their names, in the order of their
    /// numbers.
    pub fn node_labels(&self) -> impl Iterator<Item = (NodeLabel, &Name)> {
        self.node_labels
            .iter()
            .map(|(number, name)| (NodeLabel::new(number), name))
    }

    /// The labels of edges with their names, in the order of their
    /// numbers.
    pub fn edge_labels(&self) -> impl Iterator<Item = (EdgeLabel, &Name)> {
        self.edge_labels
            .iter()
            .map(|(number, name)| (EdgeLabel::new(number), name))
    }

    /// The next catalog, in which each of `names` has a number; this one
    /// when all have one.
    ///
    /// # Errors
    ///
    /// [`Unnamed::Taken`] when a label differs from another in case alone,
    /// and [`Unnamed::Full`] when no number is left.
    pub fn learn<'n>(&self, names: impl IntoIterator<Item = &'n Named>) -> Result<Self, Unnamed> {
        self.changed(|next| {
            names.into_iter().try_fold(false, |changed, named| {
                let (numbers, name) = next.of(named);
                Ok(numbers.learn(name)? || changed)
            })
        })
    }

    /// The next catalog, in which `number`, one that a program chose, is
    /// called what `named` says; this one when it is already.
    ///
    /// # Errors
    ///
    /// [`Unnamed::Taken`] when the number or the name is, and
    /// [`Unnamed::Reserved`] for a number from 32,768 on.
    pub fn call(&self, number: u16, named: &Named) -> Result<Self, Unnamed> {
        self.changed(|next| {
            let (numbers, name) = next.of(named);
            numbers.call(number, name)
        })
    }

    /// The indexes of the graph.
    #[must_use]
    pub fn indexes(&self) -> &Indexes {
        &self.indexes
    }

    /// Each of them, those that nobody asked for too.
    pub(crate) fn every_index(&self) -> impl Iterator<Item = &Index> {
        self.indexes.iter().map(|(_, index)| index)
    }

    /// The one of this `id`, if there is one.
    pub(crate) fn index_of(&self, id: IndexId) -> Option<&Index> {
        self.indexes.get(id)
    }

    /// The one of which `stretch` is, if there is one, and its number.
    pub(crate) fn index_at(&self, stretch: &Stretch) -> Option<(IndexId, &Index)> {
        self.indexes.of(stretch)
    }

    /// Each clause that something goes by, with the rows that it is of, and what
    /// goes by it.
    fn clauses(&self) -> impl Iterator<Item = (Rows, Name, &Clause)> {
        let of_tables = self.each_table().flat_map(|(rows, table)| {
            let conditions = table.conditions().iter();
            let conditions = conditions.map(|one| (one.name().clone(), one.says()));
            let columns = table.columns().iter().filter_map(|column| {
                Some((self.property_called(column.property()), column.computed()?))
            });
            let all = conditions.chain(columns);
            all.map(move |(name, clause)| (rows, name, clause))
        });
        let of_indexes = self.indexes.iter().flat_map(|(_, index)| {
            let rows = Rows::under(index.carriers());
            let clauses = index.clauses();
            clauses.map(move |clause| (rows, index.name().clone(), clause))
        });
        of_tables.chain(of_indexes)
    }

    /// Each index of the graph that someone asked for, once for each name that
    /// it has, with the number that tells that one from all others.
    pub fn each_index(&self) -> impl Iterator<Item = (IndexId, Index)> {
        self.indexes.each()
    }

    /// The index called `name`.
    #[must_use]
    pub fn index_named(&self, name: &Name) -> Option<(IndexId, &Index)> {
        self.indexes.named(name)
    }

    /// The number that tells the index `name` from all others, as
    /// [`Self::each_index`] has it.
    #[must_use]
    pub fn index_told(&self, name: &Name) -> Option<IndexId> {
        self.indexes.told(name)
    }

    /// Where the entries come of something new that is `seen`, by what `reckons`
    /// says that is computed for them.
    ///
    /// # Errors
    ///
    /// As [`Indexes::upkeep`] says.
    pub(crate) fn entered<R: Reckons>(
        &self,
        seen: Seen<'_>,
        reckons: &R,
    ) -> Result<Vec<Place>, R::Error> {
        Ok(self.indexes.upkeep([None, Some(seen)], reckons)?.gained)
    }

    /// Where the entries of index `id` lie, each stretch with a partition whose
    /// shard holds what it begins with; nowhere when there is no such index.
    #[must_use]
    pub fn stretches(&self, id: IndexId, partitions: &[Vgp]) -> Vec<(Vgp, Stretch)> {
        let index = self.indexes.get(id);
        index.map_or_else(Vec::new, |index| index.stretches(id, partitions))
    }

    /// The indexes that tell which of `carriers` have which values, if queries
    /// read them.
    pub(crate) fn readable(&self, carriers: impl Into<Carriers>) -> impl Iterator<Item = Readable> {
        self.indexes.readable(carriers.into())
    }

    /// The indexes that tell what is in the arrays and documents of `carriers`, if
    /// queries read them.
    pub(crate) fn opened(&self, carriers: Carriers) -> impl Iterator<Item = Readable> {
        self.indexes.opened(carriers)
    }

    /// The index of how near to another the vector is that the vertices with `label` have as
    /// `property`, where `likeness` says what is near, and of which vectors it is.
    pub(crate) fn nearing(
        &self,
        label: NodeLabel,
        property: PropertyId,
        likeness: Likeness,
    ) -> Option<(Nearing, Shape)> {
        self.indexes.iter().find_map(|(id, index)| {
            let nearing = index.nearing(id)?;
            let Reading::Vector(shape) = nearing.reading else {
                return None;
            };
            let is_it = nearing.label == label
                && index.text() == Some(property)
                && shape.likeness() == likeness;
            is_it.then_some((nearing, shape))
        })
    }

    /// Its mark, if `before` had another: a space keeps that of its newest
    /// catalog apart as well.
    #[must_use]
    pub fn marked_after(&self, before: &Self) -> Option<Mark> {
        Some(self.mark()).filter(|mark| *mark != before.mark())
    }

    /// The indexes of the words that vertices have under `property`, each with the
    /// label of those that it is of, if queries read them.
    pub(crate) fn worded(
        &self,
        property: PropertyId,
    ) -> impl Iterator<Item = (NodeLabel, IndexId)> {
        self.indexes.worded(property)
    }

    /// The mark of a partition whose vertices are changed by this catalog.
    #[must_use]
    pub fn mark(&self) -> Mark {
        self.indexes.mark()
    }

    /// The number of the index called `name`, if it `finds` things so, or
    /// however without that.
    #[must_use]
    pub fn index_called(&self, name: &Name, finds: Option<Finds>) -> Option<IndexId> {
        let (id, index) = self.indexes.named(name)?;
        let is_so = finds.is_none_or(|finds| index.finds().is_called_as(finds));
        is_so.then_some(id)
    }

    /// Index `id` as it is being built; `None` when it is whole.
    ///
    /// # Errors
    ///
    /// [`Unindexed::Missing`], and [`Unindexed::Untimely`] when it goes.
    pub fn building(&self, id: IndexId) -> Result<Option<Building<'_>>, Unindexed> {
        self.indexes.building(id)
    }

    /// The next catalog, with an index `name` of what carries a label, `of`, by
    /// some properties, which is to be built, and its number: this one, when it
    /// has that index and someone left it half built.
    ///
    /// # Errors
    ///
    /// [`Unindexed::Foreign`] for a label that a program numbered,
    /// [`Unindexed::Named`], [`Unindexed::Wordless`] and [`Unindexed::Full`].
    pub fn index(
        &self,
        name: &Name,
        (of, extent): (impl Into<Carriers>, impl Into<Extent>),
        finds: impl Into<Finds>,
    ) -> Result<(Self, IndexId), Unindexed> {
        let of = of.into();
        if !is_given(of.number()) {
            return Err(Unindexed::Foreign(of.number()));
        }
        let named = (name, Purpose::Asked);
        let (indexes, id) = self.indexes.with(named, (of, extent), finds)?;
        Ok((self.indexed(indexes), id))
    }

    /// The next catalog, in which index `id` has come to `phase`: this one,
    /// when it had, also when it is further on its way out.
    ///
    /// # Errors
    ///
    /// [`Unindexed::Missing`], and [`Unindexed::Untimely`] when that is not
    /// the next of its phases.
    pub fn advance(&self, id: IndexId, phase: Phase) -> Result<Self, Unindexed> {
        let at = self.indexes.get(id).map(Index::phase);
        let is_out = phase >= Phase::Leaving && at >= Some(phase);
        if is_out || at == Some(phase) {
            return Ok(self.clone());
        }
        let indexes = self.indexes.advanced(id, phase)?;
        Ok(self.indexed(serving(&indexes, &self.tables)))
    }

    /// The next catalog, in which index `id` is on its way out and what it was
    /// called is free again: nobody asks for it by that any more.
    ///
    /// # Errors
    ///
    /// [`Unindexed::Missing`].
    pub fn unname(&self, id: IndexId) -> Result<Self, Unindexed> {
        let leaving = self.advance(id, Phase::Leaving)?;
        let index = leaving.indexes.get(id).ok_or(Unindexed::Missing(id))?;
        let given = leaving.indexes.given(id, index.name(), Purpose::Referring);
        Ok(leaving.indexed(given))
    }

    /// The next catalog, without index `id`, which is gone.
    ///
    /// # Errors
    ///
    /// [`Unindexed::Missing`], and [`Unindexed::Untimely`] when it is not
    /// gone.
    pub fn forget(&self, id: IndexId) -> Result<Self, Unindexed> {
        Ok(self.indexed(self.indexes.without(id)?))
    }

    /// The properties that an edge carries as `value`, `label` being what the
    /// graph has it under; `None` where that says which it is, or nothing.
    #[must_use]
    pub fn carried(&self, label: EdgeLabel, value: &EdgeValue) -> Option<Record> {
        let is_packed = Form::of(label) == Some(Form::Packed);
        let layout = self.layouts.get(as_named(label)).filter(|_| is_packed)?;
        layout.unpack(Bond::carried(value)?)
    }

    /// All the properties of a vertex that has `record` beside it and `values` in
    /// the graph; `None` where one of these is of a column that was declared
    /// after this.
    #[must_use]
    pub fn whole(
        &self,
        record: Record,
        values: impl IntoIterator<Item = (AnyProperty, PropertyValue)>,
    ) -> Option<Record> {
        let cells = values.into_iter();
        let cells: Vec<_> = cells.map(|(of, value)| Cell::new(of, value)).collect();
        self.layouts.whole(record, &cells)
    }

    /// How edges and vertices have properties with them.
    pub(crate) fn layouts(&self) -> Layouts {
        self.layouts.marked(self.mark())
    }

    /// What is declared of the graph.
    pub(crate) fn tables(&self) -> &Tables {
        &self.tables
    }

    /// All the tables, those on their way in or out too.
    pub(crate) fn each_table(&self) -> impl Iterator<Item = (Rows, &Table)> {
        self.tables.iter()
    }

    /// The tables that there are, but for those on their way in or out.
    pub fn standing(&self) -> impl Iterator<Item = (Rows, &Table)> {
        self.tables.standing()
    }

    /// The sequence that is told from all others by `name`, as
    /// [`Sequence::name`] has it.
    #[must_use]
    pub fn sequence_told(&self, name: &[u8]) -> Option<Sequence> {
        let mut all = self.tables.each_sequence();
        all.find(|sequence| sequence.name() == name)
    }

    /// The sequences that it has and `other` has not.
    pub fn sequences_without<'c>(&'c self, other: &'c Self) -> impl Iterator<Item = Sequence> + 'c {
        let all = self.tables.each_sequence();
        all.filter(|sequence| other.sequence_told(&sequence.name()).is_none())
    }

    /// The sequences that are there by themselves, with their names.
    pub fn separate(&self) -> impl Iterator<Item = (&Name, &Separate)> {
        self.tables.separate()
    }

    /// The sequences with which columns number their rows by themselves, with
    /// what they are called.
    fn owned(&self) -> impl Iterator<Item = (&Name, Sequence)> {
        self.tables.iter().flat_map(|(rows, table)| {
            let columns = table.columns().iter();
            columns.filter_map(move |column| column.sequence_name().zip(column.sequence(rows)))
        })
    }

    /// Whether a column of the table of `rows` has the next number of the sequence
    /// called `name` as default, which is not its own.
    pub(crate) fn is_counting(&self, rows: Rows, name: &Name) -> bool {
        let next = self.sequence(name.as_str()).map(Filling::Next);
        let mut columns = self.table(rows).map(Table::columns).into_iter().flatten();
        next.is_some() && columns.any(|column| column.filling() == next)
    }

    /// The error of whoever is to call something `name` that something else which
    /// SQL reads as a table is called, but for one of `own`.
    pub(crate) fn taken(&self, name: &Name, own: &[Subject]) -> Option<Undeclared> {
        let is_other = |subject: Subject| !own.contains(&subject);
        let taken = |rows: &Rows| self.table(*rows).is_some() && is_other(Subject::Table(*rows));
        let mut labelled = self.labelled(name).into_iter().flatten();
        if let Some(rows) = labelled.find(taken) {
            return Some(Undeclared::Exists(self.called(rows)));
        }
        if let Some((view, _)) = self.views.get(name)
            && is_other(Subject::View(view.clone()))
        {
            return Some(Undeclared::ViewExists(view.clone()));
        }
        let sequence = self.sequence(name.as_str())?;
        let called = self.sequence_called(sequence)?;
        let is_other = is_other(Subject::Sequence(called.clone()));
        is_other.then(|| Undeclared::SequenceExists(called.clone()))
    }

    /// What `sequence` is called, if it is there.
    #[must_use]
    pub fn sequence_called(&self, sequence: Sequence) -> Option<&Name> {
        let mut separate = self.separate();
        let separate = separate.find(|(_, separate)| separate.sequence() == sequence);
        let separate = separate.map(|(name, _)| name);
        separate.or_else(|| {
            let mut owned = self.owned();
            let found = owned.find(|(_, other)| *other == sequence);
            found.map(|(name, _)| name)
        })
    }

    /// The sequence called `name`, whatever the case of its ASCII letters: no
    /// two have names that differ in nothing else.
    #[must_use]
    pub fn sequence(&self, name: &str) -> Option<Sequence> {
        let name = Name::new(name).ok()?;
        let separate = self.tables.separate_named(&name);
        let separate = separate.map(|(_, separate)| separate.sequence());
        let own = || self.owned().find(|(other, _)| other.is_same(&name));
        separate.or_else(|| own().map(|(_, sequence)| sequence))
    }

    /// The sequence that goes with the column for `property` of the table of
    /// `rows`: its own, or one that belongs to it.
    #[must_use]
    pub fn sequence_of(&self, rows: Rows, property: PropertyId) -> Option<Sequence> {
        self.tables.sequence_of(rows, property)
    }

    /// The sequence that `names` name, as `nextval` has them: its own name, or
    /// that of a table and of a column of it, both as SQL writes them. None for
    /// a column that nothing numbers.
    ///
    /// # Errors
    ///
    /// [`Unsequenced`], also when there is no such column.
    pub fn sequence_by<N: AsRef<str>>(&self, names: &[N]) -> Result<Option<Sequence>, Unsequenced> {
        let none = || {
            let names: Vec<_> = names.iter().map(AsRef::as_ref).collect();
            Unsequenced::new(names.join("."))
        };
        match names {
            [name] => {
                let found = self.schemas.spoken(name.as_ref());
                let found = found.and_then(|spoken| self.sequence(spoken.as_str()));
                found.map(Some).ok_or_else(none)
            }
            [table, column] => {
                let of = self.schemas.spoken(table.as_ref());
                let of = of.zip(Name::new(column.as_ref()).ok());
                let of = of.and_then(|(of, part)| self.column_called(&of, &part));
                let (rows, property) = of.ok_or_else(none)?;
                Ok(self.sequence_of(rows, property))
            }
            _ => Err(none()),
        }
    }

    /// Nothing, unless something else is called what the table of `rows` is, or
    /// what the sequence is with which one of `columns` numbers its rows by itself.
    fn is_uncalled<'c>(
        &self,
        rows: Rows,
        columns: impl IntoIterator<Item = &'c Column>,
    ) -> Result<(), Undeclared> {
        let columns = columns.into_iter();
        let mut sequences = columns.filter_map(|column| {
            let name = column.sequence_name()?;
            let there = self
                .table(rows)
                .and_then(|table| table.column(column.property()));
            // It is the same when somebody began to declare it and did not come to an end.
            let is_there = there.and_then(Column::sequence_name) == Some(name);
            let own = is_there.then(|| Subject::Sequence(name.clone()));
            self.taken(name, own.as_slice())
        });
        let own = || self.taken(&self.called(rows), &[Subject::Table(rows)]);
        sequences.next().or_else(own).map_or(Ok(()), Err)
    }

    /// The next catalog, with the sequence `separate`, called `name`.
    ///
    /// # Errors
    ///
    /// [`Undeclared::SequenceExists`], [`Undeclared::Exists`] and
    /// [`Undeclared::ViewExists`] when a table or a view is called so, and
    /// [`Undeclared::Unnumbered`] when it is to go with a column that is not there
    /// to stay.
    pub fn count(&self, name: &Name, separate: &Separate) -> Result<Self, Undeclared> {
        if self.sequence(name.as_str()).is_some() {
            return Err(Undeclared::SequenceExists(name.clone()));
        }
        if self.rows_called(name).is_some() {
            return Err(Undeclared::Exists(name.clone()));
        }
        if let Some((view, _)) = self.views.get(name) {
            return Err(Undeclared::ViewExists(view.clone()));
        }
        let next = self.version.saturating_add(1);
        let tables = self.tables.counting(name, separate, next);
        let tables = tables.owning(name, separate.owner())?;
        Ok(self.numbered(tables))
    }

    /// The next catalog, in which the sequence called `name`, which is there by
    /// itself, belongs to `owner` and goes with that: this one, when it does.
    ///
    /// # Errors
    ///
    /// [`Undeclared::NoSequence`], and [`Undeclared::Unnumbered`] when that
    /// column is not there to stay.
    pub fn own(&self, name: &Name, owner: Option<Owner>) -> Result<Self, Undeclared> {
        Ok(self.numbered(self.tables.owning(name, owner)?))
    }

    /// The next catalog, without the sequence called `name`, which is there by
    /// itself.
    ///
    /// # Errors
    ///
    /// [`Undeclared::NoSequence`], and [`Undeclared::Numbering`] when a column
    /// has its next number as default.
    pub fn uncount(&self, name: &Name) -> Result<Self, Undeclared> {
        Ok(self.numbered(self.tables.uncounting(name)?))
    }

    /// The next catalog, in which no column has the next number of the sequence
    /// called `name` as default: this one, when none has.
    #[must_use]
    pub fn unnumber(&self, name: &Name) -> Self {
        self.numbered(self.tables.unnumbered(name))
    }

    /// The next catalog, with `tables`, of whose rows nothing else is said:
    /// this one, when it has these. Whoever asks a sequence for a number hears
    /// there that it is gone, so that no partition is to be marked.
    fn numbered(&self, tables: Tables) -> Self {
        if tables == *self.tables {
            return self.clone();
        }
        Self {
            version: self.version.saturating_add(1),
            tables: Arc::new(tables),
            ..self.clone()
        }
        .remarked(|_| true)
    }

    /// The next catalog, in which `text` is said of `subject`, or nothing without
    /// one: this one, when it says so.
    ///
    /// # Errors
    ///
    /// [`Undeclared::Unsaid`] when `subject` is not there.
    pub fn remark(&self, subject: &Subject, text: Option<&str>) -> Result<Self, Undeclared> {
        if !self.is_there(subject) {
            return Err(Undeclared::Unsaid);
        }
        let comments = self.comments.with(subject, text);
        if comments == *self.comments {
            return Ok(self.clone());
        }
        Ok(Self {
            version: self.version.saturating_add(1),
            comments: Arc::new(comments),
            ..self.clone()
        })
    }

    /// What is said of what is declared, and of what.
    pub fn comments(&self) -> impl Iterator<Item = (&Subject, &str)> {
        self.comments.iter()
    }

    /// This one, with the schemas of `other`.
    pub(crate) fn with_schemas_of(&self, other: &Self) -> Self {
        Self {
            schemas: Arc::clone(&other.schemas),
            ..self.clone()
        }
    }

    /// The schemas that there are beside [`PUBLIC`], each with the version of the
    /// catalog that had it first.
    pub fn schemas(&self) -> impl Iterator<Item = (&Name, u64)> {
        self.schemas.iter()
    }

    /// The one of them that is called `name`, as it is written.
    pub(crate) fn schema(&self, name: &Name) -> Option<&Name> {
        self.schemas.called(name)
    }

    /// The schema that what is called `name` is in, unless that is [`PUBLIC`], and
    /// what it is called there.
    #[must_use]
    pub fn parts(&self, name: &Name) -> (Option<Name>, Name) {
        self.schemas.parts(name)
    }

    /// `own`, as the name of something in the schema that `other` is in.
    ///
    /// # Errors
    ///
    /// [`BadName`] when they are too long together.
    pub(crate) fn beside(&self, other: &Name, own: &str) -> Result<Name, BadName> {
        self.schemas.beside(other, own)
    }

    /// The schemas of `path` that are there.
    pub(crate) fn searched<'p>(&'p self, path: &'p Path) -> impl Iterator<Item = &'p Name> {
        path.found(&self.schemas)
    }

    /// All that has a name of its own and is in the schema called `schema`, as by
    /// its name: also where no schema is called so.
    pub(crate) fn within(&self, schema: &Name) -> impl Iterator<Item = (Subject, Name)> {
        let tables = self.each_table();
        let tables = tables.map(|(rows, _)| (Subject::Table(rows), self.called(rows)));
        let views = self.views.iter();
        let views = views.map(|(name, _)| (Subject::View(name.clone()), name.clone()));
        let sequences = self.separate().map(|(name, _)| name);
        let sequences = sequences.chain(self.owned().map(|(name, _)| name));
        let sequences = sequences.map(|name| (Subject::Sequence(name.clone()), name.clone()));
        let types = self.types();
        let types = types.map(|(name, _)| name);
        let types = types.chain(self.domains().iter().map(|(name, _)| name));
        let types = types.map(|name| (Subject::Type(name.clone()), name.clone()));
        let indexes = self.each_index();
        let indexes = indexes.map(|(id, index)| (Subject::Index(id), index.name().clone()));
        let all = tables.chain(views).chain(sequences).chain(types);
        all.chain(indexes)
            .filter(|(_, name)| schema.has_within(name))
    }

    /// Whether anything is called `name` that a statement may name with its schema.
    #[must_use]
    pub fn has_any(&self, name: &Name) -> bool {
        self.has_declared(name)
            || self.node_label(name).is_some()
            || self.edge_label(name).is_some()
    }

    /// Whether anything that was declared, and that is still there, is called `name`.
    #[must_use]
    pub fn has_declared(&self, name: &Name) -> bool {
        self.rows_called(name).is_some()
            || self.view(name).is_some()
            || self.sequence(name.as_str()).is_some()
            || self.has_type(name)
            || self.index_named(name).is_some()
    }

    /// The next catalog, with a schema called `name`.
    ///
    /// # Errors
    ///
    /// [`Undeclared::SchemaExists`], and [`Undeclared::Unhoused`] when something
    /// is called as if it were in it.
    pub fn house(&self, name: &Name) -> Result<Self, Undeclared> {
        let next = self.version.saturating_add(1);
        let schemas = self.schemas.with(name, next);
        let schemas = schemas.ok_or_else(|| Undeclared::SchemaExists(name.clone()))?;
        if let Some((_, other)) = self.within(name).next() {
            return Err(Undeclared::Unhoused(name.clone(), other));
        }
        Ok(self.housing(schemas))
    }

    /// The next catalog, without the schema called `name`.
    ///
    /// # Errors
    ///
    /// [`Undeclared::NoSchema`], and [`Undeclared::Housing`] when something is in
    /// it.
    pub fn unhouse(&self, name: &Name) -> Result<Self, Undeclared> {
        let schemas = self.schemas.without(name);
        let schemas = schemas.ok_or_else(|| Undeclared::NoSchema(name.clone()))?;
        if let Some((_, inner)) = self.within(name).next() {
            return Err(Undeclared::Housing(name.clone(), inner));
        }
        Ok(self.housing(schemas))
    }

    /// The next catalog, where the schema called `name` is called `now`, and all in
    /// it as before.
    ///
    /// # Errors
    ///
    /// As [`Self::house`] and [`Self::unhouse`].
    fn rehoused(&self, name: &Name, now: &Name) -> Result<Self, Undeclared> {
        let schemas = self.schemas.recalled(name, now);
        let schemas = schemas.ok_or_else(|| Undeclared::NoSchema(name.clone()))?;
        if self.schemas.called(now).is_some() {
            return Err(Undeclared::SchemaExists(now.clone()));
        }
        if let Some((_, other)) = self.within(now).next() {
            return Err(Undeclared::Unhoused(now.clone(), other));
        }
        let subjects = [name, now].map(|name| Subject::Schema(name.clone()));
        Ok(self.retold(subjects.each_ref()).housing(schemas))
    }

    /// The next catalog, with `schemas`. Nobody goes by one that has nothing in it,
    /// so that no partition is to be marked.
    fn housing(&self, schemas: Schemas) -> Self {
        Self {
            version: self.version.saturating_add(1),
            schemas: Arc::new(schemas),
            ..self.clone()
        }
        .remarked(|_| true)
    }

    /// Whether there is what `subject` is.
    fn is_there(&self, subject: &Subject) -> bool {
        match subject {
            Subject::Table(rows) => self.table(*rows).is_some(),
            Subject::Column(rows, property) => {
                let table = self.table(*rows);
                table.is_some_and(|table| table.column(*property).is_some())
            }
            Subject::Rule(rows, name) => self.table(*rows).is_some_and(|table| table.keeps(name)),
            Subject::Index(id) => self.each_index().any(|(other, _)| other == *id),
            Subject::Sequence(name) => self.sequence(name.as_str()).is_some(),
            Subject::View(name) => self.views.get(name).is_some(),
            Subject::Type(name) => self.has_type(name),
            Subject::Schema(name) => name.as_str() == PUBLIC || self.schemas.called(name).is_some(),
        }
    }

    /// It, without what is said of what is not there any more, or not `told`.
    fn remarked(self, told: impl Fn(&Subject) -> bool) -> Self {
        let left = self
            .comments
            .only(|subject| self.is_there(subject) && told(subject));
        match left {
            Some(left) => Self {
                comments: Arc::new(left),
                ..self
            },
            None => self,
        }
    }

    /// The next catalog, with what `tables` and `indexes` make of its own.
    fn turned<E>(
        &self,
        tables: impl FnOnce(&Tables) -> Result<Tables, E>,
        indexes: impl FnOnce(&Indexes) -> Result<Indexes, E>,
    ) -> Result<Self, E> {
        let (tables, indexes) = (tables(&self.tables)?, indexes(&self.indexes)?);
        Ok(if indexes == *self.indexes {
            self.numbered(tables)
        } else if tables == *self.tables {
            self.indexed(indexes)
        } else {
            self.tabled(tables, &indexes)
        })
    }

    /// It, where `rows` have what they had under the first of two properties under
    /// the second, and `tables` and `indexes` say so of what there is.
    fn recolumned(
        &self,
        (rows, both): (Rows, [PropertyId; 2]),
        tables: impl FnOnce(&Tables) -> Result<Tables, Undeclared>,
        indexes: impl FnOnce(&Indexes) -> Indexes,
    ) -> Result<Self, Undeclared> {
        let [before, after] = both.map(|property| Subject::Column(rows, property));
        let mut next = self.retold([&before, &after]);
        if let Rows::Edges(label) = rows {
            next.layouts = Arc::new(next.layouts.moved(label, both));
        }
        Ok(next.tabled(tables(&self.tables)?, &indexes(&self.indexes)))
    }

    /// The next catalog, with the enumerated types that `tables` makes of its own:
    /// whoever goes by an older one hears of it as of an index.
    fn retyped(
        &self,
        tables: impl FnOnce(&Tables) -> Result<Tables, Undeclared>,
    ) -> Result<Self, Undeclared> {
        let indexes = self.indexes.as_ref().clone().renewed();
        Ok(self.tabled(tables(&self.tables)?, &indexes))
    }

    /// It, where `clause` says again what tables and indexes go by.
    ///
    /// # Errors
    ///
    /// The first of which it says nothing, with the rows that it is of.
    fn restated(
        &self,
        clause: impl Fn(Rows, &Clause) -> Option<Clause>,
    ) -> Result<Self, (Rows, Teller)> {
        let indexes = |of, one: &_| clause(Rows::under(of), one);
        let indexes = self.indexes.restated(indexes);
        let lost = |(on, name)| (Rows::under(on), Teller::Condition(name));
        Ok(Self {
            tables: Arc::new(self.tables.restated(&clause)?),
            indexes: Arc::new(indexes.map_err(lost)?),
            ..self.clone()
        })
    }

    /// It, where what is said of the first of `subjects` is said of the second.
    fn retold(&self, [before, now]: [&Subject; 2]) -> Self {
        Self {
            comments: Arc::new(self.comments.moved(before, now.clone())),
            ..self.clone()
        }
    }

    /// The next catalog, in which the view called by the first of `names` is
    /// called by the second.
    fn reshown(&self, [before, now]: [&Name; 2]) -> Self {
        let [was, is] = [before, now].map(|name| Subject::View(name.clone()));
        let moved = self.retold([&was, &is]);
        moved.viewed(self.views.recalled(before, now), Some(()))
    }

    /// The next catalog, in which the label of `rows` is called `now`. Whoever
    /// knows it by the name that it had is to hear of it.
    fn relabelled(&self, rows: Rows, now: &Name) -> Result<Self, Undeclared> {
        let mut next = self.clone();
        next.views = Arc::new(self.views.recalled(&self.called(rows), now));
        let numbers = match rows {
            Rows::Nodes(_) => &mut next.node_labels,
            Rows::Edges(_) => &mut next.edge_labels,
        };
        Arc::make_mut(numbers).recall(rows.number(), now);
        let columns = next.table(rows).map(Table::columns);
        next.is_uncalled(rows, columns.unwrap_or_default())?;
        next.indexes = Arc::new(self.indexes.as_ref().clone().renewed());
        next.version = self.version.saturating_add(1);
        Ok(next)
    }

    /// The vertices and the edges whose label is called `name`, whatever the case
    /// of its ASCII letters.
    fn labelled(&self, name: &Name) -> [Option<Rows>; 2] {
        let nodes = self.node_labels.alike(name).map(NodeLabel::new);
        let edges = self.edge_labels.alike(name).map(EdgeLabel::new);
        [nodes.map(Rows::Nodes), edges.map(Rows::Edges)]
    }

    /// The enumerated types, with their names.
    pub fn types(&self) -> impl Iterator<Item = (&Name, &Enumerated)> {
        self.tables.each_type()
    }

    /// The enumerated type that is called `name`, whatever the case of its ASCII
    /// letters, and how that is written.
    #[must_use]
    pub fn enumerated(&self, name: &Name) -> Option<(&Name, &Enumerated)> {
        self.tables.enumerated(name)
    }

    /// The domains.
    pub(crate) fn domains(&self) -> &Domains {
        self.tables.domains()
    }

    /// The domains, with their names.
    pub fn confined(&self) -> impl Iterator<Item = (&Name, &Domain)> {
        self.domains().iter()
    }

    /// Whether an enumerated type or a domain is called `name`.
    fn has_type(&self, name: &Name) -> bool {
        self.enumerated(name).is_some() || self.domains().get(name).is_some()
    }

    /// The next catalog, with `domain`, called `name`.
    ///
    /// # Errors
    ///
    /// [`Undeclared::TypeExists`], and [`Undeclared::NoType`] when it is of a type that is
    /// not there.
    pub fn confine(&self, name: &Name, domain: &Domain) -> Result<Self, Undeclared> {
        let next = self.version.saturating_add(1);
        Ok(self.numbered(self.tables.confining(name, domain, next)?))
    }

    /// The columns whose values are of the enumerated type called `name`, or arrays
    /// of those, with the rows that have them.
    pub(crate) fn enumerating(&self, name: &Name) -> impl Iterator<Item = (Rows, &Column)> {
        let columns = self.tables.iter().flat_map(|(rows, table)| {
            let columns = table.columns().iter();
            columns.map(move |column| (rows, column))
        });
        columns.filter(|(_, column)| column.enumerated().is_some_and(|of| of.is_same(name)))
    }

    /// The next catalog, with an enumerated type of `labels`, called `name`.
    ///
    /// # Errors
    ///
    /// [`Undeclared::TypeExists`].
    pub fn enumerate(&self, name: &Name, labels: &[String]) -> Result<Self, Undeclared> {
        let next = self.version.saturating_add(1);
        Ok(self.numbered(self.tables.enumerating(name, labels, next)?))
    }

    /// It, where each column that is of a domain goes by that as `confine` says.
    ///
    /// # Errors
    ///
    /// Those of `confine`.
    fn reconfined(
        &self,
        confine: impl Fn(&Column) -> Result<Column, Undeclared>,
    ) -> Result<Self, Undeclared> {
        Ok(Self {
            tables: Arc::new(self.tables.reconfined(confine)?),
            ..self.clone()
        })
    }

    /// The next catalog, without the type called `name`, that no clause
    /// names.
    fn unenumerating(&self, name: &Name) -> Result<Self, Undeclared> {
        self.is_untyped(name)?;
        self.retyped(|tables| tables.unenumerating(name, |rows| self.called(rows)))
    }

    /// Nothing, unless a view names the type called `name`.
    fn is_untyped(&self, name: &Name) -> Result<(), Undeclared> {
        let view = self.views.typed_by(name);
        view.map_or(Ok(()), |view| Err(Undeclared::Viewed(view.clone())))
    }

    /// The views, with their names.
    pub fn views(&self) -> impl Iterator<Item = (&Name, &Virtual)> {
        self.views.iter()
    }

    /// The queries that are kept, of views and of tables, by the names of those.
    pub(crate) fn queries(&self) -> impl Iterator<Item = (&Name, &Virtual)> {
        self.views.queries()
    }

    /// The view that is called `name`, whatever the case of its ASCII letters,
    /// and how that is written.
    #[must_use]
    pub fn view(&self, name: &Name) -> Option<(&Name, &Virtual)> {
        self.views.get(name)
    }

    /// The views that a statement reads which names `sources`, also by way of
    /// others.
    pub(crate) fn views_read(&self, sources: impl IntoIterator<Item = Name>) -> Virtuals {
        self.views.read_by(sources)
    }

    /// The next catalog, with `view`, called `name`, where `instead` is what
    /// becomes of one that is there.
    ///
    /// # Errors
    ///
    /// As [`Self::count`], [`Undeclared::Missing`] and [`Undeclared::NoColumn`]
    /// for what it reads, [`Undeclared::Busy`] when a table that it reads does not
    /// hold yet or any more, [`Undeclared::Reshaped`] when the one that is there
    /// has other columns, and [`Undeclared::Endless`] when it would read itself.
    pub fn show(&self, name: &Name, view: &Virtual, instead: Instead) -> Result<Self, Undeclared> {
        if self.rows_called(name).is_some() {
            return Err(Undeclared::Exists(name.clone()));
        }
        if self.sequence(name.as_str()).is_some() {
            return Err(Undeclared::SequenceExists(name.clone()));
        }
        self.is_readable(view)?;
        let version = self.version.saturating_add(1);
        let views = self.views.with((name, view), instead, version)?;
        // Whoever asked for the label till now, or for the view as it was, is to
        // hear of it.
        let is_read = self.views.get(name).is_some()
            || self.node_label(name).is_some()
            || self.edge_label(name).is_some();
        Ok(self.viewed(views, is_read.then_some(())))
    }

    /// Nothing, unless `view` reads what is not there or does not hold.
    fn is_readable(&self, view: &Virtual) -> Result<(), Undeclared> {
        for (source, columns) in view.sources() {
            if self.views.get(source).is_some() {
                continue;
            }
            let rows = self.rows_called(source);
            let table = rows.and_then(|rows| self.table(rows));
            let table = table.ok_or_else(|| Undeclared::Missing(source.clone()))?;
            if !table.is_settled() {
                return Err(Undeclared::Busy(source.clone()));
            }
            let mut names = columns.iter().map(|(column, _)| column);
            let gone = names.find(|column| self.column_called(source, column).is_none());
            if let Some(gone) = gone {
                return Err(Undeclared::NoColumn(gone.clone()));
            }
        }
        Ok(())
    }

    /// What fills the table of `rows`, if a query does: what is in it is what that
    /// said when it was asked last.
    #[must_use]
    pub fn filling(&self, rows: Rows) -> Option<&Virtual> {
        self.views.filling(&self.called(rows))
    }

    /// The next catalog, in which `view` fills the table of `rows`.
    ///
    /// # Errors
    ///
    /// As [`Self::show`] for what it reads.
    pub fn fill(&self, rows: Rows, view: &Virtual) -> Result<Self, Undeclared> {
        self.is_readable(view)?;
        let version = self.version.saturating_add(1);
        let view = (&self.called(rows), &view.clone().filling());
        let views = self.views.with(view, Instead::Stays, version)?;
        Ok(self.viewed(views, Some(())))
    }

    /// The next catalog, in which the table of `rows` takes what `openness` says:
    /// this one, when it does.
    ///
    /// # Errors
    ///
    /// [`Undeclared::Missing`] and [`Undeclared::Busy`].
    pub fn open(&self, rows: Rows, openness: Openness) -> Result<Self, Undeclared> {
        let tables = self.after(rows, Step::Open(openness))?;
        Ok(self.tabled(tables, &self.indexes))
    }

    /// The next catalog, without the view called `name`.
    ///
    /// # Errors
    ///
    /// [`Undeclared::NoView`], and [`Undeclared::Viewed`] when another view reads
    /// it.
    pub fn unshow(&self, name: &Name) -> Result<Self, Undeclared> {
        let there = self.views.get(name);
        let (there, _) = there.ok_or_else(|| Undeclared::NoView(name.clone()))?;
        self.is_unread(there, None)?;
        Ok(self.viewed(self.views.without(there), Some(())))
    }

    /// The next catalog, with `views`: this one, when it has them. Whoever goes by
    /// an older one hears of it as of an index where that is `told`.
    fn viewed(&self, views: Virtuals, told: Option<()>) -> Self {
        if views == *self.views {
            return self.clone();
        }
        let indexes = told.map(|()| Arc::new(self.indexes.as_ref().clone().renewed()));
        Self {
            version: self.version.saturating_add(1),
            views: Arc::new(views),
            indexes: indexes.unwrap_or_else(|| Arc::clone(&self.indexes)),
            ..self.clone()
        }
        .remarked(|_| true)
    }

    /// Nothing, unless a view reads `column` of what is called `name`, or that at
    /// all.
    fn is_unread(&self, name: &Name, column: Option<&Name>) -> Result<(), Undeclared> {
        let reader = self.views.reader(name, column);
        reader.map_or(Ok(()), |view| Err(Undeclared::Viewed(view.clone())))
    }

    /// The rows of the declared table that is called `name`.
    #[must_use]
    pub fn rows_called(&self, name: &Name) -> Option<Rows> {
        let nodes = self.node_label(name).map(Rows::Nodes);
        let edges = self.edge_label(name).map(Rows::Edges);
        let mut declared = nodes.into_iter().chain(edges);
        declared.find(|rows| self.table(*rows).is_some())
    }

    /// The column called `name` of the declared table called `table`.
    #[must_use]
    pub(crate) fn column_called(&self, table: &Name, name: &Name) -> Option<Owner> {
        let rows = self.rows_called(table)?;
        let property = self.property(name)?;
        let column = self.table(rows)?.column(property)?;
        Some((rows, column.property()))
    }

    /// What is declared of `rows`.
    #[must_use]
    pub fn table(&self, rows: Rows) -> Option<&Table> {
        self.tables.get(rows)
    }

    /// The tables after `step` of the one of `rows`.
    fn after(&self, rows: Rows, step: Step<'_>) -> Result<Tables, Undeclared> {
        let named = (&self.called(rows), self.mark().next());
        self.tables.after(rows, step, named)
    }

    /// The next catalog, with `table` for `rows`: this one, when someone
    /// began to declare the same and did not come to an end.
    ///
    /// # Errors
    ///
    /// [`Undeclared::Foreign`] for a label that a program numbered,
    /// [`Undeclared::Exists`], and [`Undeclared::Busy`] when the edges it is
    /// of go between vertices of a table that is on its way out.
    pub fn declare(&self, rows: Rows, table: &Table) -> Result<Self, Undeclared> {
        if !is_given(rows.number()) {
            return Err(Undeclared::Foreign(rows.number()));
        }
        let other = match rows {
            Rows::Nodes(_) => self.edge_label(&self.called(rows)).map(Rows::Edges),
            Rows::Edges(_) => self.node_label(&self.called(rows)).map(Rows::Nodes),
        };
        if other.is_some_and(|other| self.table(other).is_some()) {
            return Err(Undeclared::Exists(self.called(rows)));
        }
        let mut ends = table.anchors().map(Rows::Nodes);
        if let Some(end) = ends.find(|end| self.table(*end).is_some_and(Table::is_leaving)) {
            return Err(Undeclared::Busy(self.called(end)));
        }
        self.is_uncalled(rows, table.columns())?;
        let tables = self.after(rows, Step::Declare(table))?;
        Ok(self.tabled(tables, &self.indexes))
    }

    /// The next catalog, with `column` and `more` of it in the table of `rows`
    /// as well: this one, when someone began to add the same and did not come to
    /// an end.
    ///
    /// # Errors
    ///
    /// [`Undeclared::Missing`], [`Undeclared::ColumnExists`],
    /// [`Undeclared::KeyExists`], [`Undeclared::Unreferred`],
    /// [`Undeclared::Laid`] and [`Undeclared::Busy`].
    pub fn widen(
        &self,
        rows: Rows,
        (column, at): (&Column, &Occasion),
        more: &More,
    ) -> Result<Self, Undeclared> {
        if let (Storage::Inline, Rows::Edges(label)) = (column.storage(), rows)
            && let Some(layout) = self.layouts.get(label)
            && !column.lies().is_some_and(|column| layout.has(column))
        {
            return Err(Undeclared::Laid(self.called(rows)));
        }
        let name = self.property_called(column.property());
        self.is_uncalled(rows, [column])?;
        let tables = self.after(rows, Step::Widen((column, at), more, &name))?;
        Ok(self.tabled(tables, &self.indexes))
    }

    /// The next catalog, without the column for `property` in the table of
    /// `rows`, whose indexes are on their way out.
    ///
    /// # Errors
    ///
    /// [`Undeclared::Missing`], [`Undeclared::NoColumn`],
    /// [`Undeclared::Referred`], [`Undeclared::Computing`] and
    /// [`Undeclared::Busy`].
    pub fn narrow(&self, rows: Rows, property: PropertyId) -> Result<Self, Undeclared> {
        let name = self.property_called(property);
        let tables = self.after(rows, Step::Narrow(property, &name))?;
        self.is_unread(&self.called(rows), Some(&name))?;
        let table = self.table(rows);
        if let Some(column) = table.and_then(|table| table.computed_of(property)) {
            return Err(Undeclared::Computing(self.property_called(column)));
        }
        Ok(self.tabled(
            tables,
            &left_by((&self.indexes, &self.tables), rows, Some(property)),
        ))
    }

    /// The next catalog, in which a column of the table of `rows` is what
    /// `alteration` has it be: this one, when it is.
    ///
    /// # Errors
    ///
    /// [`Undeclared::Missing`], [`Undeclared::NoColumn`],
    /// [`Undeclared::Nullable`] when it is of a primary key,
    /// [`Undeclared::Referred`], [`Undeclared::Viewed`] and
    /// [`Undeclared::Laid`] when it is to stay of its type, and [`Undeclared::Busy`], also when it is not what that has it be before.
    pub fn alter(&self, rows: Rows, alteration: &Alteration) -> Result<Self, Undeclared> {
        let name = self.property_called(alteration.after().property());
        self.is_uncalled(rows, [alteration.after()])?;
        if alteration.is_worked() || alteration.before().kind() != alteration.after().kind() {
            self.is_unread(&self.called(rows), Some(&name))?;
        }
        let tables = self.after(rows, Step::Alter(alteration, &name))?;
        Ok(self.tabled(tables, &self.indexes))
    }

    /// The next catalog, with `key` in the table of `rows` as well, which an
    /// index sees to by now: this one, when it has it.
    ///
    /// # Errors
    ///
    /// [`Undeclared::Unkept`] without such an index, [`Undeclared::Missing`],
    /// [`Undeclared::KeyExists`], [`Undeclared::Keyed`],
    /// [`Undeclared::Nullable`] and [`Undeclared::Busy`].
    pub fn bind(&self, rows: Rows, key: &Key) -> Result<Self, Undeclared> {
        let tables = self.after(rows, Step::Bind(key))?;
        if !self.is_unique(rows.carriers(), key.by(), key.sharing()) {
            return Err(Undeclared::Unkept(self.called(rows)));
        }
        Ok(self.tabled(tables, &self.indexes))
    }

    /// The next catalog, in which the table of `rows` begins to have
    /// `reference` as well: this one, when someone began that and did not come
    /// to an end.
    ///
    /// # Errors
    ///
    /// [`Undeclared::Missing`], [`Undeclared::KeyExists`],
    /// [`Undeclared::Unreferred`] and [`Undeclared::Busy`].
    pub fn refer(&self, rows: Rows, reference: &Reference) -> Result<Self, Undeclared> {
        let tables = self.after(rows, Step::Refer(reference))?;
        Ok(self.tabled(tables, &self.indexes))
    }

    /// The next catalog, in which the rows of the table of `rows` begin to meet
    /// `condition` as well: this one, when someone began that and did not come to
    /// an end.
    ///
    /// # Errors
    ///
    /// [`Undeclared::Missing`], [`Undeclared::KeyExists`] and
    /// [`Undeclared::Busy`].
    pub fn require(&self, rows: Rows, condition: &Condition) -> Result<Self, Undeclared> {
        let tables = self.after(rows, Step::Require(condition))?;
        Ok(self.tabled(tables, &self.indexes))
    }

    /// The next catalog, in which the reference or the condition `name` of the table
    /// of `rows` `binds` those. All rows that there are may not keep to it yet: this
    /// one, when someone began to look at them and did not come to an end, or
    /// when it does.
    ///
    /// # Errors
    ///
    /// [`Undeclared::Missing`], [`Undeclared::NoKey`] and [`Undeclared::Busy`].
    pub fn prove(&self, rows: Rows, name: &Name, binds: Binds) -> Result<Self, Undeclared> {
        let tables = self.after(rows, Step::Prove(name, binds))?;
        Ok(self.tabled(tables, &self.indexes))
    }

    /// The next catalog, without the key `name` of the table of `rows`, whose
    /// index is on its way out, or without the reference or the condition of that
    /// name.
    ///
    /// # Errors
    ///
    /// [`Undeclared::Missing`], [`Undeclared::NoKey`],
    /// [`Undeclared::Referred`] and [`Undeclared::Busy`].
    pub fn unbind(&self, rows: Rows, name: &Name) -> Result<Self, Undeclared> {
        let is_key = |table: &Table| table.key(name).is_some();
        let is_key = self.table(rows).is_some_and(is_key);
        let tables = self.after(rows, Step::Unbind(name))?;
        let its = self.indexes.named(name).filter(|_| is_key);
        let its = its.filter(|(_, index)| rows.carriers() == index.carriers());
        let indexes = its.map_or_else(
            || self.indexes.as_ref().clone(),
            |(id, _)| {
                let unnamed = self.indexes.unnamed(id, name);
                unnamed.unwrap_or_else(|| self.indexes.leaving(id))
            },
        );
        Ok(self.tabled(tables, &indexes))
    }

    /// The next catalog, in which all rows of the table of `rows` are as it
    /// says: what someone looked at since `since` told so, or that it is not
    /// to go.
    ///
    /// # Errors
    ///
    /// [`Undeclared::Missing`], [`Undeclared::Unlaid`], and
    /// [`Undeclared::Busy`] when it is at something else by now.
    pub fn settle(&self, rows: Rows, since: Mark) -> Result<Self, Undeclared> {
        let tables = self.after(rows, Step::Settle(since))?;
        let next = self.tabled(tables, &self.indexes);
        // Before, it might have come to nothing, and edges are in the way of
        // giving the number up.
        let layouts = match (rows, next.tables.get(rows)) {
            (Rows::Edges(label), Some(table)) => {
                Arc::new(next.layouts.with(label, table.layout()?))
            }
            (Rows::Nodes(_) | Rows::Edges(_), _) => return Ok(next),
        };
        Ok(Self { layouts, ..next })
    }

    /// The next catalog, in which nothing gets the label of the table of
    /// `rows` any more.
    ///
    /// # Errors
    ///
    /// [`Undeclared::Missing`], [`Undeclared::Needed`] when it says what some
    /// edges go between, [`Undeclared::Referred`] when rows of others name its
    /// own, [`Undeclared::Viewed`] when a view reads it, and
    /// [`Undeclared::Busy`] when it does not hold yet.
    pub fn leave(&self, rows: Rows) -> Result<Self, Undeclared> {
        if let Rows::Nodes(label) = rows
            && let Some((edges, _)) = self.tables.anchored(&[label]).next()
        {
            return Err(Undeclared::Needed(self.called(Rows::Edges(edges))));
        }
        if let Rows::Nodes(label) = rows
            && let Some((other, reference)) = self.tables.referring_to(label)
        {
            return Err(Undeclared::Referred(other, reference.name().clone()));
        }
        self.is_unread(&self.called(rows), None)?;
        let tables = self.after(rows, Step::Leave)?;
        Ok(self.tabled(tables, &self.indexes))
    }

    /// The references whose rows no index would find that is there or is to
    /// be, and the rows that have each.
    #[must_use]
    pub fn unserved(&self) -> Vec<(Rows, &Reference)> {
        let all = self.tables.references();
        let is_served = |(rows, reference): &(Rows, &Reference)| {
            let mut serving = self.indexes.serving(rows.carriers(), reference.by());
            serving.next().is_some()
        };
        all.filter(|one| !is_served(one)).collect()
    }

    /// The next catalog, with an index that is to be built for `reference` of
    /// `rows`, and its number: this one, when it has such an index.
    ///
    /// # Errors
    ///
    /// [`Unindexed::Full`].
    pub fn serve(&self, rows: Rows, reference: &Reference) -> Result<(Self, IndexId), Unindexed> {
        let named = (reference.name(), Purpose::Referring);
        let of = (rows.carriers(), reference.by().clone());
        let (indexes, id) = self.indexes.with(named, of, Sharing::Many)?;
        Ok((self.indexed(indexes), id))
    }

    /// The next catalog, in which nobody made index `id` as `name`: it stays by
    /// what else it is called, or for a reference that no other serves, if there
    /// is one, and is on its way out otherwise. This one, when nobody has.
    ///
    /// # Errors
    ///
    /// [`Unindexed::Missing`].
    pub fn release(&self, id: IndexId, name: &Name) -> Result<Self, Unindexed> {
        let index = self.indexes.get(id).ok_or(Unindexed::Missing(id))?;
        if self.index_called(name, None) != Some(id) {
            return Ok(self.clone());
        }
        if let Some(unnamed) = self.indexes.unnamed(id, name) {
            return Ok(self.indexed(unnamed));
        }
        let serves = |(rows, reference): &(Rows, &Reference)| {
            let serving = self.indexes.serving(index.carriers(), reference.by());
            let mut others = serving.filter(|(other, _)| *other != id);
            rows.carriers() == index.carriers()
                && index.leads(reference.by())
                && !others.any(|(_, other)| other.phase() == Phase::Ready)
        };
        let is_plain =
            index.finds() == Finds::Values(Sharing::Many) && index.phase() == Phase::Ready;
        let needing = self.tables.references().find(serves);
        if let Some((_, reference)) = needing.filter(|_| is_plain) {
            let given = self.indexes.given(id, reference.name(), Purpose::Referring);
            return Ok(self.indexed(given));
        }
        self.advance(id, Phase::Leaving)
    }

    /// Whether an index of such a `sharing` that is ready sees to it that no two of
    /// what `carriers` carry have the same under all of `by`.
    #[must_use]
    pub fn is_unique(&self, carriers: Carriers, by: &By, sharing: Sharing) -> bool {
        let mut all = self
            .distinct(carriers)
            .filter(|index| index.sharing() == sharing);
        all.any(|index| index.plain().is_some_and(|other| other.is_as(by)))
    }

    /// The properties that no two of what `carriers` carry have the same
    /// under, taken together, as an index that is ready sees to it.
    pub(crate) fn unique(&self, carriers: Carriers) -> impl Iterator<Item = By> {
        self.distinct(carriers).filter_map(Index::plain)
    }

    /// The indexes that see to it that no two of what `carriers` carry are the
    /// same in something.
    fn distinct(&self, carriers: Carriers) -> impl Iterator<Item = &Index> {
        let of = self.indexes_of(Rows::under(carriers));
        of.filter(|index| index.sharing() != Sharing::Many && index.phase() == Phase::Ready)
    }

    /// The indexes that tell what `carriers` carry apart by something that is
    /// computed, or only some of it, and are ready.
    pub(crate) fn arbiters(&self, carriers: Carriers) -> impl Iterator<Item = &Index> {
        self.distinct(carriers)
            .filter(|index| index.plain().is_none())
    }

    /// The same as [`Self::unique`], as any index sees to it, whole or not: those
    /// by which something of `rows` may be refused.
    pub(crate) fn unique_by_any(&self, rows: Rows) -> impl Iterator<Item = &Index> {
        let all = self.indexes_of(rows);
        all.filter(|index| index.sharing() != Sharing::Many)
    }

    /// The indexes of something of `rows`, whole or not.
    pub(crate) fn indexes_of(&self, rows: Rows) -> impl Iterator<Item = &Index> {
        let all = self.indexes.iter().map(|(_, index)| index);
        all.filter(move |index| rows.are(index.carriers()))
    }

    /// The indexes on their way out of `carriers` that were made for references.
    #[must_use]
    pub fn spared(&self, carriers: Carriers) -> Vec<IndexId> {
        let is_so = |index: &Index| {
            let is_leaving = index.phase() >= Phase::Leaving;
            is_leaving && index.purpose() == Purpose::Referring && index.carriers() == carriers
        };
        let all = self.indexes.iter();
        all.filter(|(_, index)| is_so(index))
            .map(|(id, _)| id)
            .collect()
    }

    /// All indexes on their way out, some of whose entries may be there still.
    #[must_use]
    pub fn ending(&self) -> Vec<IndexId> {
        let all = self.indexes.iter();
        let going = all.filter(|(_, index)| index.phase() >= Phase::Leaving);
        going.map(|(id, _)| id).collect()
    }

    /// The indexes on their way out of what the table of `rows` is of.
    #[must_use]
    pub fn leaving(&self, rows: Rows) -> Vec<IndexId> {
        let is_of = |id: &IndexId| {
            self.indexes
                .get(*id)
                .is_some_and(|index| rows.are(index.carriers()))
        };
        self.ending().into_iter().filter(is_of).collect()
    }

    /// Nothing, unless a table needs index `id` to go by `name`: it is what a
    /// key of it is called, or all that the index is.
    ///
    /// # Errors
    ///
    /// [`Undeclared::Kept`].
    pub fn is_free(&self, id: IndexId, name: &Name) -> Result<(), Undeclared> {
        let index = self.indexes.get(id);
        let is_last = self.indexes.unnamed(id, name).is_none();
        let needs = |(rows, table): &(Rows, &Table)| {
            index.is_some_and(|index| {
                let is_kept = |key: &Key| key.is_seen_to(index) && (is_last || key.name() == name);
                rows.carriers() == index.carriers() && table.keys().iter().any(is_kept)
            })
        };
        let table = self.tables.iter().find(needs);
        table.map_or(Ok(()), |(rows, _)| Err(Undeclared::Kept(self.called(rows))))
    }

    /// The next catalog, without the table of `rows`, which was on its way out
    /// since `since`, or which never came to hold. Its indexes are on their way
    /// out. The label of one that held is [discarded](Self::discarded), with
    /// whatever has it.
    ///
    /// # Errors
    ///
    /// As [`Self::settle`].
    pub fn undeclare(&self, rows: Rows, since: Mark) -> Result<Self, Undeclared> {
        let tables = self.after(rows, Step::Remove(since))?;
        let mut next = self.tabled(tables, &left_by((&self.indexes, &self.tables), rows, None));
        let name = self.called(rows);
        if next.views.filling(&name).is_some() {
            next.views = Arc::new(next.views.without(&name));
        }
        if self.table(rows).is_some_and(Table::is_leaving) {
            let at = next.version;
            next.labels_of(rows).discard(rows.number(), at);
        }
        Ok(next)
    }

    /// The numbers of the labels of what is as `rows` are.
    fn labels_of(&mut self, rows: Rows) -> &mut Numbers {
        Arc::make_mut(match rows {
            Rows::Nodes(_) => &mut self.node_labels,
            Rows::Edges(_) => &mut self.edge_labels,
        })
    }

    /// Has the table of `rows` be of another label by the next catalog, which is what
    /// it comes to, and has theirs be discarded.
    pub(in crate::catalog) fn relabel(&mut self, rows: Rows) -> Result<Rows, Unnamed> {
        let (name, at) = (self.called(rows), self.version.saturating_add(1));
        let number = self.labels_of(rows).renew((rows.number(), at), &name)?;
        Ok(match rows {
            Rows::Nodes(_) => Rows::Nodes(NodeLabel::new(number)),
            Rows::Edges(before) => {
                let now = [before, EdgeLabel::new(number)];
                Rows::Edges(Arc::make_mut(&mut self.layouts).follow(now))
            }
        })
    }

    /// The labels whose tables went, of which nobody sees anything any more and
    /// something may be there still.
    pub fn discarded(&self) -> impl Iterator<Item = Discarded> {
        let [nodes, edges] = [&self.node_labels, &self.edge_labels].map(|of| of.discarded());
        let nodes = nodes.map(|(number, at)| (Rows::Nodes(NodeLabel::new(number)), at));
        let edges = edges.map(|(number, at)| (Rows::Edges(EdgeLabel::new(number)), at));
        let all = nodes.chain(edges);
        all.map(|(rows, at)| Discarded::new(rows, at))
    }

    /// Whether something may be left of tables or indexes that went.
    #[must_use]
    pub fn has_left(&self) -> bool {
        self.discarded().next().is_some() || !self.ending().is_empty()
    }

    /// The next catalog, once nothing has any label of `gone` any more: another may
    /// get its number. This one, where others noted that.
    #[must_use]
    pub fn cleared(&self, gone: &[Discarded]) -> Self {
        let mut next = self.clone();
        for (rows, at) in gone.iter().map(|one| (one.rows(), one.at())) {
            let is_clear = next.labels_of(rows).clear((rows.number(), at));
            if is_clear {
                next.version = self.version.saturating_add(1);
            }
            if let (Rows::Edges(label), true) = (rows, is_clear) {
                Arc::make_mut(&mut next.layouts).forget(label);
            }
        }
        next
    }

    /// What the table of `rows` is called.
    #[must_use]
    pub fn called(&self, rows: Rows) -> Name {
        let name = match rows {
            Rows::Nodes(label) => self.node_label_name(label),
            Rows::Edges(label) => self.edge_label_name(label),
        };
        name.cloned()
            .unwrap_or_else(|| Name::numbered(rows.number()))
    }

    /// What `property` is called, or its number where it is not.
    #[must_use]
    pub fn property_called(&self, property: PropertyId) -> Name {
        let name = self.property_name(property).cloned();
        name.unwrap_or_else(|| Name::numbered(property.get()))
    }

    /// Whether whoever goes by `older` may change something that this one has a
    /// say in and that has none yet: something with a label that both know, or
    /// that is called otherwise or no more.
    #[must_use]
    pub fn concerns(&self, older: &Self) -> bool {
        let both = [self, older];
        let tables = both.into_iter().flat_map(|catalog| catalog.tables.iter());
        let changed = tables.filter(|(rows, _)| self.tables.get(*rows) != older.tables.get(*rows));
        let mut concerned = changed.flat_map(|(rows, table)| {
            let named = table.references().iter().map(Reference::to);
            let nodes = table.anchors().chain(named).map(Rows::Nodes);
            nodes.chain([rows])
        });
        let indexes = both.into_iter().flat_map(|catalog| catalog.indexes.iter());
        let mut indexes = indexes.filter(|(id, _)| self.indexes.get(*id) != older.indexes.get(*id));
        let nodes = older.node_labels().map(|(label, _)| Rows::Nodes(label));
        let edges = older.edge_labels().map(|(label, _)| Rows::Edges(label));
        let mut named = nodes.chain(edges);
        named.any(|rows| older.called(rows) != self.called(rows))
            || concerned.any(|rows| older.has(rows))
            || indexes.any(|(_, index)| older.has(Rows::under(index.carriers())))
    }

    /// How many may have what index `id` has an entry of, if there is one.
    #[must_use]
    pub fn sharing(&self, id: IndexId) -> Option<Sharing> {
        self.indexes.get(id).map(Index::sharing)
    }

    /// Whether some index of `rows` goes by `property`.
    pub(crate) fn is_indexed(&self, rows: Rows, property: PropertyId) -> bool {
        self.indexes.are_by(|of| rows.are(of), property)
    }

    /// Whether the label of `rows` has a name.
    #[must_use]
    pub fn has(&self, rows: Rows) -> bool {
        let name = match rows {
            Rows::Nodes(label) => self.node_label_name(label),
            Rows::Edges(label) => self.edge_label_name(label),
        };
        name.is_some()
    }

    /// The next catalog, with `tables` and `indexes`: this one, when it has
    /// these tables.
    ///
    /// Whoever writes by an older one is to hear of it as of an index. That is
    /// why vertices may have something in a new column at once.
    fn tabled(&self, tables: Tables, indexes: &Indexes) -> Self {
        if tables == *self.tables {
            return self.clone();
        }
        Self {
            version: self.version.saturating_add(1),
            indexes: Arc::new(serving(indexes, &tables).renewed()),
            layouts: Arc::new(self.layouts.with_columns(tables.columns_of_nodes())),
            tables: Arc::new(tables),
            ..self.clone()
        }
        .remarked(|_| true)
    }

    /// The next catalog, with `indexes`: this one, when it has them.
    fn indexed(&self, indexes: Indexes) -> Self {
        if indexes == *self.indexes {
            return self.clone();
        }
        Self {
            version: self.version.saturating_add(1),
            indexes: Arc::new(indexes),
            ..self.clone()
        }
        .remarked(|_| true)
    }

    /// This catalog after `change`, a version later if that says it
    /// changed something.
    fn changed(
        &self,
        change: impl FnOnce(&mut Self) -> Result<bool, Unnamed>,
    ) -> Result<Self, Unnamed> {
        let mut next = self.clone();
        if change(&mut next)? {
            // A catalog changes once a name, of which there are fewer than
            // 2^18.
            next.version = next.version.saturating_add(1);
        }
        Ok(next)
    }

    /// The numbers of the kind of `named`, and its name.
    fn of<'n>(&mut self, named: &'n Named) -> (&mut Numbers, &'n Name) {
        match named {
            Named::NodeLabel(name) => (Arc::make_mut(&mut self.node_labels), name),
            Named::EdgeLabel(name) => (Arc::make_mut(&mut self.edge_labels), name),
            Named::Property(name) => (Arc::make_mut(&mut self.properties), name),
        }
    }

    /// What `allowed` lets see of the graph, by its numbers.
    pub(crate) fn visible(&self, allowed: &Allowed) -> Visible {
        let names = [&self.node_labels, &self.edge_labels, &self.properties].map(AsRef::as_ref);
        Visible::new(allowed, names, || self.layouts())
    }

    /// What `allowed` lets change of a graph whose names are these, by whoever
    /// wrote by those of `heard`.
    pub(crate) fn writable(&self, allowed: &Allowed, heard: &[Named]) -> Writable {
        let names = [&self.node_labels, &self.edge_labels, &self.properties];
        let mut told = Heard::default();
        for named in heard.iter().filter(|named| allowed.names(named)) {
            match named {
                Named::NodeLabel(name) => told.nodes.extend(self.node_label(name)),
                Named::EdgeLabel(name) => told.edges.extend(self.edge_label(name)),
                Named::Property(name) => told.properties.extend(self.property(name)),
            }
        }
        Writable::new((allowed, told), names.map(AsRef::as_ref), || self.layouts())
    }

    /// The sequences that number columns for whoever may change what is
    /// `writable`: by making a row that has one, or writing it.
    pub(crate) fn countable(&self, writable: &Writable) -> BTreeSet<Sequence> {
        self.tables.countable(writable)
    }

    /// What it says of what is `visible`: nothing tells the names of the rest
    /// from those that nobody ever wrote. Whoever may change what is `writable`
    /// knows the names of that too, though not what goes by them.
    pub(crate) fn seen(&self, visible: &Visible, writable: Option<&Writable>) -> Self {
        let tables = self.tables.seen(visible, writable);
        let mut told = writable.map(Writable::named).unwrap_or_default();
        if writable.is_some() {
            let columns = tables.iter().flat_map(|(_, table)| table.columns());
            told.extend(columns.map(Column::property));
        }
        let nodes = self.node_labels().filter(|(label, _)| {
            let names = |by: &Writable| by.names_nodes(*label);
            visible.has_nodes(*label) || writable.is_some_and(names)
        });
        let edges = self.edge_labels().filter(|(label, _)| {
            let names = |by: &Writable| by.names_edges(*label);
            visible.has_edges(*label) || writable.is_some_and(names)
        });
        let properties = self.properties.iter().filter(|(number, _)| {
            let property = PropertyId::new(*number);
            visible.shows_somewhere(property) || told.contains(&property)
        });
        let nodes = nodes.map(|(_, name)| name.clone()).collect();
        let edges = edges.map(|(_, name)| name.clone()).collect();
        let properties = properties.map(|(_, name)| name.clone()).collect();
        let seen = Self {
            version: self.version,
            node_labels: Arc::new(self.node_labels.only(&nodes)),
            edge_labels: Arc::new(self.edge_labels.only(&edges)),
            properties: Arc::new(self.properties.only(&properties)),
            indexes: Arc::new(self.indexes.seen(visible)),
            layouts: Arc::new(self.layouts.seen(
                |label| visible.has_edges(label),
                |label, property| visible.edge_shows(label, property),
            )),
            tables: Arc::new(tables),
            comments: Arc::clone(&self.comments),
            views: Arc::clone(&self.views),
            schemas: Arc::clone(&self.schemas),
        };
        // One of whose rows something is hidden is nobody's to know of, whoever may
        // change them.
        let is_there = |table: &Name, column: Option<&Name>| {
            let whole = || Some((seen.rows_called(table)?, None));
            let of = |(rows, property)| (rows, Some(property));
            let read =
                column.map_or_else(whole, |column| seen.column_called(table, column).map(of));
            read.is_some_and(|(rows, property)| rows.are_told(visible, property))
        };
        let is_type = |name: &Name| seen.has_type(name);
        let views = Arc::new(seen.views.only(is_there, is_type));
        let seen = Self { views, ..seen };
        let schemas = seen.schemas.only(|schema| {
            let all = seen.node_labels().map(|(_, name)| name);
            let mut labels = all.chain(seen.edge_labels().map(|(_, name)| name));
            labels.any(|name| schema.has_within(name)) || seen.within(schema).next().is_some()
        });
        let schemas = Arc::new(schemas);
        Self { schemas, ..seen }.remarked(|subject| match subject {
            Subject::Table(rows) => rows.are_told(visible, None),
            Subject::Column(rows, property) => rows.are_told(visible, Some(*property)),
            Subject::Rule(..)
            | Subject::Index(_)
            | Subject::Sequence(_)
            | Subject::View(_)
            | Subject::Type(_)
            | Subject::Schema(_) => true,
        })
    }

    /// This, which is what whoever sees what is `visible` has of `whole`, with the
    /// indexes that only they have, and of what these are made.
    pub(crate) fn fenced(self, whole: &Self, visible: &Visible) -> (Self, Fences) {
        let (indexes, fences) = Indexes::clone(&self.indexes).fenced(&whole.indexes, visible);
        let indexes = Arc::new(indexes);
        (Self { indexes, ..self }, fences)
    }

    /// What it says of `names`, of the tables they name, with those that edges
    /// go between, whose keys are what `src` and `dst` read, and of `sequences`,
    /// with the tables that they number. It has all views that a statement reads
    /// which says `sources`, and the enumerated types that these name, or `types`.
    pub(crate) fn only_tables(
        &self,
        names: &BTreeSet<Name>,
        sequences: &BTreeSet<Sequence>,
        [sources, types]: [BTreeSet<Name>; 2],
    ) -> Self {
        let numbered = self.tables.numbered_by(sequences);
        let of_numbered = numbered.iter().map(|rows| self.called(*rows));
        let names: BTreeSet<_> = names.iter().cloned().chain(of_numbered).collect();
        let is_named = |rows| names.contains(&self.called(rows));
        let (ends, _) = self.tables.only(is_named).spoken();
        let is_end = |rows| matches!(rows, Rows::Nodes(label) if ends.contains(&label));
        let tables = self.tables.only(|rows| is_named(rows) || is_end(rows));
        let (labels, properties) = tables.spoken();
        let labels = labels.iter().map(|label| self.called(Rows::Nodes(*label)));
        let properties = properties.iter().map(|one| self.property_called(*one));
        let names = names.into_iter().chain(labels).chain(properties);
        let views = self.views_read(sources);
        let by_views = views.iter().flat_map(|(_, view)| view.types());
        let tables = tables.naming(by_views.chain(&types), &self.tables);
        let tables = tables.with_sequences(sequences, &self.tables);
        Self {
            tables: Arc::new(tables),
            views: Arc::new(views),
            ..self.only(&names.collect())
        }
    }

    /// As [`Self::only_tables`], but for what no query that only reads goes by.
    pub(crate) fn only_read(&self, names: &BTreeSet<Name>) -> Self {
        let only = self.only_tables(names, &BTreeSet::new(), Default::default());
        Self {
            tables: Arc::new(only.tables.for_reading()),
            ..only
        }
    }

    /// It, for queries of a graph from before its tables held: none goes by them
    /// to look at less.
    #[must_use]
    pub fn unheeded(&self) -> Self {
        Self {
            tables: Arc::new(self.tables.unheeded()),
            ..self.clone()
        }
    }

    /// What it says of `names`, but for tables, views and comments, and nothing of the others.
    pub(crate) fn only(&self, names: &BTreeSet<Name>) -> Self {
        Self {
            version: self.version,
            node_labels: Arc::new(self.node_labels.only(names)),
            edge_labels: Arc::new(self.edge_labels.only(names)),
            properties: Arc::new(self.properties.only(names)),
            indexes: Arc::clone(&self.indexes),
            tables: Arc::default(),
            layouts: Arc::clone(&self.layouts),
            comments: Arc::default(),
            views: Arc::default(),
            schemas: Arc::clone(&self.schemas),
        }
    }

    /// Its bytes: `version u64 | node labels | edge labels | properties |
    /// indexes | tables | layouts | comments | views | schemas`.
    ///
    /// # Errors
    ///
    /// When it has more names than a length can say, or is what someone sees
    /// of another: that is not all there is to keep.
    pub fn encode(&self) -> std::io::Result<Vec<u8>> {
        if self.layouts.hide() || self.indexes.hide() || self.tables.hide() {
            return Err(std::io::Error::other("something in it is hidden"));
        }
        self.encode_seen()
    }

    /// As [`Self::encode`], for whoever answers by it, not to be kept: it may
    /// be what someone sees of another.
    pub(crate) fn encode_seen(&self) -> std::io::Result<Vec<u8>> {
        let mut out = self.version.to_le_bytes().to_vec();
        self.node_labels.encode(&mut out)?;
        self.edge_labels.encode(&mut out)?;
        self.properties.encode(&mut out)?;
        self.indexes.encode(&mut out)?;
        self.tables.encode(&mut out)?;
        self.layouts.encode(&mut out)?;
        self.comments.encode(&mut out)?;
        self.views.encode(&mut out)?;
        self.schemas.encode(&mut out)?;
        Ok(out)
    }

    /// The catalog `bytes` keep.
    ///
    /// # Errors
    ///
    /// [`DecodeError`] when `bytes` are no catalog.
    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut reader = Reader::new(bytes);
        let catalog = Self {
            version: reader.read()?,
            node_labels: Arc::new(Numbers::decode(Kind::NodeLabel, &mut reader)?),
            edge_labels: Arc::new(Numbers::decode(Kind::EdgeLabel, &mut reader)?),
            properties: Arc::new(Numbers::decode(Kind::Property, &mut reader)?),
            indexes: Arc::new(Indexes::decode(&mut reader)?),
            tables: Arc::new(Tables::decode(&mut reader)?),
            layouts: Arc::new(Layouts::decode(&mut reader)?),
            comments: Arc::new(Comments::decode(&mut reader)?),
            views: Arc::new(Virtuals::decode(&mut reader)?),
            schemas: Arc::new(Schemas::decode(&mut reader)?),
        };
        reader.finish()?;
        Ok(catalog)
    }
}

#[cfg(test)]
mod tests;
