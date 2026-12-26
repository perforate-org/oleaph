//! What a namespace declares of the vertices or the edges that carry a label.
//!
//! A label that is declared is a table with columns, which say what is kept
//! under some properties. Whoever changes something that carries the label
//! keeps to that, in whichever language, once the partition it is in is
//! [marked](super::mark::Mark) (`specs/tables`); what was there before is
//! looked through before the table is settled.

pub(crate) mod alteration;
pub(crate) mod condition;
pub(crate) mod key;
pub(crate) mod naming;
pub(crate) mod preset;
pub(crate) mod reference;
pub(crate) mod rules;
pub(crate) mod source;

use std::collections::{BTreeMap, BTreeSet};

use lara_graph::{EdgeLabel, NodeLabel};
use leaph_gql::Value;
use leaph_gql::ast::{Expr, ValueType};
use leaph_gql_eval::store::NotStored;
use oleaph_codec::{DecodeError, Reader};
use oleaph_data::PropertyId;

use self::alteration::Alteration;
use self::condition::Condition;
use self::key::{Key, Rank};
use self::preset::{Filling, Giving, Mint, Preset, Sequence};
use self::reference::Reference;
use self::source::Source;
use super::by::By;
use super::fixed::Fixed;
use super::index::Carriers;
use super::layout::{Layout, Unlaid};
use super::mark::Mark;
use super::name::Name;
use super::visible::Visible;

/// What the rows of a table are.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[expect(clippy::exhaustive_enums, reason = "a graph has nothing else")]
pub enum Rows {
    /// The vertices that carry a label.
    Nodes(NodeLabel),
    /// The edges that do.
    Edges(EdgeLabel),
}

impl Rows {
    /// What an index of them is of.
    #[must_use]
    pub const fn carriers(self) -> Carriers {
        match self {
            Self::Nodes(label) => Carriers::Nodes(label),
            Self::Edges(label) => Carriers::Edges(label),
        }
    }

    /// Those that `carriers` are, whichever end tells them.
    #[must_use]
    pub const fn under(carriers: Carriers) -> Self {
        match carriers {
            Carriers::Nodes(label) => Self::Nodes(label),
            Carriers::Edges(label) | Carriers::EdgesAt(_, label) => Self::Edges(label),
        }
    }

    /// Whether `carriers` are these, or they as an end tells them.
    pub(super) fn are(self, carriers: Carriers) -> bool {
        Self::under(carriers) == self
    }

    pub(super) const fn number(self) -> u16 {
        match self {
            Self::Nodes(label) => label.id(),
            Self::Edges(label) => label.id(),
        }
    }

    const fn tag(self) -> u8 {
        match self {
            Self::Nodes(_) => 0,
            Self::Edges(_) => 1,
        }
    }

    const fn of(tag: u8, number: u16) -> Option<Self> {
        match tag {
            0 => Some(Self::Nodes(NodeLabel::new(number))),
            1 => Some(Self::Edges(EdgeLabel::new(number))),
            _ => None,
        }
    }

    /// Whether they are `visible`.
    fn are_seen(self, visible: &Visible) -> bool {
        match self {
            Self::Nodes(label) => visible.has_nodes(label),
            Self::Edges(label) => visible.has_edges(label),
        }
    }

    /// Whether what they have under each property of `by` is `visible`.
    fn show(self, visible: &Visible, by: &By) -> bool {
        by.properties()
            .all(|property| self.are_shown(visible, property))
    }

    /// Whether what they have under `property` is `visible`.
    fn are_shown(self, visible: &Visible, property: PropertyId) -> bool {
        match self {
            Self::Nodes(label) => visible.node_shows(&[label], property),
            Self::Edges(label) => visible.edge_shows(label, property),
        }
    }
}

/// Whether there has to be a value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[expect(clippy::exhaustive_enums, reason = "there is no third")]
pub enum Need {
    /// There may be none.
    Optional,
    /// There is one in each row.
    Required,
}

/// Where a graph keeps the values of a column.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[expect(clippy::exhaustive_enums, reason = "there is no third")]
pub enum Storage {
    /// In the record of the row, with its other properties.
    Record,
    /// With the vertex itself, or with the edge itself, where all that it has
    /// fits in there.
    Inline,
}

/// What a table does about a property that it has no column for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[expect(clippy::exhaustive_enums, reason = "there is no third")]
pub enum Openness {
    /// It is kept as in any graph.
    Open,
    /// It is refused, unless another table of the row has a column for it.
    Strict,
}

/// What becomes of an edge when one of its ends leaves the table it is to
/// be in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[expect(clippy::exhaustive_enums, reason = "there is no third")]
pub enum Orphan {
    /// It stays, so the end may not leave.
    Holds,
    /// It goes as well.
    Goes,
}

/// What each row of a table keeps under a property.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Column {
    property: PropertyId,
    /// The type of the values, whatever they are written as.
    kind: Source<ValueType>,
    need: Need,
    storage: Storage,
    /// What a row has that says nothing of it.
    preset: Option<Preset>,
}

impl Column {
    /// The column for `property`, optional and without more to it.
    pub(crate) const fn new(property: PropertyId, kind: Source<ValueType>) -> Self {
        Self {
            property,
            kind,
            need: Need::Optional,
            storage: Storage::Record,
            preset: None,
        }
    }

    /// It, where a row needs a value as `need` says.
    pub(crate) fn needed(self, need: Need) -> Self {
        Self { need, ..self }
    }

    /// The same, where each row has something.
    #[must_use]
    pub fn required(&self) -> Self {
        self.clone().needed(Need::Required)
    }

    /// It, whose values are of `kind`.
    pub(crate) fn of_kind(self, kind: Source<ValueType>) -> Self {
        Self { kind, ..self }
    }

    /// It, whose values are kept as `storage` says.
    pub(crate) fn stored_in(self, storage: Storage) -> Self {
        Self { storage, ..self }
    }

    /// Where its values are kept.
    pub(crate) const fn storage(&self) -> Storage {
        self.storage
    }

    /// It, where a row has `preset` that says nothing of it.
    pub(crate) fn preset_to(self, preset: Option<Preset>) -> Self {
        Self { preset, ..self }
    }

    /// What the values are kept under.
    #[must_use]
    pub const fn property(&self) -> PropertyId {
        self.property
    }

    /// The type of the values.
    #[must_use]
    pub fn kind(&self) -> &ValueType {
        &self.kind
    }

    /// Whether each row has a value.
    #[must_use]
    pub const fn need(&self) -> Need {
        self.need
    }

    /// What a row has that says nothing of it.
    #[must_use]
    pub fn filling(&self) -> Option<Filling<'_>> {
        self.preset.as_ref().map(Preset::filling)
    }

    /// How its values would lie with what they are of; `None` for those that take more
    /// bytes or fewer by what they are.
    pub(crate) fn lies(&self) -> Option<(PropertyId, Fixed)> {
        Some((self.property, self.kind.fixed()?))
    }

    /// What it keeps where `value` is written.
    fn stored(&self, value: Value) -> Result<Value, NotStored> {
        self.kind.stored(value)
    }

    /// What it keeps of `value`, which was written when it was of another type.
    fn converted(&self, value: Value) -> Result<Value, NotStored> {
        self.kind.converted(value)
    }

    /// What a row that says nothing of it computes for it, unless that is
    /// [made](Self::mint) for the row.
    pub(crate) fn preset(&self) -> Option<&Expr> {
        if let Some(Preset::Source(preset)) = &self.preset {
            Some(preset)
        } else {
            None
        }
    }

    /// What is made for a row of the table of `rows` that says nothing of it.
    pub(crate) fn mint(&self, rows: Rows) -> Option<Mint> {
        if let Some(Preset::Uuid(uuids)) = self.preset {
            Some(Mint::Uuid(uuids))
        } else {
            self.sequence(rows).map(Mint::Number)
        }
    }

    /// What numbers the rows of the table of `rows`, if this does.
    #[must_use]
    pub const fn sequence(&self, rows: Rows) -> Option<Sequence> {
        if let Some(Preset::Number { since, .. }) = self.preset {
            Some(Sequence::new((rows, self.property), &self.kind, since))
        } else {
            None
        }
    }

    /// The whole number that it keeps where `value` is, if that is one.
    #[expect(
        clippy::wildcard_enum_match_arm,
        reason = "no other value is a whole number of a type that columns have"
    )]
    pub(crate) fn number(&self, value: &[u8]) -> Option<i64> {
        match self.stored(Value::from_binary_bytes(value).ok()?).ok()? {
            Value::Int16(number) => Some(number.into()),
            Value::Int32(number) => Some(number.into()),
            Value::Int64(number) => Some(number),
            _ => None,
        }
    }

    /// Whether a row may say what is to be in it.
    pub(crate) const fn giving(&self) -> Giving {
        if let Some(Preset::Number { giving, .. }) = self.preset {
            giving
        } else {
            Giving::Free
        }
    }

    /// It, as it comes with the catalog of `mark`.
    fn begun(self, mark: Mark) -> Self {
        let preset = self.preset.map(|preset| preset.begun(mark));
        Self { preset, ..self }
    }

    fn encode(&self, out: &mut Vec<u8>) -> std::io::Result<()> {
        out.extend_from_slice(&self.property.get().to_le_bytes());
        self.kind.encode(out)?;
        out.push(match self.need {
            Need::Optional => 0,
            Need::Required => 1,
        });
        out.push(match self.storage {
            Storage::Record => 0,
            Storage::Inline => 1,
        });
        out.push(u8::from(self.preset.is_some()));
        self.preset.iter().try_for_each(|preset| preset.encode(out))
    }

    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            property: PropertyId::new(reader.read()?),
            kind: Source::decode(reader)?,
            need: choice(reader, [Need::Optional, Need::Required])?,
            storage: choice(reader, [Storage::Record, Storage::Inline])?,
            preset: if choice(reader, [false, true])? {
                Some(Preset::decode(reader)?)
            } else {
                None
            },
        })
    }
}

