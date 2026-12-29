//! The names of a graph's labels and properties.

pub(crate) mod bond;
pub(crate) mod by;
pub(crate) mod columns;
mod fixed;
pub(crate) mod index;
pub(crate) mod layout;
pub(crate) mod mark;
pub(crate) mod name;
pub(crate) mod numbers;
pub(crate) mod permit;
pub(crate) mod system;
pub(crate) mod table;

use std::collections::BTreeSet;
use std::sync::Arc;

use lara_graph::{EdgeLabel, NodeLabel};
use leaph_sql::catalog::own_name;
use oleaph_codec::{DecodeError, Reader};
use oleaph_data::{PropertyId, Record};
use oleaph_graph::{AnyProperty, EdgeValue, PropertyValue, Vgp};

use self::by::By;
use self::columns::Cell;
use self::index::entry::{Place, Seen, Stretch, Unordered};
use self::index::fence::Fences;
use self::index::readable::Readable;
use self::index::{
    Building, Carriers, Finds, Index, IndexId, Indexes, Phase, Purpose, Sharing, Unindexed,
};
use self::layout::{Layouts, packed};
use self::mark::Mark;
use self::name::Name;
use self::numbers::{Form, Kind, Numbers, as_named, is_given};
use self::permit::Allowed;
use self::permit::visible::Visible;
use self::permit::writable::{Heard, Writable};
use self::table::alteration::Alteration;
use self::table::comment::{Comments, Subject};
use self::table::condition::Condition;
use self::table::enumeration::Enumerated;
use self::table::key::Key;
use self::table::preset::Occasion;
use self::table::reference::Reference;
use self::table::rows::Owner;
use self::table::sequence::{Separate, Sequence, Unsequenced};
use self::table::view::{Instead, Virtual, Virtuals};
use self::table::{Column, More, Rows, Step, Storage, Table, Tables, Undeclared};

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
}

/// A label or a property by its name, as a query writes it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum Named {
    /// A label of nodes.
    NodeLabel(Name),
    /// A label of edges.
    EdgeLabel(Name),
    /// A property.
    Property(Name),
}

