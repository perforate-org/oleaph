//! What a space declares of the vertices or the edges that carry a label.
//!
//! A label that is declared is a table with columns, which say what is kept
//! under some properties. Whoever changes something that carries the label
//! keeps to that, in whichever language, once the partition it is in is
//! [marked](super::mark::Mark) (`specs/tables`); what was there before is
//! looked through before the table is settled.

pub(crate) mod alteration;
pub(crate) mod comment;
pub(crate) mod condition;
pub(crate) mod enumeration;
pub(crate) mod key;
pub(crate) mod kind;
pub(crate) mod naming;
pub(crate) mod preset;
pub(crate) mod reference;
pub(crate) mod rules;
pub(crate) mod sequence;
pub(crate) mod source;
pub(crate) mod view;

use std::collections::{BTreeMap, BTreeSet};

use lara_graph::{EdgeLabel, NodeLabel};
use leaph_gql::Value;
use leaph_gql::ast::{Expr, ValueType};
use leaph_gql_eval::store::NotStored;
use oleaph_codec::{DecodeError, Reader, put_count};
use oleaph_data::PropertyId;

use self::alteration::Alteration;
use self::condition::Condition;
use self::enumeration::{Enumerated, Enumerations};
use self::key::{Key, Rank};
use self::kind::Kind;
use self::preset::{Filling, Giving, Mint, Preset};
use self::reference::Reference;
use self::sequence::{Owner, Separate, Sequence, Sequences};
use super::by::By;
use super::fixed::Fixed;
use super::index::Carriers;
use super::layout::{Layout, Unlaid};
use super::mark::Mark;
use super::name::Name;
use super::permit::visible::Visible;
use super::permit::writable::Writable;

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

    /// How many tags there are: this is that of nothing.
    const TAGS: u8 = 2;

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

    /// Whether a permit to change them names them.
    fn are_named(self, writable: &Writable) -> bool {
        match self {
            Self::Nodes(label) => writable.names_nodes(label),
            Self::Edges(label) => writable.names_edges(label),
        }
    }

    /// Whether some of them may be made with `property` or get another.
    fn may_be_written(self, writable: &Writable, property: PropertyId) -> bool {
        self.are_named(writable)
            && match self {
                Self::Nodes(label) => writable.may_write_nodes(label, property),
                Self::Edges(label) => writable.may_write_edges(label, property),
            }
    }

    /// Whether some of them may be made.
    fn may_be_made(self, writable: &Writable) -> bool {
        match self {
            Self::Nodes(label) => writable.may_make_nodes(label),
            Self::Edges(label) => writable.may_make_edges(label),
        }
    }

    /// Whether what all of them have under each property of `by` is `visible`.
    fn show(self, visible: &Visible, by: &By) -> bool {
        by.properties()
            .all(|property| self.are_shown(visible, property))
    }

    /// Whether what all of them that are seen have under `property` is
    /// `visible`.
    fn are_shown(self, visible: &Visible, property: PropertyId) -> bool {
        match self {
            Self::Nodes(label) => visible.nodes_show(label, property),
            Self::Edges(label) => visible.edge_shows(label, property),
        }
    }

    /// Whether whoever sees what is `visible` knows of them, and what some of them
    /// have under `property` if that is asked.
    pub(super) fn are_told(self, visible: &Visible, property: Option<PropertyId>) -> bool {
        self.are_seen(visible)
            && property.is_none_or(|property| self.may_be_shown(visible, property))
    }

    /// Whether what some of them have there may be.
    fn may_be_shown(self, visible: &Visible, property: PropertyId) -> bool {
        match self {
            Self::Nodes(label) => visible.nodes_may_show(label, property),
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
    kind: Kind,
    need: Need,
    storage: Storage,
    /// What a row has that says nothing of it.
    preset: Option<Preset>,
}

impl Column {
    /// The column for `property`, optional and without more to it.
    pub(crate) const fn new(property: PropertyId, kind: Kind) -> Self {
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
    pub(crate) fn of_kind(self, kind: Kind) -> Self {
        Self { kind, ..self }
    }

    /// It, where rows that have the first of `labels` are to have the second
    /// instead, by the enumerated type that they are of.
    pub(crate) fn reworded(self, labels: [String; 2]) -> Self {
        let kind = self.kind.clone().reworded(labels);
        self.of_kind(kind)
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

    /// It, where what a row has that says nothing of it is what `change` makes of
    /// that.
    pub(crate) fn represet<E>(
        self,
        change: impl FnOnce(Preset) -> Result<Preset, E>,
    ) -> Result<Self, E> {
        let preset = self.preset.map(change).transpose()?;
        Ok(Self { preset, ..self })
    }

    /// What the values are kept under.
    #[must_use]
    pub const fn property(&self) -> PropertyId {
        self.property
    }

    /// The type of the values.
    #[must_use]
    pub fn kind(&self) -> &ValueType {
        self.kind.says()
    }

    /// What the enumerated type is called that its values are of, if they are
    /// labels or lists of labels.
    #[must_use]
    pub const fn enumerated(&self) -> Option<&Name> {
        self.kind.enumerated()
    }

    /// Whether each row has a value.
    #[must_use]
    pub const fn need(&self) -> Need {
        self.need
    }

    /// It, one of `rows`, to whoever sees what is `visible`; `None` where they
    /// never read it. Where a value is hidden there is none.
    fn seen(&self, rows: Rows, visible: &Visible) -> Option<Self> {
        let need = if rows.are_shown(visible, self.property) {
            self.need
        } else {
            Need::Optional
        };
        let seen = || Self {
            need,
            ..self.clone()
        };
        rows.may_be_shown(visible, self.property).then(seen)
    }

    /// It to whoever writes to it and never reads it: nothing tells them what a
    /// row has that says nothing of it, or that it is to say something.
    fn unseen(&self) -> Self {
        Self {
            need: Need::Optional,
            ..self.clone().preset_to(None)
        }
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
        match self.preset {
            Some(Preset::Uuid(uuids)) => Some(Mint::Uuid(uuids)),
            Some(Preset::Next(sequence)) => Some(Mint::Number(sequence)),
            Some(Preset::Number { .. }) => self.sequence(rows).map(Mint::Number),
            Some(Preset::Source(_)) | None => None,
        }
    }

    /// What numbers the rows of the table of `rows`, if this does by itself.
    #[must_use]
    pub const fn sequence(&self, rows: Rows) -> Option<Sequence> {
        if let Some(Preset::Number { steps, since, .. }) = self.preset {
            Some(Sequence::new((rows, self.property), steps, since))
        } else {
            None
        }
    }

    /// Whether its rows get the numbers of `sequence`, which is there by itself.
    fn counts_by(&self, sequence: Sequence) -> bool {
        matches!(self.preset, Some(Preset::Next(of)) if of == sequence)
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

    /// Takes what [`Self::encode`] appended off the front of `reader`, where
    /// `types` are the enumerated ones that there are.
    fn decode(reader: &mut Reader<'_>, types: &Enumerations) -> Result<Self, DecodeError> {
        Ok(Self {
            property: PropertyId::new(reader.read()?),
            kind: Kind::decode(reader, types)?,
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

    /// It, a table of `rows`, as it is to whoever sees what is `visible`, and may
    /// change what is `writable`.
    fn seen(&self, rows: Rows, visible: &Visible, writable: Option<&Writable>) -> Self {
        let mut seen = self.clone();
        let columns = self.columns.iter();
        seen.columns = columns
            .filter_map(|column| {
                let is_written = |to| rows.may_be_written(to, column.property);
                let written = writable.is_some_and(is_written);
                let unseen = || written.then(|| column.unseen());
                column.seen(rows, visible).or_else(unseen)
            })
            .collect();
        seen.keys.retain(|key| rows.show(visible, key.by()));
        seen.references.retain(|reference| {
            // What it names is there for whoever sees all of that.
            let named = Rows::Nodes(reference.to());
            visible.always_has_nodes(reference.to())
                && rows.show(visible, reference.by())
                && named.show(visible, reference.key())
        });
        // What a condition says tells of each column that it reads.
        seen.conditions.retain(|condition| {
            let mut reads = condition.says().properties();
            reads.all(|property| rows.may_be_shown(visible, property))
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
    #[must_use]
    pub fn column(&self, property: PropertyId) -> Option<&Column> {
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
        put_count(out, self.keys.len())?;
        self.keys.iter().try_for_each(|key| key.encode(out))?;
        put_count(out, self.references.len())?;
        let mut references = self.references.iter();
        references.try_for_each(|reference| reference.encode(out))?;
        put_count(out, self.conditions.len())?;
        let mut conditions = self.conditions.iter();
        conditions.try_for_each(|condition| condition.encode(out))?;
        put_count(out, self.ends.len())?;
        for end in self.ends.iter().flat_map(|(from, to)| [from, to]) {
            out.extend_from_slice(&end.id().to_le_bytes());
        }
        put_count(out, self.columns.len())?;
        for column in &self.columns {
            column.encode(out)?;
        }
        Ok(())
    }

    fn decode(reader: &mut Reader<'_>, types: &Enumerations) -> Result<Self, DecodeError> {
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
        let columns = (0..reader.read::<u32>()?).map(|_| Column::decode(reader, types));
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

    /// Whether it has a key, a reference or a condition called `name`.
    pub(crate) fn keeps(&self, name: &Name) -> bool {
        let mut references = self.references.iter();
        self.key(name).is_some()
            || self.condition(name).is_some()
            || references.any(|reference| reference.name() == name)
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
    /// There is a sequence of that name.
    #[error("there is a sequence called {0}")]
    SequenceExists(Name),
    /// There is none.
    #[error("there is no sequence called {0}")]
    NoSequence(Name),
    /// A column has the next number of the sequence as its default.
    #[error("the default of a column needs the sequence {0}")]
    Numbering(Name),
    /// There is no index of that name.
    #[error("there is no index called {0}")]
    NoIndex(Name),
    /// There is a view of that name.
    #[error("there is a view called {0}")]
    ViewExists(Name),
    /// There is none.
    #[error("there is no view called {0}")]
    NoView(Name),
    /// That view reads what is to go or to be of another type.
    #[error("the view {0} needs that")]
    Viewed(Name),
    /// The view that is to take the place of one lacks some of its columns, or has
    /// them in other places, by other names or of other types.
    #[error("the view {0} is to keep the columns that it has, and may have more after them")]
    Reshaped(Name),
    /// The view is to read itself.
    #[error("the view {0} would read itself")]
    Endless(Name),
    /// What a comment is to be on is gone.
    #[error("what the comment is on is not there any more")]
    Unsaid,
    /// The sequence that a column is to have numbers of is gone, or the column
    /// that is to own one.
    #[error("a sequence or the column that it goes with is not there any more")]
    Unnumbered,
    /// There is an enumerated type of that name.
    #[error("there is a type called {0}")]
    TypeExists(Name),
    /// There is none.
    #[error("there is no type called {0}")]
    NoType(Name),
    /// Values of a column are of the enumerated type.
    #[error("a column of the table {0} needs the type {2}")]
    Typed(Name, Owner, Name),
    /// The type has that label.
    #[error("the type has the label \"{0}\"")]
    LabelExists(Box<str>),
    /// It has none like that.
    #[error("the type has no label \"{0}\"")]
    NoLabel(Box<str>),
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

/// The tables of a space.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Tables {
    held: BTreeMap<Rows, Table>,
    sequences: Sequences,
    types: Enumerations,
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

    /// The sequences that are there by themselves, with their names.
    pub(super) fn separate(&self) -> impl Iterator<Item = (&Name, &Separate)> {
        self.sequences.iter()
    }

    /// That of them which is called `name`.
    pub(super) fn separate_named(&self, name: &Name) -> Option<(&Name, &Separate)> {
        self.sequences.named(name)
    }

    /// The sequence that goes with the column for `property` of the table of
    /// `rows`: its own, or one that belongs to it.
    pub(super) fn sequence_of(&self, rows: Rows, property: PropertyId) -> Option<Sequence> {
        let column = self.get(rows)?.column(property)?;
        column.sequence(rows).or_else(|| {
            let mut going = self.sequences.going_with(rows, Some(property));
            going.next().map(|(_, separate)| separate.sequence())
        })
    }

    /// Each that columns have, or that is there by itself.
    pub(super) fn each_sequence(&self) -> impl Iterator<Item = Sequence> {
        let owned = self.iter().flat_map(|(rows, table)| {
            let columns = table.columns.iter();
            columns.filter_map(move |column| column.sequence(rows))
        });
        owned.chain(
            self.sequences
                .iter()
                .map(|(_, separate)| separate.sequence()),
        )
    }

    /// Those that number a column of which a row may be made, or which may be
    /// written, where that is `writable`.
    pub(super) fn countable(&self, writable: &Writable) -> BTreeSet<Sequence> {
        let is_open = |(rows, property): Owner| {
            rows.may_be_made(writable) || rows.may_be_written(writable, property)
        };
        let numbered = self.iter().flat_map(|(rows, table)| {
            let columns = table.columns.iter();
            let columns = columns.filter(move |column| is_open((rows, column.property)));
            columns.filter_map(move |column| match column.mint(rows) {
                Some(Mint::Number(sequence)) => Some(sequence),
                Some(Mint::Uuid(_)) | None => None,
            })
        });
        let owned = self.sequences.iter();
        let owned = owned.filter(|(_, separate)| separate.owner().is_some_and(is_open));
        numbered
            .chain(owned.map(|(_, separate)| separate.sequence()))
            .collect()
    }

    /// These and `separate`, called `name`, of the catalog of `version`.
    pub(super) fn counting(&self, name: &Name, separate: &Separate, version: u64) -> Self {
        Self {
            sequences: self.sequences.with(name, separate, version),
            ..self.clone()
        }
    }

    /// These, where the sequence called `name` belongs to `owner`.
    ///
    /// # Errors
    ///
    /// [`Undeclared::NoSequence`], and [`Undeclared::Unnumbered`] when that column
    /// is not there to stay.
    pub(super) fn owning(&self, name: &Name, owner: Option<Owner>) -> Result<Self, Undeclared> {
        if !self.is_held(owner) {
            return Err(Undeclared::Unnumbered);
        }
        Ok(Self {
            sequences: self.sequences.owned(name, owner)?,
            ..self.clone()
        })
    }

    /// These without the sequence called `name`.
    ///
    /// # Errors
    ///
    /// [`Undeclared::NoSequence`], and [`Undeclared::Numbering`] when a column
    /// has its next number as default.
    pub(super) fn uncounting(&self, name: &Name) -> Result<Self, Undeclared> {
        let found = self.sequences.named(name);
        let (name, separate) = found.ok_or_else(|| Undeclared::NoSequence(name.clone()))?;
        if self.is_counted_by(separate.sequence(), |_, _| true) {
            return Err(Undeclared::Numbering(name.clone()));
        }
        Ok(Self {
            sequences: self.sequences.without(name),
            ..self.clone()
        })
    }

    /// These, where no column has the next number of the sequence called `name`
    /// as default.
    pub(super) fn unnumbered(&self, name: &Name) -> Self {
        let mut plain = self.clone();
        let Some((_, separate)) = self.sequences.named(name) else {
            return plain;
        };
        let columns = plain.held.values_mut().flat_map(|table| &mut table.columns);
        for column in columns.filter(|column| column.counts_by(separate.sequence())) {
            column.preset = None;
        }
        plain
    }

    /// Whether the column `owner`, if it is one, is of a table that came to hold
    /// and is to stay.
    fn is_held(&self, owner: Option<Owner>) -> bool {
        owner.is_none_or(|(rows, property)| {
            let table = self.held.get(&rows);
            let table = table.filter(|table| !table.is_begun() && !table.is_leaving());
            table.is_some_and(|table| table.column(property).is_some())
        })
    }

    /// Whether a column has the next number of `sequence` as default, one of
    /// those that `counts` says of.
    fn is_counted_by(&self, sequence: Sequence, counts: impl Fn(Rows, PropertyId) -> bool) -> bool {
        self.iter().any(|(rows, table)| {
            let mut columns = table.columns.iter();
            columns.any(|column| column.counts_by(sequence) && counts(rows, column.property))
        })
    }

    /// Nothing, unless a sequence that goes with `property` of the table of
    /// `rows`, or with all of that without one, numbers a column that stays.
    fn is_uncounted(&self, rows: Rows, property: Option<PropertyId>) -> Result<(), Undeclared> {
        let stays = |of: Rows, column: PropertyId| {
            of != rows || property.is_some_and(|property| property != column)
        };
        let mut going = self.sequences.going_with(rows, property);
        let needed = going.find(|(_, one)| self.is_counted_by(one.sequence(), stays));
        needed.map_or(Ok(()), |(name, _)| Err(Undeclared::Numbering(name.clone())))
    }

    /// The sequences, without those that go with `property` of the table of
    /// `rows`, or with all of that without one.
    fn sequences_without(&self, rows: Rows, property: Option<PropertyId>) -> Sequences {
        let mut going = self.sequences.going_with(rows, property);
        going
            .try_fold(self.sequences.clone(), |left, (name, _)| {
                Some(left.without(name))
            })
            .unwrap_or_default()
    }

    /// Nothing, if each of `columns` that has numbers of a sequence has them of
    /// one that is there.
    fn has_sequences<'c>(
        &self,
        columns: impl IntoIterator<Item = &'c Column>,
    ) -> Result<(), Undeclared> {
        let mut columns = columns.into_iter();
        let is_there = |column: &Column| {
            let Some(Preset::Next(sequence)) = column.preset else {
                return true;
            };
            let found = self.sequences.found(sequence);
            found.is_some_and(|separate| self.is_held(separate.owner()))
        };
        let are_there = columns.all(is_there);
        are_there.then_some(()).ok_or(Undeclared::Unnumbered)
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
        let columns = table.columns.iter().map(|column| self.typed(column));
        let columns = columns.collect::<Result<Vec<_>, _>>()?;
        let columns = || columns.iter().cloned();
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
                self.has_sequences(&table.columns)?;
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
        let column = self.typed(column)?;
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
        self.has_sequences([&column])?;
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
        self.is_uncounted(rows, Some(property))?;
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
        let sequences = self.sequences_without(rows, Some(property));
        Ok(Self {
            sequences,
            ..self.having(rows, narrower)
        })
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
        let before = &self.typed(alteration.before())?;
        let after = &self.typed(alteration.after())?;
        let property = after.property;
        let there = held.column(property);
        let there = there.ok_or_else(|| Undeclared::NoColumn(name.clone()))?;
        let is_begun = held.stage == Stage::Altered(property);
        if *there == after.clone().begun(held.since) {
            return Ok(self.clone());
        }
        self.has_sequences([after])?;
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
            *column = after.clone().begun(since);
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
            Stage::Settled => self.is_uncounted(rows, None)?,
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
        // Nobody gives a sequence to a table that never came to hold or is on
        // its way out, nor counts by one of that.
        fewer.sequences = self.sequences_without(rows, None);
        Ok(fewer)
    }

    fn having(&self, rows: Rows, table: Table) -> Self {
        let mut held = self.held.clone();
        let _before = held.insert(rows, table);
        Self {
            held,
            sequences: self.sequences.clone(),
            types: self.types.clone(),
        }
    }

    /// The enumerated types, with their names.
    pub(super) fn each_type(&self) -> impl Iterator<Item = (&Name, &Enumerated)> {
        self.types.iter()
    }

    /// The enumerated type that is called `name`, whatever the case of its ASCII
    /// letters.
    pub(super) fn enumerated(&self, name: &Name) -> Option<(&Name, &Enumerated)> {
        self.types.get(name)
    }

    /// These and an enumerated type of `labels`, called `name`, of the catalog of
    /// `version`.
    ///
    /// # Errors
    ///
    /// [`Undeclared::TypeExists`].
    pub(super) fn enumerating(
        &self,
        name: &Name,
        labels: &[String],
        version: u64,
    ) -> Result<Self, Undeclared> {
        Ok(Self {
            types: self.types.with(name, labels.to_vec(), version)?,
            ..self.clone()
        })
    }

    /// These, where the enumerated type called `name` has `labels`.
    ///
    /// # Errors
    ///
    /// [`Undeclared::NoType`].
    pub(super) fn labelled(&self, name: &Name, labels: Vec<String>) -> Result<Self, Undeclared> {
        let types = self.types.labelled(name, labels)?;
        self.of_types(types, Kind::settled)
    }

    /// These, where the enumerated type called `name` is called `now`.
    ///
    /// # Errors
    ///
    /// [`Undeclared::NoType`] and [`Undeclared::TypeExists`], and
    /// [`Undeclared::Referred`] when a condition names it.
    pub(super) fn retitled(&self, name: &Name, now: &Name) -> Result<Self, Undeclared> {
        self.is_untold(name)?;
        let types = self.types.renamed(name, now)?;
        self.of_types(types, |kind, types| kind.renamed((name, now), types))
    }

    /// These without the enumerated type called `name`.
    ///
    /// # Errors
    ///
    /// [`Undeclared::Referred`] when a condition names it, and
    /// [`Undeclared::Typed`] when a column has values of it.
    pub(super) fn unenumerating(
        &self,
        name: &Name,
        called: impl Fn(Rows) -> Name,
    ) -> Result<Self, Undeclared> {
        self.is_untold(name)?;
        let mut columns = self.iter().flat_map(|(rows, table)| {
            let columns = table.columns.iter();
            columns.map(move |column| (rows, column))
        });
        let user = columns.find(|(_, column)| column.enumerated() == Some(name));
        if let Some((rows, column)) = user {
            let owner = (rows, column.property);
            return Err(Undeclared::Typed(called(rows), owner, name.clone()));
        }
        Ok(Self {
            types: self.types.without(name),
            ..self.clone()
        })
    }

    /// These of `types`, where each column has what `kind` makes of its type.
    fn of_types(
        &self,
        types: Enumerations,
        kind: impl Fn(&Kind, &Enumerations) -> Result<Kind, Undeclared>,
    ) -> Result<Self, Undeclared> {
        let mut next = self.clone();
        let mut columns = next.held.values_mut().flat_map(|table| &mut table.columns);
        columns.try_for_each(|column| {
            column.kind = kind(&column.kind, &types)?;
            Ok::<_, Undeclared>(())
        })?;
        Ok(Self { types, ..next })
    }

    /// Nothing, unless a condition names the enumerated type called `name`.
    fn is_untold(&self, name: &Name) -> Result<(), Undeclared> {
        let mut conditions = self.each_condition();
        let found = conditions.find(|(_, condition)| condition.says().is_typed_by(name));
        found.map_or(Ok(()), |(rows, condition)| {
            Err(Undeclared::Referred(rows, condition.name().clone()))
        })
    }

    /// Each condition, with the rows that are to meet it.
    fn each_condition(&self) -> impl Iterator<Item = (Rows, &Condition)> {
        self.iter().flat_map(|(rows, table)| {
            let conditions = table.conditions.iter();
            conditions.map(move |condition| (rows, condition))
        })
    }

    /// The conditions that say something by the enumerated type called `name`, or
    /// of a column that has values of it, with the rows that are to meet each.
    pub(super) fn told_by(&self, name: &Name) -> impl Iterator<Item = (Rows, &Condition)> {
        self.each_condition().filter(move |(rows, condition)| {
            let mut read = condition.says().properties();
            let is_of = |property| {
                let column = self.get(*rows).and_then(|table| table.column(property));
                column.and_then(Column::enumerated) == Some(name)
            };
            condition.says().is_typed_by(name) || read.any(is_of)
        })
    }

    /// These, where the condition of the rows beside each of `conditions` that has
    /// its name is that.
    pub(super) fn restated(&self, conditions: Vec<(Rows, Condition)>) -> Self {
        let mut next = self.clone();
        for (rows, condition) in conditions {
            let table = next.held.get_mut(&rows).into_iter();
            let mut there = table.flat_map(|table| &mut table.conditions);
            if let Some(there) = there.find(|there| there.name() == condition.name()) {
                *there = condition;
            }
        }
        next
    }

    /// `column`, of the enumerated type that there is by the name of its own.
    fn typed(&self, column: &Column) -> Result<Column, Undeclared> {
        let kind = column.kind.by(&self.types)?;
        Ok(column.clone().of_kind(kind))
    }

    /// The enumerated types that values of columns are of.
    fn used(&self) -> BTreeSet<&Name> {
        let columns = self.held.values().flat_map(|table| &table.columns);
        columns.filter_map(Column::enumerated).collect()
    }

    /// These, with those of the enumerated types of `other` as well that are called
    /// one of `names`.
    pub(super) fn naming<'n>(self, names: impl Iterator<Item = &'n Name>, other: &Self) -> Self {
        let mut used: BTreeSet<_> = names.collect();
        used.extend(self.used());
        let types = other.types.only(&used);
        Self { types, ..self }
    }

    /// Those of `rows` alone, with the enumerated types that they have, and no
    /// sequence that is there by itself.
    pub(crate) fn only(&self, rows: impl Fn(Rows) -> bool) -> Self {
        let held = self.iter().filter(|(of, _)| rows(*of));
        Self {
            held: held.map(|(of, table)| (of, table.clone())).collect(),
            ..Self::default()
        }
        .naming(std::iter::empty(), self)
    }

    /// These, as they are to whoever sees what is `visible`, and may change what
    /// is `writable`.
    pub(super) fn seen(&self, visible: &Visible, writable: Option<&Writable>) -> Self {
        let held = self.iter().filter(|(rows, _)| {
            rows.are_seen(visible) || writable.is_some_and(|writable| rows.are_named(writable))
        });
        let seen = Self {
            held: held
                .map(|(rows, table)| (rows, table.seen(rows, visible, writable)))
                .collect(),
            sequences: self.sequences.seen(visible),
            types: Enumerations::default(),
        };
        // What only hidden columns have is hidden with them.
        let used = self.used();
        let free = self.types.iter().map(|(name, _)| name);
        seen.naming(free.filter(|name| !used.contains(name)), self)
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

    /// Appends `types | count u32 | (rows u8 | label u16 | stage u8 (property u16)? |
    /// since u64 | openness u8 | orphan u8 | keys u32 (name | rank u8 | by)* |
    /// references u32 (reference)* | conditions u32 (condition)* |
    /// ends u32 (from u16 | to u16)* | columns u32 (property u16 | type | need u8 |
    /// storage u8 | has_preset u8 (preset)?)*)* | sequences`, the rows ascending.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> std::io::Result<()> {
        self.types.encode(out)?;
        put_count(out, self.held.len())?;
        for (rows, table) in self.iter() {
            out.push(rows.tag());
            out.extend_from_slice(&rows.number().to_le_bytes());
            table.encode(out)?;
        }
        self.sequences.encode(out)
    }

    /// Takes what [`Self::encode`] appended off the front of `reader`.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let mut tables = Self {
            types: Enumerations::decode(reader)?,
            ..Self::default()
        };
        for _ in 0..reader.read::<u32>()? {
            let rows = Rows::of(reader.read()?, reader.read()?).ok_or(DecodeError::Invalid)?;
            let last = tables.held.last_key_value();
            if last.is_some_and(|(last, _)| *last >= rows) {
                return Err(DecodeError::Invalid);
            }
            let _none = tables
                .held
                .insert(rows, Table::decode(reader, &tables.types)?);
        }
        tables.sequences = Sequences::decode(reader)?;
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

#[cfg(test)]
pub(crate) mod tests;