/// How far a table has come.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    /// Whoever writes keeps to it, and what was there before is still to be
    /// looked through.
    Declared,
    /// As [`Self::Declared`], for this column alone.
    Widened(PropertyId),
    /// As [`Self::Declared`], for what this column says now that it did not
    /// say before.
    Altered(PropertyId),
    /// As [`Self::Declared`], for the last of its references alone.
    Referring,
    /// As [`Self::Declared`], for the last of its conditions alone.
    Requiring,
    /// All rows are as it says.
    Settled,
    /// Nothing gets its label any more, so that it can go when nothing has
    /// it.
    Leaving,
}

/// A label, declared.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Table {
    /// In the order they were declared.
    columns: Vec<Column>,
    /// What tells rows apart, no two called the same.
    keys: Vec<Key>,
    /// What says which rows of tables its rows name.
    references: Vec<Reference>,
    /// What each of its rows meets.
    conditions: Vec<Condition>,
    openness: Openness,
    /// The labels that an edge goes from and to, one pair of these. None
    /// for vertices.
    ends: Vec<(NodeLabel, NodeLabel)>,
    orphan: Orphan,
    stage: Stage,
    /// The mark of the catalog that began what it is at or, when it is
    /// settled, came through. A table that is gone may come again: whoever
    /// is still at the first one tells it from the other by this.
    since: Mark,
}

impl Table {
    /// One with `columns`, `keys` that tell its rows apart, open to more, whose
    /// rows are vertices.
    pub(crate) const fn new(columns: Vec<Column>, keys: Vec<Key>) -> Self {
        Self {
            columns,
            keys,
            references: Vec::new(),
            conditions: Vec::new(),
            openness: Openness::Open,
            ends: Vec::new(),
            orphan: Orphan::Holds,
            stage: Stage::Declared,
            since: Mark::NONE,
        }
    }

    /// It, about other properties as `openness` says.
    pub(crate) fn opened(self, openness: Openness) -> Self {
        Self { openness, ..self }
    }

    /// It, of edges between `ends`, which do as `orphan` says.
    pub(crate) fn between(self, ends: Vec<(NodeLabel, NodeLabel)>, orphan: Orphan) -> Self {
        Self {
            ends,
            orphan,
            ..self
        }
    }

    /// It, a table of `rows`, as it is to whoever sees what is `visible`.
    fn seen(&self, rows: Rows, visible: &Visible) -> Self {
        let mut seen = self.clone();
        seen.columns
            .retain(|column| rows.are_shown(visible, column.property));
        seen.keys.retain(|key| rows.show(visible, key.by()));
        seen.references.retain(|reference| {
            let named = Rows::Nodes(reference.to());
            rows.show(visible, reference.by()) && named.show(visible, reference.key())
        });
        // What a condition says tells of each column that it reads.
        seen.conditions.retain(|condition| {
            let mut reads = condition.says().properties();
            reads.all(|property| rows.are_shown(visible, property))
        });
        seen.ends
            .retain(|(from, to)| visible.has_nodes(*from) && visible.has_nodes(*to));
        seen
    }

    /// Its columns, in the order they were declared.
    #[must_use]
    pub fn columns(&self) -> &[Column] {
        &self.columns
    }

    /// How what its edges have lies with them, by the columns that are to be
    /// there; `None` when none is.
    pub(crate) fn layout(&self) -> Result<Option<Layout>, Unlaid> {
        let columns = self.columns.iter();
        let columns = columns.filter(|column| column.storage == Storage::Inline);
        Layout::of(columns.map(Column::lies))
    }

    /// What tells rows apart, in the order it was declared.
    #[must_use]
    pub fn keys(&self) -> &[Key] {
        &self.keys
    }

    /// The key that says which row is meant.
    #[must_use]
    pub fn primary(&self) -> Option<&Key> {
        self.keys.iter().find(|key| key.rank() == Rank::Primary)
    }

    /// The key called `name`.
    #[must_use]
    pub fn key(&self, name: &Name) -> Option<&Key> {
        self.keys.iter().find(|key| key.name() == name)
    }

    /// Whether each row has something in every column of `by`.
    fn needs(&self, by: &By) -> bool {
        by.properties().all(|property| {
            let column = self.column(property);
            column.is_some_and(|column| column.need == Need::Required)
        })
    }

    /// The labels that an edge goes from and to, one pair of these.
    #[must_use]
    pub fn ends(&self) -> &[(NodeLabel, NodeLabel)] {
        &self.ends
    }

    /// What becomes of an edge when an end of it leaves.
    #[must_use]
    pub const fn orphan(&self) -> Orphan {
        self.orphan
    }

    /// Whether what it says holds, but for a column, a reference or a condition
    /// that is only coming, and it is not on its way out.
    const fn is_standing(&self) -> bool {
        matches!(
            self.stage,
            Stage::Settled | Stage::Widened(_) | Stage::Referring | Stage::Requiring
        )
    }

    /// The column for `property`.
    pub(crate) fn column(&self, property: PropertyId) -> Option<&Column> {
        self.columns
            .iter()
            .find(|column| column.property == property)
    }

    /// Whether it was declared and never held of each row.
    #[must_use]
    pub fn is_begun(&self) -> bool {
        self.stage == Stage::Declared
    }

    /// Whether all that it says holds of each row.
    #[must_use]
    pub fn is_settled(&self) -> bool {
        self.stage == Stage::Settled
    }

    /// Whether nothing gets its label any more.
    pub(crate) fn is_leaving(&self) -> bool {
        self.stage == Stage::Leaving
    }

    /// The mark of the catalog that began what it is at.
    #[must_use]
    pub const fn since(&self) -> Mark {
        self.since
    }

    /// Whether what it is at may still come to nothing, and leave what
    /// was there before as it was: all of it, or `property` alone.
    pub(crate) fn is_new(&self, property: PropertyId) -> bool {
        self.stage == Stage::Declared || self.stage == Stage::Widened(property)
    }

    /// The columns that rows may lack only since they were there before those
    /// were declared.
    pub(crate) fn new_columns(&self) -> impl Iterator<Item = &Column> {
        let columns = self.columns.iter();
        columns.filter(|column| self.is_new(column.property))
    }

    /// The column whose values may be of the type that it had before.
    pub(super) fn altered(&self) -> Option<&Column> {
        if let Stage::Altered(property) = self.stage {
            self.column(property)
        } else {
            None
        }
    }

    /// The columns of `key` that a row may have nothing in, which goes for no
    /// primary key.
    pub fn lax(&self, key: &Key) -> impl Iterator<Item = &Column> {
        let columns = self.columns.iter();
        let is_primary = key.rank() == Rank::Primary;
        columns.filter(move |column| {
            is_primary && column.need == Need::Optional && key.by().has(column.property)
        })
    }

    /// Whether an edge may go between vertices of these labels.
    fn joins(&self, from: &[NodeLabel], to: &[NodeLabel]) -> bool {
        let is_between = |(source, target): &(NodeLabel, NodeLabel)| {
            from.contains(source) && to.contains(target)
        };
        self.ends.is_empty() || self.ends.iter().any(is_between)
    }

    /// The labels that the ends of an edge may be there for.
    pub(super) fn anchors(&self) -> impl Iterator<Item = NodeLabel> {
        self.ends.iter().flat_map(|(from, to)| [*from, *to])
    }