/// Why a name was given no number. The catalog is as it was.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Unnamed {
    /// Every number there is to give is given.
    #[error("every number is taken")]
    Full,
    /// The number is one a catalog gives, not a program.
    #[error("a program numbers its labels and properties below 32768, not {0}")]
    Reserved(u16),
    /// The number has another name, or the name, or one that differs in
    /// case alone, has another number.
    #[error("{number} is called {name}")]
    Taken {
        /// The number.
        number: u16,
        /// What it is called.
        name: Name,
    },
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

    /// Each index of the graph that someone asked for.
    pub fn each_index(&self) -> impl Iterator<Item = (IndexId, &Index)> {
        let all = self.indexes.iter();
        all.filter(|(_, index)| index.purpose() == Purpose::Asked)
    }

    /// The index called `name`.
    #[must_use]
    pub fn index_named(&self, name: &Name) -> Option<(IndexId, &Index)> {
        self.indexes.named(name)
    }

    /// Where the entries come of something new that is `seen`.
    ///
    /// # Errors
    ///
    /// [`Unordered`], as [`Indexes::upkeep`] says.
    pub(crate) fn entered(&self, seen: Seen<'_>) -> Result<Vec<Place>, Unordered> {
        Ok(self.indexes.upkeep(None, Some(seen))?.gained)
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
        let is_so = finds.is_none_or(|finds| index.finds() == finds);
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
    /// [`Unindexed::Named`], [`Unindexed::Alike`], [`Unindexed::Wordless`] and
    /// [`Unindexed::Full`].
    pub fn index(
        &self,
        name: &Name,
        (of, by): (impl Into<Carriers>, impl Into<By>),
        finds: impl Into<Finds>,
    ) -> Result<(Self, IndexId), Unindexed> {
        let of = of.into();
        if !is_given(of.number()) {
            return Err(Unindexed::Foreign(of.number()));
        }
        let named = (name, Purpose::Asked);
        let (indexes, id) = self.indexes.with(named, (of, by.into()), finds)?;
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
        Ok(self.indexed(Self::serving(&indexes, &self.tables)))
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
        layout.unpack(packed(value)?)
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

    /// The sequences of columns that number their rows by themselves, with
    /// what they are called after those.
    fn owned(&self) -> impl Iterator<Item = (String, Sequence)> {
        self.tables.iter().flat_map(move |(rows, table)| {
            let columns = table.columns().iter();
            columns.filter_map(move |column| {
                let sequence = column.sequence(rows)?;
                Some((self.sequence_name((rows, column.property())), sequence))
            })
        })
    }

    /// What the sequence is called with which `column` numbers its rows by
    /// itself.
    fn sequence_name(&self, (rows, property): Owner) -> String {
        format!(
            "{}_{}_seq",
            self.called(rows),
            self.property_called(property)
        )
    }

    /// What `sequence` is called, if it is there.
    #[must_use]
    pub fn sequence_called(&self, sequence: Sequence) -> Option<String> {
        let mut separate = self.separate();
        let separate = separate.find(|(_, separate)| separate.sequence() == sequence);
        let separate = separate.map(|(name, _)| name.to_string());
        separate.or_else(|| {
            let mut owned = self.owned();
            let found = owned.find(|(_, other)| *other == sequence);
            found.map(|(name, _)| name)
        })
    }

    /// The sequence called `name`, whatever the case of its ASCII letters where
    /// none is called just so.
    #[must_use]
    pub fn sequence(&self, name: &str) -> Option<Sequence> {
        let own = |is_it: &dyn Fn(&str) -> bool| {
            let mut owned = self.owned();
            let found = owned.find(|(other, _)| is_it(other));
            found.map(|(_, sequence)| sequence)
        };
        let named = Name::new(name).ok();
        let separate = named.and_then(|named| self.tables.separate_named(&named));
        let separate = separate.map(|(_, separate)| separate.sequence());
        separate
            .or_else(|| own(&|other| other == name))
            .or_else(|| own(&|other| other.eq_ignore_ascii_case(name)))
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
                let found = own_name(name.as_ref()).and_then(|name| self.sequence(&name));
                found.map(Some).ok_or_else(none)
            }
            [table, column] => {
                let called = own_name(table.as_ref()).and_then(|name| Name::new(&name).ok());
                let of = called.zip(Name::new(column.as_ref()).ok());
                let of = of.and_then(|(of, part)| self.column_called(&of, &part));
                let (rows, property) = of.ok_or_else(none)?;
                Ok(self.sequence_of(rows, property))
            }
            _ => Err(none()),
        }
    }

    /// Nothing, unless a view or a sequence that is there by itself is called
    /// what the table of `rows` is, or what the sequence would be with which one
    /// of `columns` numbers its rows by itself.
    fn is_uncalled<'c>(
        &self,
        rows: Rows,
        columns: impl IntoIterator<Item = &'c Column>,
    ) -> Result<(), Undeclared> {
        let columns = columns.into_iter();
        let columns = columns.filter(|column| column.sequence(rows).is_some());
        let names = columns.map(|column| self.sequence_name((rows, column.property())));
        let mut names = names.chain([self.called(rows).to_string()]);
        let taken = names.find_map(|name| {
            let name = Name::new(&name).ok()?;
            let view = self.views.get(&name);
            let view = view.map(|(taken, _)| Undeclared::ViewExists(taken.clone()));
            view.or_else(|| {
                let (taken, _) = self.tables.separate_named(&name)?;
                Some(Undeclared::SequenceExists(taken.clone()))
            })
        });
        taken.map_or(Ok(()), Err)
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

    /// Whether there is what `subject` is.
    fn is_there(&self, subject: &Subject) -> bool {
        match subject {
            Subject::Table(rows) => self.table(*rows).is_some(),
            Subject::Column(rows, property) => {
                let table = self.table(*rows);
                table.is_some_and(|table| table.column(*property).is_some())
            }
            Subject::Rule(rows, name) => self.table(*rows).is_some_and(|table| table.keeps(name)),
            Subject::Index(id) => self.indexes.get(*id).is_some(),
            Subject::Sequence(name) => self.sequence(name.as_str()).is_some(),
            Subject::View(name) => self.views.get(name).is_some(),
            Subject::Type(name) => self.enumerated(name).is_some(),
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

    /// The next catalog, in which the enumerated type called `name` has `labels`,
    /// and what `restate` makes in it of each condition that goes by them.
    ///
    /// # Errors
    ///
    /// [`Undeclared::NoType`], and [`Undeclared::Referred`] when a condition comes
    /// to nothing.
    pub(crate) fn relabel(
        &self,
        name: &Name,
        labels: Vec<String>,
        restate: impl Fn(&Self, Rows, &Condition) -> Option<Condition>,
    ) -> Result<Self, Undeclared> {
        let next = self.retyped(self.tables.labelled(name, labels)?);
        let conditions = next.told_by(name).map(|(rows, condition)| {
            let restated = restate(&next, rows, condition);
            let lost = || Undeclared::Referred(rows, condition.name().clone());
            Ok::<_, Undeclared>((rows, restated.ok_or_else(lost)?))
        });
        let conditions = conditions.collect::<Result<_, _>>()?;
        let tables = Arc::new(next.tables.restated(conditions));
        Ok(Self { tables, ..next })
    }

    /// The next catalog, in which the enumerated type called `name` is called
    /// `now`.
    ///
    /// # Errors
    ///
    /// [`Undeclared::NoType`] and [`Undeclared::TypeExists`], and
    /// [`Undeclared::Referred`] and [`Undeclared::Viewed`] when a condition or a
    /// view names it.
    pub(crate) fn retitle(&self, name: &Name, now: &Name) -> Result<Self, Undeclared> {
        let there = self.enumerated(name);
        let (name, _) = there.ok_or_else(|| Undeclared::NoType(name.clone()))?;
        self.is_untyped(name)?;
        let subject = Subject::Type(name.clone());
        let comments = self.comments.moved(&subject, Subject::Type(now.clone()));
        let next = Self {
            comments: Arc::new(comments),
            ..self.clone()
        };
        Ok(next.retyped(self.tables.retitled(name, now)?))
    }

    /// The next catalog, without the enumerated type called `name`.
    ///
    /// # Errors
    ///
    /// [`Undeclared::NoType`], and when something needs it [`Undeclared::Typed`]
    /// for a column, and [`Undeclared::Referred`] and [`Undeclared::Viewed`] as for
    /// another name.
    pub fn unenumerate(&self, name: &Name) -> Result<Self, Undeclared> {
        let there = self.enumerated(name);
        let (name, _) = there.ok_or_else(|| Undeclared::NoType(name.clone()))?;
        self.is_untyped(name)?;
        let tables = self.tables.unenumerating(name, |rows| self.called(rows))?;
        Ok(self.retyped(tables))
    }

    /// The conditions that go by the enumerated type called `name`, with the rows
    /// that are to meet each.
    pub(crate) fn told_by(&self, name: &Name) -> impl Iterator<Item = (Rows, &Condition)> {
        let there = self.enumerated(name).into_iter();
        there.flat_map(|(called, _)| self.tables.told_by(called))
    }

    /// Nothing, unless a view names the enumerated type called `name`.
    fn is_untyped(&self, name: &Name) -> Result<(), Undeclared> {
        let view = self.views.typed_by(name);
        view.map_or(Ok(()), |view| Err(Undeclared::Viewed(view.clone())))
    }

    /// The next catalog, with `tables`, whose enumerated types are others: whoever
    /// goes by an older one hears of it as of an index.
    fn retyped(&self, tables: Tables) -> Self {
        self.tabled(tables, &self.indexes.as_ref().clone().renewed())
    }

    /// The views, with their names.
    pub fn views(&self) -> impl Iterator<Item = (&Name, &Virtual)> {
        self.views.iter()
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
        let version = self.version.saturating_add(1);
        let views = self.views.with((name, view), instead, version)?;
        // Whoever asked for the label till now, or for the view as it was, is to
        // hear of it.
        let is_read = self.views.get(name).is_some()
            || self.node_label(name).is_some()
            || self.edge_label(name).is_some();
        Ok(self.viewed(views, is_read.then_some(())))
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
        Ok(self.unshown(there))
    }

    /// The next catalog, without the view called `name` and those that read it:
    /// this one, when there is none.
    #[must_use]
    pub fn unshown(&self, name: &Name) -> Self {
        self.viewed(self.views.without(name), Some(()))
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
    pub(crate) fn rows_called(&self, name: &Name) -> Option<Rows> {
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
    /// [`Undeclared::Referred`] and [`Undeclared::Busy`].
    pub fn narrow(&self, rows: Rows, property: PropertyId) -> Result<Self, Undeclared> {
        let name = self.property_called(property);
        self.is_unread(&self.called(rows), Some(&name))?;
        let tables = self.after(rows, Step::Narrow(property, &name))?;
        Ok(self.tabled(tables, &self.left_by(rows, Some(property))))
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
        if alteration.before().kind() != alteration.after().kind() {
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
        if !self.is_unique(rows.carriers(), key.by()) {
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
        let is_its = |index: &Index| {
            is_key
                && index.purpose() == Purpose::Asked
                && *index.name() == *name
                && rows.carriers() == index.carriers()
        };
        let indexes = self.indexes.left(is_its);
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

    /// `indexes`, once each is on its way out that was made for references of
    /// `tables` and serves none, or none that another would not.
    fn serving(indexes: &Indexes, tables: &Tables) -> Indexes {
        let is_better = |other: &Index, index: &Index| {
            other.phase() == Phase::Ready
                && (other.purpose() == Purpose::Asked
                    || other.by().sorted().len() > index.by().sorted().len())
        };
        let needs = |index: &Index, reference: &Reference| {
            let mut others = indexes.serving(index.carriers(), reference.by());
            index.by().leads(reference.by()) && !others.any(|(_, other)| is_better(other, index))
        };
        indexes.left(|index| {
            let mut references = tables.references();
            index.purpose() == Purpose::Referring
                && !references.any(|(rows, reference)| {
                    rows.carriers() == index.carriers() && needs(index, reference)
                })
        })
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

    /// The next catalog, in which nobody made index `id`: it stays for a
    /// reference that no other serves, if there is one, and is on its way out
    /// otherwise.
    ///
    /// # Errors
    ///
    /// [`Unindexed::Missing`].
    pub fn release(&self, id: IndexId) -> Result<Self, Unindexed> {
        let index = self.indexes.get(id).ok_or(Unindexed::Missing(id))?;
        let serves = |(rows, reference): &(Rows, &Reference)| {
            let serving = self.indexes.serving(index.carriers(), reference.by());
            let mut others = serving.filter(|(other, _)| *other != id);
            rows.carriers() == index.carriers()
                && index.by().leads(reference.by())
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

    /// Whether an index that is ready sees to it that no two of what `carriers`
    /// carry have the same under all of `by`.
    #[must_use]
    pub fn is_unique(&self, carriers: Carriers, by: &By) -> bool {
        self.unique(carriers).any(|other| other.is_as(by))
    }

    /// The properties that no two of what `carriers` carry have the same
    /// under, taken together, as an index that is ready sees to it.
    pub(crate) fn unique(&self, carriers: Carriers) -> impl Iterator<Item = &By> {
        self.indexes.iter().filter_map(move |(_, index)| {
            let is_one = index.sharing() == Sharing::One && index.phase() == Phase::Ready;
            (is_one && index.carriers() == carriers).then(|| index.by())
        })
    }

    /// The same as [`Self::unique`], as any index sees to it, whole or not: those
    /// by which something of `rows` may be refused.
    pub(crate) fn unique_by_any(&self, rows: Rows) -> impl Iterator<Item = &By> {
        self.indexes.iter().filter_map(move |(_, index)| {
            let is_one = index.sharing() == Sharing::One && rows.are(index.carriers());
            is_one.then(|| index.by())
        })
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

    /// The indexes on their way out of what the table of `rows` is of.
    #[must_use]
    pub fn leaving(&self, rows: Rows) -> Vec<IndexId> {
        let all = self.indexes.iter();
        let is_so = |index: &Index| rows.are(index.carriers()) && index.phase() >= Phase::Leaving;
        all.filter(|(_, index)| is_so(index))
            .map(|(id, _)| id)
            .collect()
    }

    /// The indexes, once those of the table of `rows` by `property`, or all
    /// without one, are on their way out. Of what never came to hold, these
    /// are the ones that were made for it.
    fn left_by(&self, rows: Rows, property: Option<PropertyId>) -> Indexes {
        let table = self.table(rows);
        let goes = |index: &Index| {
            let is_for_it = || {
                let key = table.and_then(|table| table.key(index.name()));
                let since = table.map(Table::since);
                key.is_some_and(|key| key.by().is_as(index.by())) && Some(index.since()) >= since
            };
            let is_new = |by| table.is_some_and(|table| table.is_new(by));
            rows.are(index.carriers())
                && property.is_none_or(|property| index.by().has(property))
                && (!index.by().properties().any(is_new) || is_for_it())
        };
        self.indexes.left(goes)
    }

    /// Nothing, unless a table needs index `id`.
    ///
    /// # Errors
    ///
    /// [`Undeclared::Kept`].
    pub fn is_free(&self, id: IndexId) -> Result<(), Undeclared> {
        let index = self.indexes.get(id);
        let index = index.filter(|index| index.sharing() == Sharing::One);
        let needs = |(rows, table): &(Rows, &Table)| {
            index.is_some_and(|index| {
                let is_kept = |key: &Key| key.by().is_as(index.by());
                rows.carriers() == index.carriers() && table.keys().iter().any(is_kept)
            })
        };
        let table = self.tables.iter().find(needs);
        table.map_or(Ok(()), |(rows, _)| Err(Undeclared::Kept(self.called(rows))))
    }

    /// The next catalog, without the table of `rows`, which nothing is of, as
    /// was seen since `since`, or which never came to hold. Its indexes are
    /// on their way out.
    ///
    /// # Errors
    ///
    /// As [`Self::settle`].
    pub fn undeclare(&self, rows: Rows, since: Mark) -> Result<Self, Undeclared> {
        let tables = self.after(rows, Step::Remove(since))?;
        let mut next = self.tabled(tables, &self.left_by(rows, None));
        if let Rows::Edges(label) = rows
            && self.layouts.get(label).is_some()
        {
            // It was settled, so no edge has the label.
            Arc::make_mut(&mut next.edge_labels).retire(label.id());
        }
        Ok(next)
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
    /// say in and that has none yet: something with a label that both know.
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
        concerned.any(|rows| older.has(rows))
            || indexes.any(|(_, index)| older.has(Rows::under(index.carriers())))
    }

    /// How many may have what index `id` has an entry of, if there is one.
    #[must_use]
    pub fn sharing(&self, id: IndexId) -> Option<Sharing> {
        self.indexes.get(id).map(Index::sharing)
    }

    /// Whether some index of `rows` goes by `property`.
    pub(crate) fn is_indexed(&self, rows: Rows, property: PropertyId) -> bool {
        let mut indexes = self.indexes.iter();
        indexes.any(|(_, index)| rows.are(index.carriers()) && index.by().has(property))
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
            indexes: Arc::new(Self::serving(indexes, &tables).renewed()),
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
                Named::EdgeLabel(name) => {
                    told.edges.extend(self.edge_label(name));
                }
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
        let names = |(_, name): (_, &Name)| name.clone();
        let seen = Self {
            version: self.version,
            node_labels: Arc::new(
                self.node_labels
                    .only(&nodes.map(|(_, name)| name.clone()).collect()),
            ),
            edge_labels: Arc::new(
                self.edge_labels
                    .only(&edges.map(|(_, name)| name.clone()).collect()),
            ),
            properties: Arc::new(self.properties.only(&properties.map(names).collect())),
            indexes: Arc::new(self.indexes.seen(visible)),
            layouts: Arc::new(self.layouts.seen(
                |label| visible.has_edges(label),
                |label, property| visible.edge_shows(label, property),
            )),
            tables: Arc::new(tables),
            comments: Arc::clone(&self.comments),
            views: Arc::clone(&self.views),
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
        let is_type = |name: &Name| seen.enumerated(name).is_some();
        let views = Arc::new(seen.views.only(is_there, is_type));
        Self { views, ..seen }.remarked(|subject| match subject {
            Subject::Table(rows) => rows.are_told(visible, None),
            Subject::Column(rows, property) => rows.are_told(visible, Some(*property)),
            Subject::Rule(..)
            | Subject::Index(_)
            | Subject::Sequence(_)
            | Subject::View(_)
            | Subject::Type(_) => true,
        })
    }

    /// This, which is what whoever sees what is `visible` has of `whole`, with the
    /// indexes that only they have, and of what these are made.
    pub(crate) fn fenced(self, whole: &Self, visible: &Visible) -> (Self, Fences) {
        let (indexes, fences) = self
            .indexes
            .as_ref()
            .clone()
            .fenced(&whole.indexes, visible);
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
        let labels = labels
            .into_iter()
            .map(|label| self.called(Rows::Nodes(label)));
        let properties = properties.into_iter();
        let properties = properties.map(|property| self.property_called(property));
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
        }
    }

    /// Its bytes: `version u64 | node labels | edge labels | properties |
    /// indexes | tables | layouts | comments | views`.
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
        };
        reader.finish()?;
        Ok(catalog)
    }
}

#[cfg(test)]
mod tests {
    use lara_graph::{EdgeLabel, NodeLabel};
    use oleaph_codec::DecodeError;
    use oleaph_data::PropertyId;
    use proptest::collection::vec;
    use proptest::prelude::*;

    use super::by::By;
    use super::index::{Finds, Phase, Sharing, Unindexed};
    use super::permit::{Allowed, Extent, Permit, Right, Selected};
    use super::table::Rows;
    use super::table::tests::{begun, done, indexed};
    use super::{Catalog, Name, Named, Undeclared, Unnamed};

    fn name(text: &str) -> Name {
        Name::new(text).unwrap()
    }

    fn named() -> impl Strategy<Value = Named> {
        ("[abAB]{1,2}", 0..3).prop_map(|(text, kind)| match kind {
            0 => Named::NodeLabel(name(&text)),
            1 => Named::EdgeLabel(name(&text)),
            _ => Named::Property(name(&text)),
        })
    }

    /// The number `catalog` has for `named`.
    fn number(catalog: &Catalog, named: &Named) -> Option<u16> {
        match named {
            Named::NodeLabel(name) => catalog.node_label(name).map(NodeLabel::id),
            Named::EdgeLabel(name) => catalog.edge_label(name).map(EdgeLabel::id),
            Named::Property(name) => catalog.property(name).map(PropertyId::get),
        }
    }

    proptest! {
            #[test]
            fn a_name_keeps_its_number_through_every_change(
                steps in vec((named(), proptest::option::of(0_u16..4)), 0..24),
            ) {
                let mut catalog = Catalog::default();
                let mut known = Vec::<(Named, u16)>::new();
                for (named, chosen) in steps {
                    let changed = chosen
                        .map_or_else(|| catalog.learn([&named]), |chosen| catalog.call(chosen, &named));
                    let before = number(&catalog, &named);
                    match changed {
                        Ok(next) => {
                            let given = number(&next, &named).unwrap();
                            prop_assert_eq!(next.version() > catalog.version(), before.is_none());
                            prop_assert!(before.is_none_or(|before| before == given));
                            prop_assert_eq!(chosen.unwrap_or(given), given);
                            known.push((named, given));
                            catalog = next;
                        }
                        Err(Unnamed::Taken { .. }) => {
    prop_assert!(before.is_none() || before != chosen, "it was so");
    }
                        Err(other) => prop_assert!(false, "{}", other),
                    }
                    for (earlier, given) in &known {
                        prop_assert_eq!(number(&catalog, earlier), Some(*given));
                    }
                    let bytes = catalog.encode().unwrap();
                    prop_assert_eq!(Catalog::decode(&bytes), Ok(catalog.clone()));
                }
            }
        }

    #[test]
    fn names_are_given_numbers_from_the_upper_half() {
        let person = Named::NodeLabel(name("Person"));
        let city = Named::NodeLabel(name("City"));
        let knows = Named::EdgeLabel(name("knows"));
        let age = Named::Property(name("age"));
        let catalog = Catalog::default()
            .learn([&person, &city, &knows, &age])
            .unwrap();
        assert_eq!(catalog.version(), 1, "one change");
        assert_eq!(number(&catalog, &person), Some(0x8000));
        assert_eq!(number(&catalog, &city), Some(0x8001));
        assert_eq!(number(&catalog, &knows), Some(0x8000), "a kind apart");
        assert_eq!(number(&catalog, &age), Some(0x8000));
        let labels: Vec<_> = catalog.node_labels().collect();
        assert_eq!(
            labels,
            [
                (NodeLabel::new(0x8000), &name("Person")),
                (NodeLabel::new(0x8001), &name("City"))
            ]
        );
        let edges: Vec<_> = catalog.edge_labels().collect();
        assert_eq!(edges, [(EdgeLabel::new(0x8000), &name("knows"))]);
        assert_eq!(
            catalog.node_label_name(NodeLabel::new(0x8001)),
            Some(&name("City"))
        );
        assert_eq!(
            catalog.edge_label_name(EdgeLabel::new(0x8000)),
            Some(&name("knows"))
        );
        assert_eq!(
            catalog.property_name(PropertyId::new(0x8000)),
            Some(&name("age"))
        );
        assert_eq!(catalog.property_name(PropertyId::new(1)), None);
        assert_eq!(catalog.learn([&person, &age]), Ok(catalog.clone()));
    }

    #[test]
    fn a_programs_number_can_be_called_something() {
        let follows = Named::EdgeLabel(name("follows"));
        let catalog = Catalog::default().call(0, &follows).unwrap();
        assert_eq!(
            catalog.edge_label(&name("follows")),
            Some(EdgeLabel::new(0))
        );
        assert_eq!(catalog.learn([&follows]), Ok(catalog.clone()), "known");
        let taken = Err(Unnamed::Taken {
            number: 0,
            name: name("follows"),
        });
        assert_eq!(catalog.call(1, &follows), taken, "it has a number");
        let blocks = Named::EdgeLabel(name("blocks"));
        assert_eq!(catalog.call(0, &blocks), taken, "the number has a name");
        assert!(catalog.call(0x7FFF, &blocks).is_ok(), "the last to choose");
        assert_eq!(
            catalog.call(0x8000, &blocks),
            Err(Unnamed::Reserved(0x8000))
        );
    }

    #[test]
    fn labels_never_differ_in_case_alone_and_properties_may() {
        let catalog = Catalog::default()
            .learn([
                &Named::NodeLabel(name("Person")),
                &Named::Property(name("Age")),
            ])
            .unwrap();
        assert_eq!(catalog.node_label(&name("person")), None, "as written");
        assert_eq!(
            catalog.learn([&Named::NodeLabel(name("PERSON"))]),
            Err(Unnamed::Taken {
                number: 0x8000,
                name: name("Person"),
            })
        );
        let catalog = catalog.learn([&Named::Property(name("age"))]).unwrap();
        assert_eq!(
            catalog.property(&name("age")),
            Some(PropertyId::new(0x8001))
        );
        assert_eq!(
            catalog.property(&name("Age")),
            Some(PropertyId::new(0x8000))
        );
    }

    #[test]
    fn a_catalog_has_indexes_of_the_labels_it_gave() {
        let catalog = Catalog::default()
            .call(7, &Named::NodeLabel(name("Mine")))
            .unwrap()
            .learn([&Named::NodeLabel(name("Person"))])
            .unwrap();
        let age = PropertyId::new(1);
        let mine = (catalog.node_label(&name("Mine")).unwrap(), age);
        assert_eq!(
            catalog.index(&name("i"), mine, Sharing::Many),
            Err(Unindexed::Foreign(7))
        );
        let person = (catalog.node_label(&name("Person")).unwrap(), age);
        let (mut catalog, id) = catalog.index(&name("i"), person, Sharing::Many).unwrap();
        for phase in [Phase::Ready, Phase::Leaving, Phase::Gone] {
            let next = catalog.advance(id, phase).unwrap();
            assert!(next.version() > catalog.version(), "a newer one");
            assert_eq!(next.indexes().get(id).unwrap().phase(), phase);
            assert_eq!(Catalog::decode(&next.encode().unwrap()), Ok(next.clone()));
            assert_eq!(next.advance(id, phase), Ok(next.clone()), "it is there");
            catalog = next;
        }
        assert_eq!(catalog.advance(id, Phase::Leaving), Ok(catalog.clone()));
        let untimely = Unindexed::Untimely(name("i"));
        assert_eq!(catalog.advance(id, Phase::Ready), Err(untimely));
        let last = catalog.forget(id).unwrap();
        assert!(last.version() > catalog.version(), "a newer one");
        assert_eq!(last.indexes().get(id), None);
        assert_eq!(last.forget(id), Err(Unindexed::Missing(id)));
    }

    #[test]
    fn a_stretch_of_an_index_that_is_not_seen_is_none() {
        let names = [
            Named::NodeLabel(name("Person")),
            Named::Property(name("Age")),
        ];
        let catalog = Catalog::default().learn(&names).unwrap();
        let person = catalog.node_label(&name("Person")).unwrap();
        let age = (person, catalog.property(&name("Age")).unwrap());
        let (catalog, id) = catalog.index(&name("i"), age, Sharing::Many).unwrap();
        let (_, stretch) = catalog.stretches(id, &[]).pop().unwrap();
        assert!(catalog.indexes().of(&stretch).is_some());
        let nodes = |right| Permit::new(Selected::Nodes(name("Person")), right);
        let see = nodes(Right::See);
        let read = nodes(Right::Read(Extent::All));
        for (permits, is_there) in [(vec![see.clone(), read], true), (vec![see], false)] {
            let allowed: Allowed = permits.into_iter().collect();
            let seen = catalog.seen(&catalog.visible(&allowed), None);
            assert_eq!(
                seen.indexes().of(&stretch).is_some(),
                is_there,
                "{allowed:?}"
            );
        }
    }

    #[test]
    fn an_index_of_words_shows_only_what_may_be_read() {
        let names = ["says", "owner", "rank"].map(|property| Named::Property(name(property)));
        let catalog = Catalog::default().learn(&names).unwrap();
        let catalog = catalog.learn([&Named::NodeLabel(name("note"))]).unwrap();
        let note = catalog.node_label(&name("note")).unwrap();
        let [says, owner, rank] =
            ["says", "owner", "rank"].map(|property| catalog.property(&name(property)).unwrap());
        let by = By::from(says).keeping([owner, rank]).unwrap();
        let indexed = catalog.index(&name("i"), (note, by), Finds::Words);
        let (made, id) = indexed.unwrap();
        let nodes = |right| Permit::new(Selected::Nodes(name("note")), right);
        let read = |property| nodes(Right::Read(Extent::Property(name(property))));
        let see = || nodes(Right::See);
        for (permits, beside) in [
            (
                vec![see(), nodes(Right::Read(Extent::All))],
                Some(vec![owner, rank]),
            ),
            (vec![see(), read("says"), read("rank")], Some(vec![rank])),
            (vec![see(), read("rank")], None),
            (vec![read("says")], None),
        ] {
            let allowed: Allowed = permits.into_iter().collect();
            let seen = made.seen(&made.visible(&allowed), None);
            let index = seen.indexes().get(id);
            let shown = index.map(|index| index.by().beside().to_vec());
            assert_eq!(shown, beside, "{allowed:?}");
        }
    }

    /// A catalog with the tables `a` and `b`, and what they are.
    fn two_tables() -> (Catalog, [Rows; 2]) {
        let (one, a) = done(&Catalog::default(), "CREATE TABLE a (x INTEGER, y INTEGER)");
        let (both, b) = done(&one, "CREATE TABLE b (x INTEGER PRIMARY KEY)");
        (both, [a, b])
    }

    #[test]
    fn a_key_comes_after_its_index_and_goes_with_it() {
        let (both, [a, _]) = two_tables();
        let key = "ALTER TABLE a ADD CONSTRAINT k UNIQUE (x)";
        let (bare, _) = indexed(&both, "other", a, "y");
        assert_eq!(begun(&bare, key).0, Err(Undeclared::Unkept(name("a"))));
        let (with, its) = indexed(&bare, "k", a, "x");
        assert_eq!(with.sharing(its), Some(Sharing::One));
        let bound = begun(&with, key).0.unwrap();
        assert_eq!(bound.table(a).unwrap().keys().len(), 1);
        assert_eq!(bound.leaving(a), []);
        let without = begun(&bound, "ALTER TABLE a DROP CONSTRAINT k").0.unwrap();
        assert_eq!(without.leaving(a), [its]);
    }

    #[test]
    fn a_catalog_concerns_whoever_knows_what_it_changed() {
        let (older, [a, b]) = two_tables();
        let after = |sql| {
            let (newer, rows) = done(&older, sql);
            (newer.concerns(&older), older.has(rows))
        };
        assert!(!older.concerns(&older));
        let wider = "ALTER TABLE a ADD COLUMN z INTEGER";
        assert_eq!(after(wider), (true, true));
        assert_eq!(after("CREATE TABLE c (x INTEGER)"), (false, false));
        let referring = "CREATE TABLE c (x INTEGER REFERENCES b)";
        assert_eq!(after(referring), (true, false), "it has a say in `b`");
        let between = "CREATE EDGE TABLE c (FROM a TO b)";
        assert_eq!(after(between), (true, false), "it goes from `a`");
        for rows in [a, b] {
            assert!(indexed(&older, "i", rows, "x").0.concerns(&older));
        }
        let (more, c) = done(&older, "CREATE TABLE c (x INTEGER)");
        assert!(!indexed(&more, "i", c, "x").0.concerns(&older));
    }

    #[test]
    fn an_index_left_half_built_is_the_one_to_go_on_with() {
        let person = Named::NodeLabel(name("Person"));
        let catalog = Catalog::default().learn([&person]).unwrap();
        let label = catalog.node_label(&name("Person")).unwrap();
        let [age, size] = [1, 2].map(|number| (label, PropertyId::new(number)));
        let i = name("i");
        let (begun, id) = catalog.index(&i, age, Sharing::Many).unwrap();
        assert!(matches!(begun.building(id), Ok(Some(_))));
        assert_eq!(begun.index(&i, age, Sharing::Many), Ok((begun.clone(), id)));
        let named = Err(Unindexed::Named(i.clone()));
        assert_eq!(begun.index(&i, size, Sharing::Many), named);
        assert_eq!(begun.index(&i, age, Sharing::One), named);
        assert_eq!(begun.index_called(&i, Some(Sharing::Many.into())), Some(id));
        assert_eq!(begun.index_called(&i, None), Some(id));
        assert_eq!(begun.index_called(&i, Some(Sharing::One.into())), None);
        assert_eq!(begun.index_called(&name("j"), None), None);

        let ready = begun.advance(id, Phase::Ready).unwrap();
        assert!(matches!(ready.building(id), Ok(None)));
        assert_eq!(ready.index(&i, age, Sharing::Many), named);
        let leaving = ready.advance(id, Phase::Leaving).unwrap();
        let untimely = leaving.building(id).unwrap_err();
        assert_eq!(untimely, Unindexed::Untimely(i.clone()));
        assert_eq!(leaving.index(&i, age, Sharing::Many), named);
        for held in [&ready, &leaving] {
            let unnamed = held.unname(id).unwrap();
            assert_eq!(unnamed.indexes().get(id).unwrap().phase(), Phase::Leaving);
            assert_eq!(unnamed.index_called(&i, None), None);
            let (again, other) = unnamed.index(&i, age, Sharing::Many).unwrap();
            assert_eq!(again.index_called(&i, None), Some(other));
            assert_ne!(other, id);
        }
        let missing = catalog.building(id).unwrap_err();
        assert_eq!(missing, Unindexed::Missing(id));
        assert_eq!(
            catalog.advance(id, Phase::Ready),
            Err(Unindexed::Missing(id))
        );
    }

    #[test]
    fn other_bytes_are_no_catalog() {
        let labels = |entries: &[(u16, &str)]| {
            let mut bytes = 1_u64.to_le_bytes().to_vec();
            // The last number that was given.
            bytes.extend_from_slice(&0xFFFE_u16.to_le_bytes());
            bytes.extend_from_slice(&u32::try_from(entries.len()).unwrap().to_le_bytes());
            for (number, name) in entries {
                bytes.extend_from_slice(&number.to_le_bytes());
                oleaph_codec::put_bytes(&mut bytes, name.as_bytes()).unwrap();
            }
            // No edge labels, no properties, no index was ever made, no
            // tables, no sequences, no layouts, no columns, no comments, no
            // views, no enumerated types.
            bytes.extend_from_slice(&[0; 56]);
            Catalog::decode(&bytes).map(|catalog| catalog.node_labels().count())
        };
        assert_eq!(labels(&[(1, "a"), (2, "b"), (0xFFFE, "c")]), Ok(3));
        for (entries, why) in [
            ([(2, "a"), (1, "b")], "out of order"),
            ([(1, "a"), (1, "b")], "a number twice"),
            ([(1, "a"), (2, "A")], "a label twice but for case"),
            ([(1, "a"), (2, "")], "no name"),
            ([(1, "a"), (0xFFFF, "b")], "the graph's own number"),
        ] {
            assert_eq!(labels(&entries), Err(DecodeError::Invalid), "{why}");
        }
        assert_eq!(Catalog::decode(&[0; 71]), Err(DecodeError::Trailing));
        assert_eq!(Catalog::decode(&[0; 69]), Err(DecodeError::Truncated));
    }
}