    fn encode(&self, out: &mut Vec<u8>) -> std::io::Result<()> {
        match self.stage {
            Stage::Declared => out.push(0),
            Stage::Widened(property) => {
                out.push(1);
                out.extend_from_slice(&property.get().to_le_bytes());
            }
            Stage::Settled => out.push(2),
            Stage::Leaving => out.push(3),
            Stage::Referring => out.push(4),
            Stage::Altered(property) => {
                out.push(5);
                out.extend_from_slice(&property.get().to_le_bytes());
            }
            Stage::Requiring => out.push(6),
        }
        out.extend_from_slice(&self.since.encode());
        out.push(match self.openness {
            Openness::Open => 0,
            Openness::Strict => 1,
        });
        out.push(match self.orphan {
            Orphan::Holds => 0,
            Orphan::Goes => 1,
        });
        put_len(out, self.keys.len())?;
        self.keys.iter().try_for_each(|key| key.encode(out))?;
        put_len(out, self.references.len())?;
        let mut references = self.references.iter();
        references.try_for_each(|reference| reference.encode(out))?;
        put_len(out, self.conditions.len())?;
        let mut conditions = self.conditions.iter();
        conditions.try_for_each(|condition| condition.encode(out))?;
        put_len(out, self.ends.len())?;
        for end in self.ends.iter().flat_map(|(from, to)| [from, to]) {
            out.extend_from_slice(&end.id().to_le_bytes());
        }
        put_len(out, self.columns.len())?;
        for column in &self.columns {
            column.encode(out)?;
        }
        Ok(())
    }

    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let stage = match reader.read::<u8>()? {
            0 => Stage::Declared,
            1 => Stage::Widened(PropertyId::new(reader.read()?)),
            2 => Stage::Settled,
            3 => Stage::Leaving,
            4 => Stage::Referring,
            5 => Stage::Altered(PropertyId::new(reader.read()?)),
            6 => Stage::Requiring,
            _ => return Err(DecodeError::Invalid),
        };
        let since = Mark::read(reader)?;
        let openness = choice(reader, [Openness::Open, Openness::Strict])?;
        let orphan = choice(reader, [Orphan::Holds, Orphan::Goes])?;
        let keys = (0..reader.read::<u32>()?).map(|_| Key::decode(reader));
        let keys = keys.collect::<Result<_, _>>()?;
        let references = (0..reader.read::<u32>()?).map(|_| Reference::decode(reader));
        let references = references.collect::<Result<_, _>>()?;
        let conditions = (0..reader.read::<u32>()?).map(|_| Condition::decode(reader));
        let conditions = conditions.collect::<Result<_, _>>()?;
        let ends = (0..reader.read::<u32>()?).map(|_| {
            let ends = (reader.read()?, reader.read()?);
            Ok((NodeLabel::new(ends.0), NodeLabel::new(ends.1)))
        });
        let ends = ends.collect::<Result<_, DecodeError>>()?;
        let columns = (0..reader.read::<u32>()?).map(|_| Column::decode(reader));
        Ok(Self {
            columns: columns.collect::<Result<_, _>>()?,
            keys,
            references,
            conditions,
            openness,
            ends,
            orphan,
            stage,
            since,
        })
    }

    /// It, whose rows name others by each of `references`.
    pub(crate) fn referring(self, references: Vec<Reference>) -> Self {
        Self { references, ..self }
    }

    /// How its rows name others, in the order that was declared.
    #[must_use]
    pub fn references(&self) -> &[Reference] {
        &self.references
    }

    /// It, whose rows meet each of `conditions`.
    pub(crate) fn requiring(self, conditions: Vec<Condition>) -> Self {
        Self { conditions, ..self }
    }

    /// What each of its rows meets, in the order that was declared.
    #[must_use]
    pub fn conditions(&self) -> &[Condition] {
        &self.conditions
    }

    /// Those that rows which were there before may not meet, each with its place
    /// among all.
    pub(crate) fn unmet(&self) -> impl Iterator<Item = (usize, &Condition)> {
        let last = self.conditions.len().saturating_sub(1);
        let is_so = move |(place, condition): &(usize, &Condition)| match self.stage {
            Stage::Declared => true,
            Stage::Widened(property) | Stage::Altered(property) => condition.says().has(property),
            Stage::Requiring => *place == last,
            Stage::Settled | Stage::Leaving | Stage::Referring => false,
        };
        self.conditions.iter().enumerate().filter(is_so)
    }

    /// Those that rows which were there before are still to be held against, each
    /// with its place among all.
    pub(crate) fn unproven(&self) -> impl Iterator<Item = (usize, &Reference)> {
        let last = self.references.len().saturating_sub(1);
        let is_so = move |(place, reference): &(usize, &Reference)| match self.stage {
            Stage::Declared => true,
            Stage::Widened(property) => reference.by().has(property),
            Stage::Referring => *place == last,
            Stage::Settled | Stage::Leaving | Stage::Altered(_) | Stage::Requiring => false,
        };
        self.references.iter().enumerate().filter(is_so)
    }

    /// Whether it has something called `name` that rows are to keep to.
    pub(super) fn has(&self, name: &Name) -> bool {
        let mut references = self.references.iter();
        self.key(name).is_some()
            || references.any(|reference| reference.name() == name)
            || self.condition(name).is_some()
    }

    /// The condition called `name`.
    fn condition(&self, name: &Name) -> Option<&Condition> {
        let mut conditions = self.conditions.iter();
        conditions.find(|condition| condition.name() == name)
    }

    /// Whether it has a key of the columns `by`.
    fn is_told_by(&self, by: &By) -> bool {
        self.keys.iter().any(|key| key.by().has_all_of(by))
    }
}

/// Why the tables do not change. They are as they were.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Undeclared {
    /// The label is declared.
    #[error("there is a table called {0}")]
    Exists(Name),
    /// It is not.
    #[error("there is no table called {0}")]
    Missing(Name),
    /// The table has that column.
    #[error("the table has a column called {0}")]
    ColumnExists(Name),
    /// It has none of that name.
    #[error("the table has no column called {0}")]
    NoColumn(Name),
    /// It has a key or an index of that name.
    #[error("the table has a constraint called {0}")]
    KeyExists(Name),
    /// It has no key of that name.
    #[error("the table has no constraint called {0}")]
    NoKey(Name),
    /// Rows of a table name some of it by the reference of this name, which needs
    /// what is to go.
    #[error("the constraint {1} needs that")]
    Referred(Rows, Name),
    /// What rows are to name others by has no key of theirs to be held against.
    #[error("the constraint {0} is not to a key of a table that there is")]
    Unreferred(Name),
    /// It has one already that says which row is meant.
    #[error("the table {0} has a primary key")]
    Keyed(Name),
    /// A row may have nothing in a column of what is to say which row is meant.
    #[error("a primary key is of columns that are NOT NULL, which the table {0} has others among")]
    Nullable(Name),
    /// There is no index that sees to what a key says.
    #[error("no index has the rows of the table {0} by that key")]
    Unkept(Name),
    /// The index sees to it that two rows of the table do not have the same.
    #[error("the table {0} needs that index")]
    Kept(Name),
    /// Someone declares or drops something of it, or began to.
    #[error("the table {0} is still being changed: try again, or drop what was begun")]
    Busy(Name),
    /// Edges are to go from or to its rows.
    #[error("the edges of the table {0} go between rows of this one")]
    Needed(Name),
    /// Something carries the label of a table that was to go.
    #[error("the table {0} is not empty")]
    Occupied(Name),
    /// How the edges of the table have their properties with them stays as it
    /// is from the first on.
    #[error("the edges of the table {0} have other columns stored inline already")]
    Laid(Name),
    /// The columns that are to be with the edges do not go there.
    #[error("{0}")]
    Unlaid(#[from] Unlaid),
    /// The program that numbers the label itself puts it on vertices and
    /// edges without a word to any table.
    #[error("the label {0} is one that a program numbered: no table can be made of it")]
    Foreign(u16),
}

/// What is declared of a new column, or of several.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[expect(clippy::exhaustive_structs, reason = "it says all that there is")]
pub struct More {
    /// The keys that they are.
    pub keys: Vec<Key>,
    /// How they name rows of tables.
    pub references: Vec<Reference>,
    /// What rows meet by them.
    pub conditions: Vec<Condition>,
}

/// What is to become of a table (`specs/tables`).
#[derive(Debug, Clone, Copy)]
pub(super) enum Step<'a> {
    /// There is to be this one.
    Declare(&'a Table),
    /// It is to have this column as well, which goes by the name, and what is
    /// declared of it.
    Widen(&'a Column, &'a More, &'a Name),
    /// It is to be without the column for this property, which goes by the
    /// name.
    Narrow(PropertyId, &'a Name),
    /// It has this key as well, which an index sees to already.
    Bind(&'a Key),
    /// One of its columns, which goes by the name, is to be another.
    Alter(&'a Alteration, &'a Name),
    /// Its rows name others by this as well.
    Refer(&'a Reference),
    /// Its rows meet this as well.
    Require(&'a Condition),
    /// It is to be without the key, the reference or the condition of this name.
    Unbind(&'a Name),
    /// Nothing is to get its label any more.
    Leave,
    /// What it began by this mark came through, or came to nothing where it
    /// was to go.
    Settle(Mark),
    /// It goes: what it began by this mark is that nothing has its label, or
    /// never came to hold.
    Remove(Mark),
}

/// The tables of a namespace.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Tables {
    held: BTreeMap<Rows, Table>,
}

impl Tables {
    /// The table of `rows`.
    #[must_use]
    pub fn get(&self, rows: Rows) -> Option<&Table> {
        self.held.get(&rows)
    }

    /// Each table.
    pub(crate) fn iter(&self) -> impl Iterator<Item = (Rows, &Table)> {
        self.held.iter().map(|(rows, table)| (*rows, table))
    }

    /// What vertices are to have with them, by the columns of their tables.
    pub(super) fn columns_of_nodes(&self) -> impl Iterator<Item = (PropertyId, Fixed)> {
        let tables = self.iter();
        let tables = tables.filter(|(rows, _)| matches!(rows, Rows::Nodes(_)));
        let columns = tables.flat_map(|(_, table)| &table.columns);
        let inline = columns.filter(|column| column.storage == Storage::Inline);
        inline.filter_map(Column::lies)
    }

    /// Each that holds.
    pub(super) fn standing(&self) -> impl Iterator<Item = (Rows, &Table)> {
        self.iter().filter(|(_, table)| table.is_standing())
    }

    /// Whether whoever changes a vertex is to know all of it. Edges with ends
    /// that a table names go between vertices of tables too.
    pub(crate) fn are_of_nodes(&self) -> bool {
        let mut rows = self.held.keys();
        rows.any(|rows| matches!(rows, Rows::Nodes(_)))
    }

    /// Whether whoever changes an edge of `label` is to know all of it.
    pub(crate) fn are_of_edges(&self, label: EdgeLabel) -> bool {
        self.held.contains_key(&Rows::Edges(label))
    }

    /// What becomes of an edge of `label` when an end of it leaves.
    pub(crate) fn orphans(&self, label: EdgeLabel) -> Orphan {
        let table = self.get(Rows::Edges(label));
        table.map_or(Orphan::Holds, |table| table.orphan)
    }

    /// The tables of edges that may go from or to a vertex for carrying one
    /// of `labels`.
    pub(crate) fn anchored(
        &self,
        labels: &[NodeLabel],
    ) -> impl Iterator<Item = (EdgeLabel, &Table)> {
        self.iter().filter_map(|(rows, table)| match rows {
            Rows::Edges(label) if table.anchors().any(|anchor| labels.contains(&anchor)) => {
                Some((label, table))
            }
            Rows::Edges(_) | Rows::Nodes(_) => None,
        })
    }

    /// These after `step` of the table of `rows`, which is called `name`, in
    /// the catalog of `mark`.
    pub(super) fn after(
        &self,
        rows: Rows,
        step: Step<'_>,
        (name, mark): (&Name, Mark),
    ) -> Result<Self, Undeclared> {
        match step {
            Step::Declare(table) => self.declare(rows, table, (name, mark)),
            Step::Widen(column, more, called) => {
                self.widen(rows, (column, more), (name, called, mark))
            }
            Step::Narrow(property, called) => self.narrow(rows, property, (name, called, mark)),
            Step::Alter(alteration, called) => self.alter(rows, alteration, (name, called, mark)),
            Step::Bind(key) => self.bind(rows, key, name),
            Step::Refer(reference) => self.refer(rows, reference, (name, mark)),
            Step::Require(condition) => self.require(rows, condition, (name, mark)),
            Step::Unbind(key) => self.unbind(rows, key, (name, mark)),
            Step::Leave => self.leaving(rows, (name, mark)),
            Step::Settle(since) => self.settled(rows, (name, since)),
            Step::Remove(since) => self.without(rows, (name, since)),
        }
    }

    /// These with `table` for `rows`, called `name`: they alone, when it
    /// was declared so before and never settled.
    fn declare(
        &self,
        rows: Rows,
        table: &Table,
        (name, since): (&Name, Mark),
    ) -> Result<Self, Undeclared> {
        let columns = || table.columns.iter().cloned();
        let begun = |by| Table {
            since: by,
            columns: columns().map(|column| column.begun(by)).collect(),
            ..table.clone()
        };
        match self.held.get(&rows) {
            Some(held) if *held == begun(held.since) => Ok(self.clone()),
            Some(held) if held.stage == Stage::Declared => Err(Undeclared::Busy(name.clone())),
            Some(_) => Err(Undeclared::Exists(name.clone())),
            None => {
                self.has_keys(rows, table, &table.references)?;
                Ok(self.having(rows, begun(since)))
            }
        }
    }

    /// These with `column` and `more` of it in the table of `rows` as well: they
    /// alone, when it was added so before and never settled.
    fn widen(
        &self,
        rows: Rows,
        (column, more): (&Column, &More),
        (table, name, since): (&Name, &Name, Mark),
    ) -> Result<Self, Undeclared> {
        let held = self.held.get(&rows);
        let held = held.ok_or_else(|| Undeclared::Missing(table.clone()))?;
        let property = column.property;
        let there = held.column(property);
        let begun = |by| column.clone().begun(by);
        let More {
            keys,
            references,
            conditions,
        } = more;
        let is_kept = |key| held.keys.contains(key);
        let is_referring = |reference| held.references.contains(reference);
        if held.stage == Stage::Widened(property)
            && there == Some(&begun(held.since))
            && keys.iter().all(is_kept)
            && references.iter().all(is_referring)
            && conditions.iter().all(|one| held.conditions.contains(one))
        {
            return Ok(self.clone());
        }
        if !held.is_settled() {
            return Err(Undeclared::Busy(table.clone()));
        }
        if there.is_some() {
            return Err(Undeclared::ColumnExists(name.clone()));
        }
        let names = keys.iter().map(Key::name);
        let names = names.chain(references.iter().map(Reference::name));
        let mut names = names.chain(conditions.iter().map(Condition::name));
        if let Some(taken) = names.find(|one| held.has(one)) {
            return Err(Undeclared::KeyExists(taken.clone()));
        }
        let mut wider = held.clone();
        wider.keys.extend_from_slice(keys);
        self.has_keys(rows, &wider, references)?;
        wider.references.extend_from_slice(references);
        wider.conditions.extend_from_slice(conditions);
        wider.columns.push(begun(since));
        wider.stage = Stage::Widened(property);
        wider.since = since;
        Ok(self.having(rows, wider))
    }

    /// These without the column for `property` in the table of `rows`: what
    /// rows have there stays theirs.
    fn narrow(
        &self,
        rows: Rows,
        property: PropertyId,
        (table, name, since): (&Name, &Name, Mark),
    ) -> Result<Self, Undeclared> {
        let held = self.held.get(&rows);
        let held = held.ok_or_else(|| Undeclared::Missing(table.clone()))?;
        if held.column(property).is_none() {
            return Err(Undeclared::NoColumn(name.clone()));
        }
        self.is_unneeded(rows, |key| key.by().has(property))?;
        let mut narrower = held.clone();
        narrower
            .columns
            .retain(|column| column.property != property);
        narrower.keys.retain(|key| !key.by().has(property));
        let stays = |reference: &Reference| !reference.by().has(property);
        narrower.references.retain(stays);
        let stands = |condition: &Condition| !condition.says().has(property);
        narrower.conditions.retain(stands);
        narrower.since = since;
        narrower.stage = match held.stage {
            Stage::Settled => Stage::Settled,
            Stage::Widened(widened) if widened == property => Stage::Settled,
            Stage::Declared
            | Stage::Widened(_)
            | Stage::Altered(_)
            | Stage::Referring
            | Stage::Requiring
            | Stage::Leaving => {
                return Err(Undeclared::Busy(table.clone()));
            }
        };
        Ok(self.having(rows, narrower))
    }

    /// These with a column of the table of `rows` as `alteration` has it, which
    /// the rows there are may still have to be looked through for: they alone,
    /// when it is so already.
    ///
    /// One that asks no more of a row than the rows are known to keep to holds
    /// at once. So it takes back one that never came to hold.
    fn alter(
        &self,
        rows: Rows,
        alteration: &Alteration,
        (table, name, since): (&Name, &Name, Mark),
    ) -> Result<Self, Undeclared> {
        let held = self.held.get(&rows);
        let held = held.ok_or_else(|| Undeclared::Missing(table.clone()))?;
        let (before, after) = (alteration.before(), alteration.after());
        let property = after.property;
        let there = held.column(property);
        let there = there.ok_or_else(|| Undeclared::NoColumn(name.clone()))?;
        let is_begun = held.stage == Stage::Altered(property);
        if there == after {
            return Ok(self.clone());
        }
        if there != before || !(held.is_settled() || is_begun) {
            return Err(Undeclared::Busy(table.clone()));
        }
        let is_keyed = held.primary().is_some_and(|key| key.by().has(property));
        if after.need == Need::Optional && is_keyed {
            return Err(Undeclared::Nullable(table.clone()));
        }
        let is_retyped = after.kind != there.kind;
        if is_retyped {
            self.is_unnamed(rows, property)?;
        }
        let is_with_edge = there.storage == Storage::Inline && matches!(rows, Rows::Edges(_));
        if is_with_edge && (is_retyped || after.need != there.need) {
            return Err(Undeclared::Laid(table.clone()));
        }
        let is_sure = !is_begun && there.need == Need::Required;
        let mut altered = held.clone();
        altered.stage = if is_retyped || (after.need == Need::Required && !is_sure) {
            Stage::Altered(property)
        } else {
            Stage::Settled
        };
        let mut columns = altered.columns.iter_mut();
        if let Some(column) = columns.find(|column| column.property == property) {
            column.clone_from(after);
        }
        for condition in &mut altered.conditions {
            let mut others = alteration.conditions().iter();
            if let Some(other) = others.find(|other| other.name() == condition.name()) {
                condition.clone_from(other);
            }
        }
        altered.since = since;
        Ok(self.having(rows, altered))
    }

    /// Nothing, unless some rows name others by the property that the rows of
    /// `rows` keep in the column for `property`, on either side.
    fn is_unnamed(&self, rows: Rows, property: PropertyId) -> Result<(), Undeclared> {
        let mut references = self.references();
        let is_by = |(naming, reference): &(Rows, &Reference)| {
            let is_own = *naming == rows && reference.by().has(property);
            let is_named = Rows::Nodes(reference.to()) == rows && reference.key().has(property);
            is_own || is_named
        };
        let found = references.find(is_by);
        found.map_or(Ok(()), |(naming, reference)| {
            Err(Undeclared::Referred(naming, reference.name().clone()))
        })
    }

    /// These with `key` of the table of `rows`, called `name`, as well: they
    /// alone, when it has it.
    fn bind(&self, rows: Rows, key: &Key, name: &Name) -> Result<Self, Undeclared> {
        let held = self.settled_one(rows, name)?;
        if held.key(key.name()) == Some(key) {
            return Ok(self.clone());
        }
        if held.has(key.name()) {
            return Err(Undeclared::KeyExists(key.name().clone()));
        }
        if key.rank() == Rank::Primary {
            if held.primary().is_some() {
                return Err(Undeclared::Keyed(name.clone()));
            }
            if !held.needs(key.by()) {
                return Err(Undeclared::Nullable(name.clone()));
            }
        }
        let mut bound = held.clone();
        bound.keys.push(key.clone());
        Ok(self.having(rows, bound))
    }

    /// These without the key, the reference or the condition called `key` of the
    /// table of `rows`, called `name`.
    fn unbind(
        &self,
        rows: Rows,
        key: &Name,
        (name, since): (&Name, Mark),
    ) -> Result<Self, Undeclared> {
        let without = self.unrefer(rows, key, (name, since));
        let without = without.or_else(|| self.unrequire(rows, key, (name, since)));
        if let Some(without) = without {
            return without;
        }
        let held = self.settled_one(rows, name)?;
        if held.key(key).is_none() {
            return Err(Undeclared::NoKey(key.clone()));
        }
        self.is_unneeded(rows, |other| other.name() == key)?;
        let mut fewer = held.clone();
        fewer.keys.retain(|other| other.name() != key);
        fewer.since = since;
        Ok(self.having(rows, fewer))
    }

    /// The table of `rows`, called `name`, if it is at nothing.
    fn settled_one(&self, rows: Rows, name: &Name) -> Result<&Table, Undeclared> {
        let held = self.held.get(&rows);
        let held = held.ok_or_else(|| Undeclared::Missing(name.clone()))?;
        let settled = held.is_settled().then_some(held);
        settled.ok_or_else(|| Undeclared::Busy(name.clone()))
    }

    /// These, in which the table of `rows`, called `name`, is on its way out
    /// from `since` on: they alone, when it is already.
    fn leaving(&self, rows: Rows, (name, since): (&Name, Mark)) -> Result<Self, Undeclared> {
        let held = self.held.get(&rows);
        let mut table = held
            .ok_or_else(|| Undeclared::Missing(name.clone()))?
            .clone();
        match table.stage {
            Stage::Leaving => return Ok(self.clone()),
            Stage::Declared
            | Stage::Widened(_)
            | Stage::Altered(_)
            | Stage::Referring
            | Stage::Requiring => {
                return Err(Undeclared::Busy(name.clone()));
            }
            Stage::Settled => {}
        }
        table.stage = Stage::Leaving;
        table.since = since;
        Ok(self.having(rows, table))
    }

    /// These, in which the table of `rows`, called `name`, holds, which it
    /// is on its way to since `since`: they alone, when it came through.
    fn settled(&self, rows: Rows, (name, since): (&Name, Mark)) -> Result<Self, Undeclared> {
        let mut table = self.since(rows, (name, since))?.clone();
        table.stage = Stage::Settled;
        Ok(self.having(rows, table))
    }

    /// The table of `rows`, called `name`, if it is still at what it began by
    /// `since`.
    fn since(&self, rows: Rows, (name, since): (&Name, Mark)) -> Result<&Table, Undeclared> {
        let held = self.held.get(&rows);
        let held = held.ok_or_else(|| Undeclared::Missing(name.clone()))?;
        let is_so = held.since == since;
        is_so
            .then_some(held)
            .ok_or_else(|| Undeclared::Busy(name.clone()))
    }

    /// These without the table of `rows`, called `name`, which is on its way
    /// out since `since` or never came to hold.
    fn without(&self, rows: Rows, (name, since): (&Name, Mark)) -> Result<Self, Undeclared> {
        match self.since(rows, (name, since))?.stage {
            Stage::Declared | Stage::Leaving => {}
            Stage::Widened(_)
            | Stage::Altered(_)
            | Stage::Referring
            | Stage::Requiring
            | Stage::Settled => {
                return Err(Undeclared::Busy(name.clone()));
            }
        }
        let mut fewer = self.clone();
        let _table = fewer.held.remove(&rows);
        Ok(fewer)
    }

    fn having(&self, rows: Rows, table: Table) -> Self {
        let mut held = self.held.clone();
        let _before = held.insert(rows, table);
        Self { held }
    }

    /// Those of `rows` alone.
    pub(crate) fn only(&self, rows: impl Fn(Rows) -> bool) -> Self {
        let held = self.iter().filter(|(of, _)| rows(*of));
        Self {
            held: held.map(|(of, table)| (of, table.clone())).collect(),
        }
    }

    /// These, as they are to whoever sees what is `visible`.
    pub(super) fn seen(&self, visible: &Visible) -> Self {
        let held = self.iter().filter(|(rows, _)| rows.are_seen(visible));
        Self {
            held: held
                .map(|(rows, table)| (rows, table.seen(rows, visible)))
                .collect(),
        }
    }

    /// The numbers that they speak of: labels of vertices, and properties.
    pub(super) fn spoken(&self) -> (BTreeSet<NodeLabel>, BTreeSet<PropertyId>) {
        let anchors = self.held.values().flat_map(Table::anchors);
        let references = self.held.values().flat_map(|table| &table.references);
        let columns = self.held.values().flat_map(|table| &table.columns);
        (
            anchors
                .chain(references.clone().map(Reference::to))
                .collect(),
            columns
                .map(|column| column.property)
                .chain(references.flat_map(|reference| reference.key().properties()))
                .collect(),
        )
    }

    /// Appends `count u32 | (rows u8 | label u16 | stage u8 (property u16)? |
    /// since u64 | openness u8 | orphan u8 | keys u32 (name | rank u8 | by)* |
    /// references u32 (reference)* | conditions u32 (condition)* |
    /// ends u32 (from u16 | to u16)* | columns u32 (property u16 | type | need u8 |
    /// storage u8 | has_preset u8 (preset)?)*)*`, the rows ascending.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> std::io::Result<()> {
        put_len(out, self.held.len())?;
        for (rows, table) in self.iter() {
            out.push(rows.tag());
            out.extend_from_slice(&rows.number().to_le_bytes());
            table.encode(out)?;
        }
        Ok(())
    }

    /// Takes what [`Self::encode`] appended off the front of `reader`.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let mut tables = Self::default();
        for _ in 0..reader.read::<u32>()? {
            let rows = Rows::of(reader.read()?, reader.read()?).ok_or(DecodeError::Invalid)?;
            let last = tables.held.last_key_value();
            if last.is_some_and(|(last, _)| *last >= rows) {
                return Err(DecodeError::Invalid);
            }
            let _none = tables.held.insert(rows, Table::decode(reader)?);
        }
        Ok(tables)
    }

    /// Each way in which rows name others, and the rows that do.
    pub(crate) fn references(&self) -> impl Iterator<Item = (Rows, &Reference)> {
        self.iter().flat_map(|(rows, table)| {
            let references = table.references.iter();
            references.map(move |reference| (rows, reference))
        })
    }

    /// The reference that is called `name` in the table of `rows`.
    pub(crate) fn reference(&self, rows: Rows, name: &Name) -> Option<&Reference> {
        let mut references = self.get(rows)?.references.iter();
        references.find(|reference| reference.name() == name)
    }

    /// Whether any rows name others.
    pub(crate) fn are_referring(&self) -> bool {
        self.references().next().is_some()
    }

    /// How the rows of another table than that of `to` name some of its rows, if
    /// any do.
    pub(crate) fn referring_to(&self, to: NodeLabel) -> Option<(Rows, &Reference)> {
        let mut others = self.references();
        others.find(|(rows, reference)| *rows != Rows::Nodes(to) && reference.to() == to)
    }

    /// Nothing, unless rows are named by what the table of `rows` has less of as
    /// `goes` says of its keys, and no key as good is left.
    fn is_unneeded(&self, rows: Rows, goes: impl Fn(&Key) -> bool) -> Result<(), Undeclared> {
        let Rows::Nodes(label) = rows else {
            return Ok(());
        };
        let keys = self.get(rows).into_iter().flat_map(Table::keys);
        let stays: Vec<_> = keys.filter(|key| !goes(key)).map(Key::by).collect();
        let lacks = |reference: &Reference| {
            reference.to() == label && !stays.iter().any(|by| by.has_all_of(reference.key()))
        };
        let lost = self.references().find(|(_, reference)| lacks(reference));
        lost.map_or(Ok(()), |(naming, reference)| {
            Err(Undeclared::Referred(naming, reference.name().clone()))
        })
    }

    /// Nothing, if each of the `references` of rows with the keys `own`, those of
    /// `rows`, is to a key that there is.
    fn has_keys(
        &self,
        rows: Rows,
        table: &Table,
        references: &[Reference],
    ) -> Result<(), Undeclared> {
        for reference in references {
            let to = Rows::Nodes(reference.to());
            let target = if to == rows {
                Some(table)
            } else {
                self.get(to)
            };
            let is_there = target.is_some_and(|target| {
                (to == rows || target.is_standing()) && target.is_told_by(reference.key())
            });
            if !is_there {
                return Err(Undeclared::Unreferred(reference.name().clone()));
            }
        }
        Ok(())
    }

    /// These with `reference` in the table of `rows`, called `name`, as well, from
    /// `since` on: they alone, when that was begun so before and is not settled.
    fn refer(
        &self,
        rows: Rows,
        reference: &Reference,
        (name, since): (&Name, Mark),
    ) -> Result<Self, Undeclared> {
        let held = self.held.get(&rows);
        let held = held.ok_or_else(|| Undeclared::Missing(name.clone()))?;
        if held.stage == Stage::Referring && held.references.last() == Some(reference) {
            return Ok(self.clone());
        }
        if !held.is_settled() {
            return Err(Undeclared::Busy(name.clone()));
        }
        if held.has(reference.name()) {
            return Err(Undeclared::KeyExists(reference.name().clone()));
        }
        self.has_keys(rows, held, std::slice::from_ref(reference))?;
        let mut referring = held.clone();
        referring.references.push(reference.clone());
        referring.stage = Stage::Referring;
        referring.since = since;
        Ok(self.having(rows, referring))
    }

    /// These without the reference called `reference` of the table of `rows`,
    /// called `name`, if there is one, also when it never came to hold.
    fn unrefer(
        &self,
        rows: Rows,
        reference: &Name,
        (name, since): (&Name, Mark),
    ) -> Option<Result<Self, Undeclared>> {
        let held = self.held.get(&rows)?;
        let _there = self.reference(rows, reference)?;
        let last = held.references.last().map(Reference::name);
        let is_coming = held.stage == Stage::Referring && last == Some(reference);
        if !(held.is_settled() || is_coming) {
            return Some(Err(Undeclared::Busy(name.clone())));
        }
        let mut fewer = held.clone();
        fewer.references.retain(|other| other.name() != reference);
        fewer.stage = Stage::Settled;
        fewer.since = since;
        Some(Ok(self.having(rows, fewer)))
    }

    /// These with `condition` in the table of `rows`, called `name`, as well, from
    /// `since` on: they alone, when that was begun so before and is not settled.
    fn require(
        &self,
        rows: Rows,
        condition: &Condition,
        (name, since): (&Name, Mark),
    ) -> Result<Self, Undeclared> {
        let held = self.held.get(&rows);
        let held = held.ok_or_else(|| Undeclared::Missing(name.clone()))?;
        if held.stage == Stage::Requiring && held.conditions.last() == Some(condition) {
            return Ok(self.clone());
        }
        if !held.is_settled() {
            return Err(Undeclared::Busy(name.clone()));
        }
        if held.has(condition.name()) {
            return Err(Undeclared::KeyExists(condition.name().clone()));
        }
        let mut requiring = held.clone();
        requiring.conditions.push(condition.clone());
        requiring.stage = Stage::Requiring;
        requiring.since = since;
        Ok(self.having(rows, requiring))
    }

    /// These without the condition called `condition` of the table of `rows`,
    /// called `name`, if there is one, also when it never came to hold.
    fn unrequire(
        &self,
        rows: Rows,
        condition: &Name,
        (name, since): (&Name, Mark),
    ) -> Option<Result<Self, Undeclared>> {
        let held = self.held.get(&rows)?;
        let _there = held.condition(condition)?;
        let last = held.conditions.last().map(Condition::name);
        let is_coming = held.stage == Stage::Requiring && last == Some(condition);
        if !(held.is_settled() || is_coming) {
            return Some(Err(Undeclared::Busy(name.clone())));
        }
        let mut fewer = held.clone();
        fewer.conditions.retain(|other| other.name() != condition);
        fewer.stage = Stage::Settled;
        fewer.since = since;
        Some(Ok(self.having(rows, fewer)))
    }
}

/// The one of `all` whose place is the next byte.
fn choice<const N: usize, T: Copy>(reader: &mut Reader<'_>, all: [T; N]) -> Result<T, DecodeError> {
    let at = usize::from(reader.read::<u8>()?);
    all.get(at).copied().ok_or(DecodeError::Invalid)
}

fn put_len(out: &mut Vec<u8>, len: usize) -> std::io::Result<()> {
    let len = u32::try_from(len).map_err(std::io::Error::other)?;
    out.extend_from_slice(&len.to_le_bytes());
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use std::collections::BTreeSet;

    use lara_graph::EdgeLabel;
    use leaph_gql::Value;
    use oleaph_codec::Reader;

    use super::{Column, Orphan, Rows, Sequence, Stage, Table, Tables, Undeclared};
    use crate::catalog::Catalog;
    use crate::catalog::by::By;
    use crate::catalog::index::{IndexId, Phase, Sharing};
    use crate::catalog::mark::Mark;
    use crate::catalog::name::Name;
    use crate::catalog::permit::{Allowed, Extent, Permit, Right, Selected};
    use crate::parsed::{Parsed, Unfit};
    use crate::{Definition, TableChange, Text};

    const PERSON: &str = "CREATE TABLE person (id INTEGER PRIMARY KEY, name TEXT NOT NULL UNIQUE, \
                          age SMALLINT DEFAULT 18)";
    const KNOWS: &str = "CREATE EDGE TABLE knows (FROM person TO person, since DATE) \
                         ON DELETE CASCADE STRICT";

    fn name(text: &str) -> Name {
        Name::new(text).unwrap()
    }

    /// What `sql` changes, and `catalog` with the names that it needs.
    fn defined(catalog: &Catalog, sql: &str) -> (TableChange, Catalog) {
        let Err(Unfit::Defining(defining)) = Parsed::of(Text::sql(sql)) else {
            panic!("{sql} declares nothing");
        };
        let definition = Definition::of(&defining, catalog).unwrap();
        let named = catalog.learn(&definition.names().unwrap()).unwrap();
        let piece = definition.pieces().next().unwrap();
        (piece.change(&named).unwrap(), named)
    }

    /// `catalog` once `sql` is begun, and what it is of.
    fn begun(catalog: &Catalog, sql: &str) -> (Result<Catalog, Undeclared>, Rows) {
        let (change, catalog) = defined(catalog, sql);
        match change {
            TableChange::Make(rows, table, _) => (catalog.declare(rows, &table), rows),
            TableChange::Widen(rows, column, more, _) => {
                (catalog.widen(rows, &column, &more), rows)
            }
            TableChange::Require(rows, condition) => (catalog.require(rows, &condition), rows),
            TableChange::Refer(rows, reference) => (catalog.refer(rows, &reference), rows),
            TableChange::Narrow(rows, column, ..) => {
                (catalog.narrow(rows, column.property()), rows)
            }
            TableChange::Alter(rows, alteration) => (catalog.alter(rows, &alteration), rows),
            TableChange::Bind(rows, key) => (catalog.bind(rows, &key), rows),
            TableChange::Unbind(rows, name, ..) => (catalog.unbind(rows, &name), rows),
            TableChange::Drop(rows, ..) => (catalog.leave(rows), rows),
            TableChange::Index(_) | TableChange::Astray(..) => panic!("{sql} is of nothing"),
        }
    }

    fn since(catalog: &Catalog, rows: Rows) -> Mark {
        catalog.table(rows).unwrap().since()
    }

    /// `catalog` once `sql` is carried out.
    pub(crate) fn done(catalog: &Catalog, sql: &str) -> (Catalog, Rows) {
        let (begun, rows) = begun(catalog, sql);
        let begun = begun.unwrap();
        (begun.settle(rows, since(&begun, rows)).unwrap(), rows)
    }

    /// The first column of the table of `rows` in `catalog`.
    fn first(catalog: &Catalog, rows: Rows) -> &Column {
        catalog.table(rows).unwrap().columns().first().unwrap()
    }

    #[test]
    fn edges_have_the_columns_with_them_that_they_had_first() {
        let (people, _) = done(&Catalog::default(), PERSON);
        let met = "CREATE EDGE TABLE met (FROM person TO person, day DATE STORAGE INLINE)";
        let (met, rows) = done(&people, met);
        let more = "ALTER TABLE met ADD COLUMN no INTEGER STORAGE INLINE";
        let refused = Undeclared::Laid(met.called(rows));
        assert_eq!(begun(&met, more).0, Err(refused));
        // They still have one that went, for it to come again.
        let (gone, _) = begun(&met, "ALTER TABLE met DROP COLUMN day");
        let again = "ALTER TABLE met ADD COLUMN day DATE STORAGE INLINE";
        assert!(begun(&gone.unwrap(), again).0.is_ok());
    }

    #[test]
    fn a_column_that_numbers_rows_has_numbers_of_its_own() {
        let mut names = BTreeSet::new();
        let mut catalog = Catalog::default();
        for (table, kind, ahead) in [("a", "SMALLSERIAL", 1), ("b", "SERIAL", 1024)] {
            let sql = format!("CREATE TABLE {table} (id {kind}, no BIGSERIAL)");
            let (declared, rows) = done(&catalog, &sql);
            catalog = declared;
            let column = first(&catalog, rows);
            let sequence = column.sequence(rows).unwrap();
            assert_eq!(sequence.ahead(), ahead, "{kind}");
            let of = (rows, column.property());
            let own = Sequence::new(of, &column.kind, since(&catalog, rows));
            assert_eq!(sequence, own, "it begins with its table");
            assert!(catalog.has_sequence(&sequence.name()), "{kind}");
            assert!(names.insert(sequence.name()), "{kind}");
        }
        assert!(!catalog.has_sequence(&[]), "none is called so");
    }

    #[test]
    fn a_column_tells_which_number_is_the_greatest() {
        for kind in ["SMALLINT", "INTEGER", "BIGINT"] {
            let sql = format!("CREATE TABLE a (id {kind})");
            let (catalog, rows) = done(&Catalog::default(), &sql);
            let number = |value: Value| {
                let bytes = value.to_binary_bytes().unwrap();
                first(&catalog, rows).number(&bytes)
            };
            assert_eq!(number(Value::Int64(7)), Some(7), "{kind}");
            assert_eq!(number(Value::Bool(true)), None, "{kind}");
        }
        let (catalog, rows) = done(&Catalog::default(), "CREATE TABLE a (id TEXT)");
        let text = Value::Text("7".to_owned()).to_binary_bytes().unwrap();
        assert_eq!(first(&catalog, rows).number(&text), None);
    }

    /// `catalog` with an index that is ready, of the column `property` of
    /// `rows`.
    fn indexed(catalog: &Catalog, called: &str, rows: Rows, property: &str) -> (Catalog, IndexId) {
        let by = (rows.carriers(), catalog.property(&name(property)).unwrap());
        let (building, id) = catalog.index(&name(called), by, Sharing::One).unwrap();
        (building.advance(id, Phase::Ready).unwrap(), id)
    }

    fn label(rows: Rows) -> EdgeLabel {
        let Rows::Edges(label) = rows else {
            panic!("{rows:?} are vertices");
        };
        label
    }

    fn phase(catalog: &Catalog, id: IndexId) -> Phase {
        catalog.indexes().get(id).unwrap().phase()
    }

    #[test]
    fn tables_come_back_as_they_were_kept() {
        let (person, nodes) = done(&Catalog::default(), PERSON);
        let (both, edges) = done(&person, KNOWS);
        let (wider, _) = begun(
            &both,
            "ALTER TABLE person ADD COLUMN mail TEXT DEFAULT 'none'",
        );
        let wider = wider.unwrap();
        let (leaving, _) = begun(&both, "DROP TABLE knows");
        let (declared, _) = begun(&person, KNOWS);
        let [declared, leaving] = [declared, leaving].map(Result::unwrap);
        for catalog in [&declared, &person, &both, &wider, &leaving] {
            let bytes = catalog.encode().unwrap();
            assert_eq!(Catalog::decode(&bytes).as_ref(), Ok(catalog));
        }
        let table = both.table(nodes).unwrap();
        assert_eq!(table.columns().len(), 3);
        let key = table.primary().unwrap();
        assert_eq!(key.by().alone(), both.property(&name("id")));
        assert_eq!(both.tables().orphans(label(edges)), Orphan::Goes);
        for cut in [
            vec![1],
            vec![1, 0, 0, 0, 2, 0, 0],
            vec![1, 0, 0, 0, 0, 0, 0, 4],
        ] {
            assert!(Tables::decode(&mut Reader::new(&cut)).is_err(), "{cut:?}");
        }
    }

    #[test]
    fn a_table_shows_the_columns_that_are_seen() {
        let (first, nodes) = done(&Catalog::default(), PERSON);
        let (both, edges) = done(&first, KNOWS);
        let see = |of: &Selected| Permit::new(of.clone(), Right::See);
        let read = |of: &Selected, property| {
            let property = Extent::Property(name(property));
            Permit::new(of.clone(), Right::Read(property))
        };
        let person = Selected::Nodes(name("person"));
        let knows = Selected::Edges(name("knows"));
        let columns = |permits: &[Permit]| {
            let allowed: Allowed = permits.iter().cloned().collect();
            let seen = both.seen(&both.visible(&allowed));
            [nodes, edges].map(|rows| {
                let columns = seen.table(rows)?.columns().iter();
                let properties = columns.map(Column::property);
                Some(properties.collect::<Vec<_>>())
            })
        };
        let numbers = |names: &[&str]| {
            let numbers = names.iter().map(|it| both.property(&name(it)).unwrap());
            Some(numbers.collect::<Vec<_>>())
        };
        assert_eq!(columns(&[read(&person, "age")]), [None, None]);
        let some = [see(&person), read(&person, "age")];
        assert_eq!(columns(&some), [numbers(&["age"]), None]);
        let of_edges = [see(&knows), read(&knows, "since")];
        assert_eq!(columns(&of_edges), [None, numbers(&["since"])]);
        assert_eq!(columns(&[see(&knows)]), [None, numbers(&[])]);
    }

    #[test]
    fn a_key_or_a_reference_is_seen_with_all_that_it_is_of() {
        let shop = "CREATE TABLE shop (town TEXT, no INTEGER, PRIMARY KEY (town, no))";
        let (before, _) = done(&Catalog::default(), shop);
        let sale = "CREATE TABLE sale (town TEXT, shop INTEGER, \
                    FOREIGN KEY (town, shop) REFERENCES shop (town, no))";
        let (all, sales) = done(&before, sale);
        let shops = Rows::Nodes(all.node_label(&name("shop")).unwrap());
        let of = |table: &str| Selected::Nodes(name(table));
        let whole = ["shop", "sale"].map(|table| Permit::new(of(table), Right::See));
        let read = [
            ("shop", "town"),
            ("shop", "no"),
            ("sale", "town"),
            ("sale", "shop"),
        ];
        let read = read.map(|(table, column)| {
            let column = Extent::Property(name(column));
            Permit::new(of(table), Right::Read(column))
        });
        let told = |but: Option<usize>| {
            let read = read.iter().enumerate();
            let read = read.filter(|(at, _)| Some(*at) != but).map(|(_, one)| one);
            let allowed: Allowed = whole.iter().chain(read).cloned().collect();
            let seen = all.seen(&all.visible(&allowed));
            let references = seen.table(sales).unwrap().references().len();
            (seen.table(shops).unwrap().keys().len(), references)
        };
        assert_eq!(told(None), (1, 1));
        let less = [0, 1, 2, 3].map(|but| told(Some(but)));
        assert_eq!(less, [(0, 0), (0, 0), (1, 0), (1, 0)]);
    }

    #[test]
    fn a_condition_says_another_thing_only_of_another_type() {
        let sql = "CREATE TABLE sale (price INTEGER, cost INTEGER, no INTEGER, \
                   CHECK (price > 0), CHECK (price > cost))";
        let (all, _) = done(&Catalog::default(), sql);
        let altered = |how: &str| {
            let (change, _) = defined(&all, &format!("ALTER TABLE sale ALTER COLUMN {how}"));
            let TableChange::Alter(_, alteration) = change else {
                panic!("{change:?} alters nothing");
            };
            alteration.conditions().len()
        };
        assert_eq!(altered("price SET NOT NULL"), 0);
        assert_eq!(altered("no TYPE BIGINT"), 0);
        assert_eq!(altered("cost TYPE BIGINT"), 1);
        assert_eq!(altered("price TYPE BIGINT"), 2);
    }

    #[test]
    fn a_condition_is_seen_with_all_that_it_reads() {
        let sql = "CREATE TABLE sale (price INTEGER, cost INTEGER, \
                   CHECK (price > 0), CHECK (price > cost))";
        let (all, sales) = done(&Catalog::default(), sql);
        let of = || Selected::Nodes(name("sale"));
        let told = |read: &[&str]| {
            let read = read.iter().map(|column| {
                let column = Extent::Property(name(column));
                Permit::new(of(), Right::Read(column))
            });
            let whole = std::iter::once(Permit::new(of(), Right::See));
            let allowed: Allowed = whole.chain(read).collect();
            let seen = all.seen(&all.visible(&allowed));
            let conditions = seen.table(sales).unwrap().conditions().iter();
            let written = conditions.map(|condition| condition.says().written().to_owned());
            written.collect::<Vec<_>>()
        };
        assert_eq!(told(&["price", "cost"]).len(), 2);
        let less = told(&["price"]);
        assert!(
            less.len() == 1 && !less.concat().contains("cost"),
            "{less:?}"
        );
        assert!(told(&["cost"]).is_empty());
    }

    #[test]
    fn the_edges_of_a_table_go_between_labels_that_are_seen() {
        let (person, _) = done(&Catalog::default(), PERSON);
        let (pet, _) = done(&person, "CREATE TABLE pet (name TEXT)");
        let owns = "CREATE EDGE TABLE owns (FROM person TO pet)";
        let (all, owns) = done(&pet, owns);
        let nodes = |label| Selected::Nodes(name(label));
        for (seen, count) in [
            (vec!["person", "pet"], 1),
            (vec!["person"], 0),
            (vec!["pet"], 0),
        ] {
            let of = seen.iter().map(|label| nodes(label));
            let of = of.chain([Selected::Edges(name("owns"))]);
            let allowed: Allowed = of.map(|of| Permit::new(of, Right::See)).collect();
            let shown = all.seen(&all.visible(&allowed));
            assert_eq!(shown.table(owns).unwrap().ends().len(), count, "{seen:?}");
        }
    }

    #[test]
    fn a_table_is_declared_once() {
        let (begun_once, rows) = begun(&Catalog::default(), PERSON);
        let begun_once = begun_once.unwrap();
        assert!(begun_once.table(rows).unwrap().is_begun());
        // Whoever declares the same goes on with it.
        let (again, _) = begun(&begun_once, PERSON);
        assert_eq!(again.as_ref(), Ok(&begun_once));
        let other = "CREATE TABLE person (id INTEGER)";
        let person = || name("person");
        assert_eq!(begun(&begun_once, other).0, Err(Undeclared::Busy(person())));
        let settled = begun_once.settle(rows, since(&begun_once, rows)).unwrap();
        assert_eq!(
            settled.settle(rows, since(&begun_once, rows)),
            Ok(settled.clone())
        );
        assert!(settled.mark() > begun_once.mark(), "writers hear of it");
        assert!(settled.version() > begun_once.version(), "and everyone");
        assert!(!settled.table(rows).unwrap().is_begun());
        assert_eq!(begun(&settled, PERSON).0, Err(Undeclared::Exists(person())));
        let edges = "CREATE EDGE TABLE person (FROM person TO person)";
        assert_eq!(begun(&settled, edges).0, Err(Undeclared::Exists(person())));
        let foreign = settled
            .call(7, &crate::Named::NodeLabel(name("mine")))
            .unwrap();
        let mine = "CREATE TABLE mine (id INTEGER)";
        assert_eq!(begun(&foreign, mine).0, Err(Undeclared::Foreign(7)));
    }

    #[test]
    fn what_was_seen_for_a_table_that_was_taken_back_says_nothing_of_the_next() {
        let (first, rows) = begun(&Catalog::default(), PERSON);
        let first = first.unwrap();
        let gone = first.undeclare(rows, since(&first, rows)).unwrap();
        assert_eq!(gone.table(rows), None);
        let (second, _) = begun(&gone, PERSON);
        let second = second.unwrap();
        let busy = Err(Undeclared::Busy(name("person")));
        assert_eq!(second.settle(rows, since(&first, rows)), busy);
        assert_eq!(second.undeclare(rows, since(&first, rows)), busy);
        // Nor does it of one that was to go, stayed and is to go again.
        let settled = second.settle(rows, since(&second, rows)).unwrap();
        assert_eq!(settled.undeclare(rows, since(&settled, rows)), busy);
        let leaving = settled.leave(rows).unwrap();
        assert_eq!(leaving.leave(rows), Ok(leaving.clone()));
        let stays = leaving.settle(rows, since(&leaving, rows)).unwrap();
        assert_eq!(stays.undeclare(rows, since(&leaving, rows)), busy);
        let again = stays.leave(rows).unwrap();
        assert_eq!(again.undeclare(rows, since(&leaving, rows)), busy);
        assert!(again.undeclare(rows, since(&again, rows)).is_ok());
    }

    #[test]
    fn a_table_gets_a_column_at_a_time() {
        let (settled, rows) = done(&Catalog::default(), PERSON);
        let add = "ALTER TABLE person ADD COLUMN mail TEXT";
        let (wider, _) = begun(&settled, add);
        let wider = wider.unwrap();
        let mail = wider.property(&name("mail")).unwrap();
        assert_eq!(wider.table(rows).unwrap().stage, Stage::Widened(mail));
        assert_eq!(begun(&wider, add).0, Ok(wider.clone()));
        let busy = Err(Undeclared::Busy(name("person")));
        for sql in [
            "ALTER TABLE person ADD COLUMN mail INTEGER",
            "ALTER TABLE person ADD COLUMN phone TEXT",
            "ALTER TABLE person DROP COLUMN age",
            "DROP TABLE person",
        ] {
            assert_eq!(begun(&wider, sql).0, busy, "{sql}");
        }
        let settled_wider = wider.settle(rows, since(&wider, rows)).unwrap();
        let exists = Err(Undeclared::ColumnExists(name("mail")));
        assert_eq!(begun(&settled_wider, add).0, exists);
        // It may be given up before it holds.
        let (narrow, _) = begun(&wider, "ALTER TABLE person DROP COLUMN mail");
        let narrow = narrow.unwrap();
        assert!(narrow.table(rows).unwrap().is_settled());
        assert_ne!(since(&narrow, rows), since(&wider, rows));
        let no_column = Err(Undeclared::NoColumn(name("mail")));
        assert_eq!(narrow.narrow(rows, mail), no_column);
        let missing = Err(Undeclared::Missing(name("knows")));
        let learnt = narrow
            .learn([&crate::Named::EdgeLabel(name("knows"))])
            .unwrap();
        let knows = Rows::Edges(learnt.edge_label(&name("knows")).unwrap());
        assert_eq!(learnt.narrow(knows, mail), missing);
        assert_eq!(learnt.leave(knows), missing);
        assert_eq!(learnt.settle(knows, Mark::default()), missing);
    }

    #[test]
    fn a_table_gets_a_condition_at_a_time() {
        let sql = "CREATE TABLE item (no INTEGER, price INTEGER CHECK (price > 0), CHECK (no > 1))";
        let (coming, rows) = begun(&Catalog::default(), sql);
        let coming = coming.unwrap();
        let unmet = |catalog: &Catalog| {
            let table = catalog.table(rows).unwrap();
            table.unmet().map(|(place, _)| place).collect::<Vec<_>>()
        };
        assert_eq!(unmet(&coming), [0, 1]);
        let settled = coming.settle(rows, since(&coming, rows)).unwrap();
        assert_eq!(unmet(&settled), [0; 0]);

        let add = "ALTER TABLE item ADD CONSTRAINT dear CHECK (price > no)";
        let (requiring, _) = begun(&settled, add);
        let requiring = requiring.unwrap();
        assert_eq!(unmet(&requiring), [2]);
        let table = requiring.table(rows).unwrap();
        assert!(!table.is_settled());
        assert!(requiring.standing().any(|(standing, _)| standing == rows));
        let condition = table.conditions().last().unwrap();
        assert_eq!(condition.says().written(), "price > no");
        assert_eq!(condition.says().properties().count(), 2);
        let bytes = requiring.encode().unwrap();
        assert_eq!(Catalog::decode(&bytes).as_ref(), Ok(&requiring));

        // Whoever declares the same goes on with it, and nobody anything else.
        let again = requiring.require(rows, condition);
        assert_eq!(again.as_ref(), Ok(&requiring));
        let busy = Err(Undeclared::Busy(name("item")));
        let (first, _) = begun(&requiring, "ALTER TABLE item ADD CHECK (no > 2)");
        assert_eq!(first, busy);
        assert_eq!(requiring.unbind(rows, &name("item_no_check")), busy);
        let without = requiring.unbind(rows, condition.name()).unwrap();
        assert!(without.table(rows).unwrap().is_settled());
        assert_eq!(unmet(&without), [0; 0]);
        assert_eq!(without.table(rows).unwrap().conditions().len(), 2);
        assert_ne!(since(&without, rows), since(&requiring, rows));

        let done = requiring.settle(rows, since(&requiring, rows)).unwrap();
        let exists = Err(Undeclared::KeyExists(name("dear")));
        assert_eq!(done.require(rows, condition), exists);
        let size = "ALTER TABLE item ADD COLUMN size INTEGER CHECK (size > no)";
        let (wider, _) = begun(&done, size);
        assert_eq!(unmet(&wider.unwrap()), [3]);
        let (altered, _) = begun(&done, "ALTER TABLE item ALTER COLUMN price SET NOT NULL");
        assert_eq!(unmet(&altered.unwrap()), [0, 2]);
        let (narrow, _) = begun(&done, "ALTER TABLE item DROP COLUMN price");
        let narrow = narrow.unwrap();
        let mut left = narrow.table(rows).unwrap().conditions().iter();
        assert_eq!(left.next().unwrap().name(), &name("item_no_check"));
        assert_eq!(left.next(), None);
    }

    #[test]
    fn a_table_that_edges_go_between_stays() {
        let (person, nodes) = done(&Catalog::default(), PERSON);
        let (both, edges) = done(&person, KNOWS);
        let needed = Err(Undeclared::Needed(name("knows")));
        assert_eq!(both.leave(nodes), needed);
        let leaving = person.leave(nodes).unwrap();
        let busy = Err(Undeclared::Busy(name("person")));
        assert_eq!(begun(&leaving, KNOWS).0, busy);
        let going = both.leave(edges).unwrap();
        let left = going.undeclare(edges, since(&going, edges)).unwrap();
        assert!(left.leave(nodes).is_ok());
    }

    #[test]
    fn the_indexes_of_a_table_go_with_it() {
        let (settled, rows) = done(&Catalog::default(), PERSON);
        let property = |column| settled.property(&name(column)).unwrap();
        let keys = settled.table(rows).unwrap().keys();
        let keys: Vec<_> = keys.iter().map(|key| key.name().as_str()).collect();
        assert_eq!(keys, ["person_pkey", "person_name_key"]);
        let (one, key) = indexed(&settled, "person_pkey", rows, "id");
        let (two, mine) = indexed(&one, "ages", rows, "age");
        let by = |column| (rows.carriers(), property(column));
        let is_unique = |catalog: &Catalog, column| {
            catalog.is_unique(rows.carriers(), &By::from(property(column)))
        };
        assert!(is_unique(&two, "id"));
        assert!(!is_unique(&two, "name"), "nothing sees to it yet");
        let (building, _) = settled.index(&name("i"), by("id"), Sharing::One).unwrap();
        assert!(!is_unique(&building, "id"));
        let (some, id) = settled.index(&name("i"), by("id"), Sharing::Many).unwrap();
        assert!(!is_unique(&some.advance(id, Phase::Ready).unwrap(), "id"));
        assert_eq!(two.is_free(key), Err(Undeclared::Kept(name("person"))));
        assert_eq!(two.is_free(mine), Ok(()));
        let narrow = two.narrow(rows, property("id")).unwrap();
        assert_eq!(
            (phase(&narrow, key), phase(&narrow, mine)),
            (Phase::Leaving, Phase::Ready)
        );
        assert_eq!(narrow.leaving(rows), [key]);
        assert_eq!(narrow.table(rows).unwrap().primary(), None);
        // Those of another table stay.
        let (both, others) = done(&two, "CREATE TABLE city (id INTEGER)");
        let (both, theirs) = indexed(&both, "cities", others, "id");
        let leaving = both.leave(rows).unwrap();
        let gone = leaving.undeclare(rows, since(&leaving, rows)).unwrap();
        assert_eq!(gone.leaving(rows), [key, mine]);
        assert_eq!(gone.leaving(others), []);
        assert_eq!(phase(&gone, theirs), Phase::Ready);
    }

    #[test]
    fn the_indexes_of_edges_go_with_their_table() {
        let (people, _) = done(&Catalog::default(), PERSON);
        let (one, knows) = done(&people, KNOWS);
        let (both, saw) = done(
            &one,
            "CREATE EDGE TABLE saw (FROM person TO person, at DATE)",
        );
        let (some, mine) = indexed(&both, "since", knows, "since");
        let (all, theirs) = indexed(&some, "ats", saw, "at");
        let leaving = all.leave(knows).unwrap();
        let gone = leaving.undeclare(knows, since(&leaving, knows)).unwrap();
        assert_eq!(gone.leaving(knows), [mine]);
        assert_eq!(phase(&gone, theirs), Phase::Ready);
    }

    #[test]
    fn what_never_came_to_hold_leaves_the_indexes_that_were_there() {
        let label = crate::Named::NodeLabel(name("person"));
        let columns = ["id", "name"].map(|column| crate::Named::Property(name(column)));
        let bare = Catalog::default().learn([&label]).unwrap();
        let bare = bare.learn(&columns).unwrap();
        let rows = Rows::Nodes(bare.node_label(&name("person")).unwrap());
        let (before, mine) = indexed(&bare, "names", rows, "name");
        // It may even be called as one of the table would be.
        let (same, theirs) = indexed(&bare, "person_name_key", rows, "name");
        for (catalog, there) in [(before, mine), (same, theirs)] {
            let begun_there = begun(&catalog, PERSON).0.unwrap();
            let (with_key, key) = indexed(&begun_there, "person_pkey", rows, "id");
            let back = with_key.undeclare(rows, since(&with_key, rows)).unwrap();
            assert_eq!(back.leaving(rows), [key]);
            assert_eq!(phase(&back, there), Phase::Ready);
        }
    }

    #[test]
    fn a_table_is_told_of_while_what_it_says_holds() {
        let there = |catalog: &Catalog| catalog.standing().count();
        assert_eq!(there(&begun(&Catalog::default(), PERSON).0.unwrap()), 0);
        let (person, _) = done(&Catalog::default(), PERSON);
        assert_eq!(there(&person), 1);
        let wider = begun(&person, "ALTER TABLE person ADD COLUMN height REAL");
        assert_eq!(there(&wider.0.unwrap()), 1);
        assert_eq!(there(&begun(&person, "DROP TABLE person").0.unwrap()), 0);
    }

    #[test]
    fn a_query_is_told_the_tables_that_it_is_of() {
        let (person, nodes) = done(&Catalog::default(), PERSON);
        let (both, edges) = done(&person, KNOWS);
        let (all, city) = done(&both, "CREATE TABLE city (id INTEGER PRIMARY KEY)");
        let told = all.only_tables(&[name("knows")].into());
        let is_there = |rows| told.table(rows).is_some();
        // `src` and `dst` read the keys of what the edges go between.
        assert_eq!([nodes, edges, city].map(is_there), [true, true, false]);
        assert_eq!(told.called(nodes), name("person"));
        assert_eq!(told.property(&name("id")), all.property(&name("id")));
        let table: Option<&Table> = told.table(nodes);
        assert_eq!(table, all.table(nodes));
    }
}
