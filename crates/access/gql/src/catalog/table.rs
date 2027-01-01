//! What a space declares of the vertices or the edges that carry a label.
//!
//! A label that is declared is a table with columns, which say what is kept
//! under some properties. Whoever changes something that carries the label
//! keeps to that, in whichever language, once the partition it is in is
//! [marked](super::mark::Mark) (`specs/tables`); what was there before is
//! looked through before the table is settled.

pub(crate) mod alteration;
pub(crate) mod column;
pub(crate) mod comment;
pub(crate) mod constraint;
pub(crate) mod domain;
pub(crate) mod kind;
pub(crate) mod preset;
pub(crate) mod rows;
pub(crate) mod rules;
pub(crate) mod sequence;
pub(crate) mod undeclared;
pub(crate) mod view;

use std::collections::{BTreeMap, BTreeSet};
use std::mem;

use lara_graph::{EdgeLabel, NodeLabel};
use oleaph_codec::{DecodeError, Reader, put_count};
use oleaph_data::PropertyId;

use self::alteration::Alteration;
pub use self::alteration::step::More;
pub(super) use self::alteration::step::Step;
pub use self::column::{Column, Need, Storage};
use self::constraint::condition::{Binds, Condition};
use self::constraint::key::{Key, Rank};
use self::constraint::reference::Reference;
use self::constraint::trigger::Trigger;
use self::domain::{Domain, Domains};
use self::kind::{Enumerated, Enumerations, Kind};
use self::preset::{Filling, Mint, Occasion};
use self::rows::Owner;
pub use self::rows::Rows;
pub use self::rules::Openness;
use self::sequence::{Separate, Sequence, Sequences};
pub use self::undeclared::{Reliance, Sort, Thing, Undeclared};
use super::columns::Fixed;
use super::index::End;
use super::index::by::By;
use super::layout::{Layout, Unlaid};
use super::mark::Mark;
use super::name::Name;
use super::permit::visible::Visible;
use super::permit::writable::Writable;
use crate::catalog::source::Clause;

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

/// What of a table goes by a clause.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Teller {
    /// The condition of this name.
    Condition(Name),
    /// The column for this property, which is computed.
    Column(PropertyId),
}

/// Whether a query may go by what a table says of its rows, and leave out to
/// look at them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Telling {
    /// It may.
    All,
    /// It may not: the graph is of a moment before the table held, or whoever
    /// it is for does not see all labels at the ends of its edges.
    Some,
}

/// How far a table has come.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Stage {
    /// Whoever writes keeps to it, and what was there before is still to be
    /// looked through.
    Declared,
    /// As [`Self::Declared`], for this column alone. The rows that were there
    /// get what it has by default on that occasion.
    Widened(PropertyId, Occasion),
    /// As [`Self::Declared`], for what this column says now that it did not
    /// say before.
    Altered(PropertyId),
    /// As [`Self::Declared`], for the reference or the condition of this name
    /// alone.
    Proving(Name),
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
    /// What is made of its rows before they are written, in that order.
    triggers: Vec<Trigger>,
    openness: Openness,
    /// The labels that an edge goes from and to, one pair of these. None
    /// for vertices.
    ends: Vec<(NodeLabel, NodeLabel)>,
    telling: Telling,
    orphan: Orphan,
    stage: Stage,
    /// The mark of the catalog that began what it is at or, when it is
    /// settled, came through. A table that is gone may come again: whoever
    /// is still at the first one tells it from the other by this.
    since: Mark,
    /// The mark of the catalog in which it last came to hold: a graph that says
    /// so, or a newer one, is as it says.
    sure: Mark,
}

impl Table {
    /// Has `restate` say each of its clauses again, or fails with what says one that
    /// it says nothing for.
    fn restate(&mut self, restate: impl Fn(&Clause) -> Option<Clause>) -> Result<(), Teller> {
        for condition in &mut self.conditions {
            let lost = || Teller::Condition(condition.name().clone());
            *condition = condition.saying(restate(condition.says()).ok_or_else(lost)?);
        }
        for column in &mut self.columns {
            let lost = Teller::Column(column.property());
            column.restate(&restate).ok_or(lost)?;
        }
        Ok(())
    }

    /// One with `columns`, `keys` that tell its rows apart, open to more, whose
    /// rows are vertices.
    pub(crate) const fn new(columns: Vec<Column>, keys: Vec<Key>) -> Self {
        Self {
            columns,
            keys,
            references: Vec::new(),
            conditions: Vec::new(),
            triggers: Vec::new(),
            openness: Openness::Open,
            ends: Vec::new(),
            telling: Telling::All,
            orphan: Orphan::Holds,
            stage: Stage::Declared,
            since: Mark::NONE,
            sure: Mark::NONE,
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
                let is_written = |to| rows.may_be_written(to, column.property());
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
        seen.triggers
            .retain(|trigger| trigger.names_only(|property| rows.may_be_shown(visible, property)));
        seen.ends
            .retain(|(from, to)| visible.has_nodes(*from) && visible.has_nodes(*to));
        if seen.ends.len() < self.ends.len() {
            seen.telling = Telling::Some;
        }
        seen
    }

    /// It, but for what no query that only reads goes by.
    fn for_reading(&self) -> Self {
        let columns = self.columns.iter();
        let needed = columns.filter(|column| column.need() == Need::Required);
        let bare = |column: &Column| column.clone().preset_to(None).confined(None);
        Self {
            columns: needed.map(bare).collect(),
            keys: self.primary().into_iter().cloned().collect(),
            references: Vec::new(),
            conditions: Vec::new(),
            triggers: Vec::new(),
            ..self.clone()
        }
    }

    /// The mark from which on a graph is as it says.
    pub(crate) const fn sure(&self) -> Mark {
        self.sure
    }

    /// Whether a query may go by all that it says of its rows.
    pub(crate) fn tells_all(&self) -> bool {
        self.telling == Telling::All
    }

    /// The label that the vertex at `end` of each of its edges carries, if it
    /// is one for all.
    pub(crate) fn label_at(&self, end: End) -> Option<NodeLabel> {
        if self.telling == Telling::Some {
            return None;
        }
        let mut labels = self.ends.iter().map(|(from, to)| match end {
            End::From => *from,
            End::To => *to,
        });
        let label = labels.next()?;
        labels.all(|other| other == label).then_some(label)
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
        let columns = columns.filter(|column| column.storage() == Storage::Inline);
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
    pub(crate) fn needs(&self, by: &By) -> bool {
        by.properties().all(|property| {
            let column = self.column(property);
            column.is_some_and(|column| column.need() == Need::Required)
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
            Stage::Settled | Stage::Widened(..) | Stage::Proving(_)
        )
    }

    /// The column for `property`.
    #[must_use]
    pub fn column(&self, property: PropertyId) -> Option<&Column> {
        self.columns
            .iter()
            .find(|column| column.property() == property)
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

    /// What may be written to it.
    #[must_use]
    pub const fn openness(&self) -> Openness {
        self.openness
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
        self.stage == Stage::Declared || self.is_widened(property)
    }

    /// Whether the column for `property` is only coming.
    fn is_widened(&self, property: PropertyId) -> bool {
        matches!(self.stage, Stage::Widened(widened, _) if widened == property)
    }

    /// The occasion on which a column was added that is only coming, for the rows
    /// that were there before it. That of those that were there before their
    /// table, nobody knows.
    pub(crate) const fn widened_at(&self) -> Option<&Occasion> {
        match &self.stage {
            Stage::Widened(_, at) => Some(at),
            Stage::Declared
            | Stage::Altered(_)
            | Stage::Proving(_)
            | Stage::Settled
            | Stage::Leaving => None,
        }
    }

    /// A column that is computed of what is under `property`, if there is one.
    pub(super) fn computed_of(&self, property: PropertyId) -> Option<PropertyId> {
        let mut computed = self.columns.iter().filter(|column| {
            let clause = column.computed();
            clause.is_some_and(|clause| clause.has(property))
        });
        computed.next().map(Column::property)
    }

    /// The columns that rows may lack only since they were there before those
    /// were declared.
    pub(crate) fn new_columns(&self) -> impl Iterator<Item = &Column> {
        let columns = self.columns.iter();
        columns.filter(|column| self.is_new(column.property()))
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
            is_primary && column.need() == Need::Optional && key.by().has(column.property())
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
    pub(crate) fn anchors(&self) -> impl Iterator<Item = NodeLabel> {
        self.ends.iter().flat_map(|(from, to)| [*from, *to])
    }

    fn encode(&self, out: &mut Vec<u8>) -> std::io::Result<()> {
        match &self.stage {
            Stage::Declared => out.push(0),
            Stage::Widened(property, at) => {
                out.push(1);
                out.extend_from_slice(&property.get().to_le_bytes());
                at.encode(out)?;
            }
            Stage::Settled => out.push(2),
            Stage::Leaving => out.push(3),
            Stage::Proving(name) => {
                out.push(4);
                name.encode(out)?;
            }
            Stage::Altered(property) => {
                out.push(5);
                out.extend_from_slice(&property.get().to_le_bytes());
            }
        }
        out.extend_from_slice(&self.since.encode());
        out.extend_from_slice(&self.sure.encode());
        out.push(self.openness.tag());
        out.push(match self.orphan {
            Orphan::Holds => 0,
            Orphan::Goes => 1,
        });
        out.push(match self.telling {
            Telling::All => 0,
            Telling::Some => 1,
        });
        put_count(out, self.keys.len())?;
        self.keys.iter().try_for_each(|key| key.encode(out))?;
        put_count(out, self.references.len())?;
        let mut references = self.references.iter();
        references.try_for_each(|reference| reference.encode(out))?;
        put_count(out, self.conditions.len())?;
        let mut conditions = self.conditions.iter();
        conditions.try_for_each(|condition| condition.encode(out))?;
        put_count(out, self.triggers.len())?;
        let mut triggers = self.triggers.iter();
        triggers.try_for_each(|trigger| trigger.encode(out))?;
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
            1 => {
                let property = PropertyId::new(reader.read()?);
                Stage::Widened(property, Occasion::decode(reader)?)
            }
            2 => Stage::Settled,
            3 => Stage::Leaving,
            4 => Stage::Proving(Name::decode(reader)?),
            5 => Stage::Altered(PropertyId::new(reader.read()?)),
            _ => return Err(DecodeError::Invalid),
        };
        let since = Mark::read(reader)?;
        let sure = Mark::read(reader)?;
        let openness = choice(reader, Openness::ALL)?;
        let orphan = choice(reader, [Orphan::Holds, Orphan::Goes])?;
        let telling = choice(reader, [Telling::All, Telling::Some])?;
        let keys = (0..reader.read::<u32>()?).map(|_| Key::decode(reader));
        let keys = keys.collect::<Result<_, _>>()?;
        let references = (0..reader.read::<u32>()?).map(|_| Reference::decode(reader));
        let references = references.collect::<Result<_, _>>()?;
        let conditions = (0..reader.read::<u32>()?).map(|_| Condition::decode(reader));
        let conditions = conditions.collect::<Result<_, _>>()?;
        let triggers = (0..reader.read::<u32>()?).map(|_| Trigger::decode(reader));
        let triggers = triggers.collect::<Result<_, _>>()?;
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
            triggers,
            openness,
            ends,
            telling,
            orphan,
            stage,
            since,
            sure,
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

    /// What is made of its rows before they are written, in that order.
    #[must_use]
    pub fn triggers(&self) -> &[Trigger] {
        &self.triggers
    }

    /// Those that rows which were there before may not meet, each with its place
    /// among all.
    pub(crate) fn unmet(&self) -> impl Iterator<Item = (usize, &Condition)> {
        let is_so = move |(_, condition): &(usize, &Condition)| {
            condition.binds() == Binds::All
                && match &self.stage {
                    Stage::Declared => true,
                    Stage::Widened(property, _) | Stage::Altered(property) => {
                        condition.says().has(*property)
                    }
                    Stage::Proving(name) => condition.name() == name,
                    Stage::Settled | Stage::Leaving => false,
                }
        };
        self.conditions.iter().enumerate().filter(is_so)
    }

    /// The rules of domains that values which were there before may not keep to.
    pub(crate) fn unruled(&self) -> impl Iterator<Item = &Clause> {
        let columns = self.columns.iter().filter(|column| match &self.stage {
            Stage::Declared => true,
            Stage::Widened(property, _) | Stage::Altered(property) => {
                *property == column.property()
            }
            Stage::Proving(_) | Stage::Settled | Stage::Leaving => false,
        });
        columns.filter_map(Column::rules)
    }

    /// Those that rows which were there before are still to be held against, each
    /// with its place among all.
    pub(crate) fn unproven(&self) -> impl Iterator<Item = (usize, &Reference)> {
        let is_so = move |(_, reference): &(usize, &Reference)| {
            reference.binds() == Binds::All
                && match &self.stage {
                    Stage::Declared => true,
                    Stage::Widened(property, _) => reference.by().has(*property),
                    Stage::Proving(name) => reference.name() == name,
                    Stage::Settled | Stage::Leaving | Stage::Altered(_) => false,
                }
        };
        self.references.iter().enumerate().filter(is_so)
    }

    /// Whether rows that were there before are to be held against a reference or a
    /// condition.
    #[must_use]
    pub fn is_unproven(&self) -> bool {
        self.unmet().next().is_some() || self.unproven().next().is_some()
    }

    /// Whether its reference or its condition called `name` is only coming.
    fn is_proving(&self, name: &Name) -> bool {
        matches!(&self.stage, Stage::Proving(proving) if proving == name)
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

/// The tables of a space.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Tables {
    held: BTreeMap<Rows, Table>,
    sequences: Sequences,
    types: Enumerations,
    domains: Domains,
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

    /// These, where the sequence called `name` is called `now`.
    ///
    /// # Errors
    ///
    /// [`Undeclared::NoSequence`].
    pub(super) fn recounted(&self, name: &Name, now: &Name) -> Result<Self, Undeclared> {
        if let Some((name, _)) = self.separate_named(name) {
            return Ok(Self {
                sequences: self.sequences.recalled(name, now),
                ..self.clone()
            });
        }
        let own = self.iter().find_map(|(rows, table)| {
            let mut columns = table.columns.iter();
            let at = columns.position(|column| column.sequence_name() == Some(name))?;
            Some((rows, table, at))
        });
        let (rows, table, at) = own.ok_or_else(|| Undeclared::NoSequence(name.clone()))?;
        let mut table = table.clone();
        if let Some(column) = table.columns.get_mut(at) {
            column.recall(now);
        }
        Ok(self.having(rows, table))
    }

    /// The sequences that are there by themselves, with their names.
    pub(super) fn separate(&self) -> impl Iterator<Item = (&Name, &Separate)> {
        self.sequences.iter()
    }

    /// That of them which is called `name`.
    pub(super) fn separate_named(&self, name: &Name) -> Option<(&Name, &Separate)> {
        self.sequences.named(name)
    }

    /// The rows that `sequences` number.
    pub(super) fn numbered_by(&self, sequences: &BTreeSet<Sequence>) -> BTreeSet<Rows> {
        self.sequences.rows_of(sequences)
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
            let columns = columns.filter(move |column| is_open((rows, column.property())));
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
        let next = self.sequences.owned(name, owner);
        Ok(Self {
            sequences: next.ok_or_else(|| Undeclared::NoSequence(name.clone()))?,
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
        if let Some(sequence) = self.sequence_named(name) {
            plain.recount(sequence, None);
        }
        plain
    }

    /// The sequence called `name`, by itself or of a column.
    fn sequence_named(&self, name: &Name) -> Option<Sequence> {
        let separate = self.sequences.named(name);
        let separate = separate.map(|(_, separate)| separate.sequence());
        separate.or_else(|| {
            let mut own = self.iter().flat_map(|(rows, table)| {
                let columns = table.columns.iter();
                columns.map(move |column| (column.sequence_name(), column.sequence(rows)))
            });
            own.find_map(|(called, sequence)| {
                sequence.filter(|_| called.is_some_and(|called| called.is_same(name)))
            })
        })
    }

    /// Has the columns that have the next number of `sequence` as default, which is
    /// not their own, have that of `now`.
    fn recount(&mut self, sequence: Sequence, now: Option<Sequence>) {
        let columns = self.held.values_mut().flat_map(|table| &mut table.columns);
        for column in columns.filter(|column| column.counts_by(sequence)) {
            column.count_by(now);
        }
    }

    /// These, in which what counts by the own sequence of `before`, a column of the
    /// table of `rows`, does so by that of `now`, which it is from here on.
    ///
    /// # Errors
    ///
    /// [`Undeclared::Numbering`] when something does, and it has none.
    fn counting_on(mut self, rows: Rows, [before, now]: [&Column; 2]) -> Result<Self, Undeclared> {
        let Some((sequence, name)) = before.sequence(rows).zip(before.sequence_name()) else {
            return Ok(self);
        };
        let next = now.sequence(rows);
        if next.is_none() && self.is_counted_by(sequence, |_, _| true) {
            return Err(Undeclared::Numbering(name.clone()));
        }
        self.recount(sequence, next);
        Ok(self)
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
            columns.any(|column| column.counts_by(sequence) && counts(rows, column.property()))
        })
    }

    /// Nothing, unless a sequence that goes with `property` of the table of
    /// `rows`, or with all of that without one, numbers a column that stays.
    fn is_uncounted(&self, rows: Rows, property: Option<PropertyId>) -> Result<(), Undeclared> {
        let stays = |of: Rows, column: PropertyId| {
            of != rows || property.is_some_and(|property| property != column)
        };
        let going = self.sequences.going_with(rows, property);
        let going = going.map(|(name, one)| (name, one.sequence()));
        let columns = self.get(rows).into_iter().flat_map(|table| &table.columns);
        let columns = columns.filter(|column| property.is_none_or(|one| one == column.property()));
        let own = columns.filter_map(|column| column.sequence_name().zip(column.sequence(rows)));
        let mut going = going.chain(own);
        let needed = going.find(|(_, one)| self.is_counted_by(*one, stays));
        needed.map_or(Ok(()), |(name, _)| Err(Undeclared::Numbering(name.clone())))
    }

    /// Nothing, if each of `columns` that has numbers of a sequence has them of
    /// one that is there.
    fn has_sequences<'c>(
        &self,
        columns: impl IntoIterator<Item = &'c Column>,
    ) -> Result<(), Undeclared> {
        let mut columns = columns.into_iter();
        let is_there = |column: &Column| {
            let Some(Filling::Next(sequence)) = column.filling() else {
                return true;
            };
            if let Some((rows, property)) = sequence.column() {
                let table = self.get(rows);
                let table = table.filter(|table| !table.is_widened(property));
                let own = table.and_then(|table| table.column(property)?.sequence(rows));
                return own == Some(sequence) && self.is_held(sequence.column());
            }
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
        let inline = columns.filter(|column| column.storage() == Storage::Inline);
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

    /// Whether one of them is on its way out.
    pub(crate) fn some_go(&self) -> bool {
        self.held.values().any(Table::is_leaving)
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
            Step::Prove(ruling, binds) => self.prove(rows, (ruling, binds), (name, mark)),
            Step::Unbind(key) => self.unbind(rows, key, (name, mark)),
            Step::Open(openness) => self.opened(rows, openness, name),
            Step::Leave => self.leaving(rows, (name, mark)),
            Step::Settle(begun) => self.settled(rows, begun, (name, mark)),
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
                table
                    .columns
                    .iter()
                    .try_for_each(|column| self.is_confined(column))?;
                self.has_keys(rows, table, &table.references)?;
                self.has_sequences(&table.columns)?;
                Ok(self.having(rows, begun(since)))
            }
        }
    }

    /// These with `column` and `more` of it in the table of `rows` as well, where
    /// the rows that there are get its default as it is `at` that occasion: they alone, when it was added so before and never settled.
    fn widen(
        &self,
        rows: Rows,
        ((column, at), more): ((&Column, &Occasion), &More),
        (table, name, since): (&Name, &Name, Mark),
    ) -> Result<Self, Undeclared> {
        let held = self.held.get(&rows);
        let held = held.ok_or_else(|| Undeclared::Missing(table.clone()))?;
        let property = column.property();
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
        if held.is_widened(property)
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
        self.is_confined(&column)?;
        wider.keys.extend_from_slice(keys);
        self.has_keys(rows, &wider, references)?;
        wider.references.extend_from_slice(references);
        wider.conditions.extend_from_slice(conditions);
        wider.columns.push(begun(since));
        wider.stage = Stage::Widened(property, at.clone());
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
        if let Some(trigger) = held.triggers.iter().find(|one| one.has(property)) {
            return Err(Undeclared::Firing(trigger.name().clone(), table.clone()));
        }
        let mut narrower = held.clone();
        narrower
            .columns
            .retain(|column| column.property() != property);
        narrower.keys.retain(|key| !key.by().has(property));
        let stays = |reference: &Reference| !reference.by().has(property);
        narrower.references.retain(stays);
        let stands = |condition: &Condition| !condition.says().has(property);
        narrower.conditions.retain(stands);
        narrower.since = since;
        narrower.stage = match held.stage {
            Stage::Settled => Stage::Settled,
            Stage::Widened(widened, _) if widened == property => Stage::Settled,
            Stage::Declared
            | Stage::Widened(..)
            | Stage::Altered(_)
            | Stage::Proving(_)
            | Stage::Leaving => {
                return Err(Undeclared::Busy(table.clone()));
            }
        };
        let sequences = self.sequences.without_those_of(rows, Some(property));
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
        let property = after.property();
        let there = held.column(property);
        let there = there.ok_or_else(|| Undeclared::NoColumn(name.clone()))?;
        let is_begun = held.stage == Stage::Altered(property);
        if !alteration.is_worked() && *there == after.clone().begun(held.since) {
            return Ok(self.clone());
        }
        self.has_sequences([after])?;
        self.is_confined(after)?;
        if there != before || !(held.is_settled() || is_begun) {
            return Err(Undeclared::Busy(table.clone()));
        }
        let is_keyed = held.primary().is_some_and(|key| key.by().has(property));
        if after.need() == Need::Optional && is_keyed {
            return Err(Undeclared::Nullable(table.clone()));
        }
        let is_retyped = !after.is_of_kind_of(there) || alteration.is_worked();
        if is_retyped {
            self.is_unnamed(rows, property)?;
        }
        let is_with_edge = there.storage() == Storage::Inline && matches!(rows, Rows::Edges(_));
        if is_with_edge && (is_retyped || after.need() != there.need()) {
            return Err(Undeclared::Laid(table.clone()));
        }
        let is_sure = !is_begun && there.need() == Need::Required;
        let mut altered = held.clone();
        let is_ruled = after.rules().is_some() && after.rules() != there.rules();
        let is_needed = after.need() == Need::Required && !is_sure;
        altered.stage = if is_retyped || is_needed || is_ruled {
            Stage::Altered(property)
        } else {
            Stage::Settled
        };
        let mut columns = altered.columns.iter_mut();
        if let Some(column) = columns.find(|column| column.property() == property) {
            *column = after.clone().begun(since);
        }
        for condition in &mut altered.conditions {
            let mut others = alteration.conditions().iter();
            if let Some(other) = others.find(|other| other.name() == condition.name()) {
                condition.clone_from(other);
            }
        }
        altered.since = since;
        let next = self.having(rows, altered);
        next.counting_on(rows, [there, &after.clone().begun(since)])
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

    /// These, in which the table of `rows`, called `name`, takes what `openness` says.
    fn opened(&self, rows: Rows, openness: Openness, name: &Name) -> Result<Self, Undeclared> {
        let table = self.settled_one(rows, name)?.clone();
        Ok(self.having(rows, table.opened(openness)))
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
            Stage::Declared | Stage::Widened(..) | Stage::Altered(_) | Stage::Proving(_) => {
                return Err(Undeclared::Busy(name.clone()));
            }
            Stage::Settled => self.is_uncounted(rows, None)?,
        }
        table.stage = Stage::Leaving;
        table.since = since;
        Ok(self.having(rows, table))
    }

    /// These, in which the table of `rows`, called `name`, holds, which it
    /// is on its way to since `begun`: they alone, when it came through.
    fn settled(
        &self,
        rows: Rows,
        begun: Mark,
        (name, mark): (&Name, Mark),
    ) -> Result<Self, Undeclared> {
        let mut table = self.since(rows, (name, begun))?.clone();
        if table.stage != Stage::Settled {
            table.stage = Stage::Settled;
            table.sure = mark;
        }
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
            Stage::Widened(..) | Stage::Altered(_) | Stage::Proving(_) | Stage::Settled => {
                return Err(Undeclared::Busy(name.clone()));
            }
        }
        let mut fewer = self.clone();
        let _table = fewer.held.remove(&rows);
        // Nobody gives a sequence to a table that never came to hold or is on
        // its way out, nor counts by one of that.
        fewer.sequences = self.sequences.without_those_of(rows, None);
        Ok(fewer)
    }

    fn having(&self, rows: Rows, table: Table) -> Self {
        let mut held = self.held.clone();
        let _before = held.insert(rows, table);
        Self {
            held,
            sequences: self.sequences.clone(),
            types: self.types.clone(),
            domains: self.domains.clone(),
        }
    }

    /// The enumerated types.
    pub(crate) const fn enumerations(&self) -> &Enumerations {
        &self.types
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
        if let Some((there, _)) = self.domains.get(name) {
            return Err(Undeclared::TypeExists(there.clone()));
        }
        Ok(Self {
            types: self.types.with(name, labels.to_vec(), version)?,
            ..self.clone()
        })
    }

    /// The domains.
    pub(super) const fn domains(&self) -> &Domains {
        &self.domains
    }

    /// These and `domain`, called `name`, of the catalog of `version`.
    ///
    /// # Errors
    ///
    /// [`Undeclared::TypeExists`], and [`Undeclared::NoType`] when that is not there which
    /// it is one of.
    pub(super) fn confining(
        &self,
        name: &Name,
        domain: &Domain,
        version: u64,
    ) -> Result<Self, Undeclared> {
        if let Some((there, _)) = self.types.get(name) {
            return Err(Undeclared::TypeExists(there.clone()));
        }
        if let Some(over) = domain.over() {
            let _there = self.domains.found(over)?;
        }
        let domain = domain.of_kind_in(&self.types)?;
        Ok(Self {
            domains: self.domains.with(name, domain, version)?,
            ..self.clone()
        })
    }

    /// These, where the domain called `name` is `domain` from the catalog of `version` on.
    ///
    /// # Errors
    ///
    /// [`Undeclared::NoType`].
    pub(super) fn turned(
        &self,
        name: &Name,
        domain: &Domain,
        version: u64,
    ) -> Result<Self, Undeclared> {
        let domain = domain.of_kind_in(&self.types)?;
        Ok(Self {
            domains: self.domains.turned(name, domain, version)?,
            ..self.clone()
        })
    }

    /// These, where each column goes by its domain as `confine` says.
    ///
    /// # Errors
    ///
    /// Those of `confine`.
    pub(super) fn reconfined(
        &self,
        confine: impl Fn(&Column) -> Result<Column, Undeclared>,
    ) -> Result<Self, Undeclared> {
        let mut next = self.clone();
        for column in next.held.values_mut().flat_map(|table| &mut table.columns) {
            *column = confine(column)?;
        }
        Ok(next)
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

    /// These, where the enumerated type or the domain called just `name` is called `now`.
    ///
    /// # Errors
    ///
    /// [`Undeclared::NoType`] and [`Undeclared::TypeExists`].
    pub(super) fn retitled(&self, name: &Name, now: &Name) -> Result<Self, Undeclared> {
        let taken = self.types.get(now).map(|(there, _)| there);
        let taken = taken.or_else(|| Some(self.domains.get(now)?.0));
        if let Some(there) = taken.filter(|there| *there != name) {
            return Err(Undeclared::TypeExists(there.clone()));
        }
        if self.domains.get(name).is_some() {
            let domains = self.domains.renamed(name, now)?;
            return Ok(Self {
                domains,
                ..self.clone()
            });
        }
        let types = self.types.renamed(name, now)?;
        self.of_types(types, |kind, types| kind.renamed((name, now), types))
    }

    /// These without the enumerated type or the domain called just `name`.
    ///
    /// # Errors
    ///
    /// [`Undeclared::Typed`] when a column has values of it, and [`Undeclared::Confined`]
    /// when a domain goes by it.
    pub(super) fn unenumerating(
        &self,
        name: &Name,
        called: impl Fn(Rows) -> Name,
    ) -> Result<Self, Undeclared> {
        // A column of the domain has values of the type as well.
        if let Some(by) = self.domains.by(name) {
            return Err(Undeclared::Confined(by.clone()));
        }
        let mut columns = self.iter().flat_map(|(rows, table)| {
            let columns = table.columns.iter();
            columns.map(move |column| (rows, column))
        });
        let user = columns
            .find(|(_, column)| [column.enumerated(), column.domain()].contains(&Some(name)));
        if let Some((rows, column)) = user {
            let owner = (rows, column.property());
            return Err(Undeclared::Typed(called(rows), owner, name.clone()));
        }
        Ok(Self {
            types: self.types.without(name),
            domains: self.domains.without(name),
            ..self.clone()
        })
    }

    /// These of `types`, where each column and each domain has what `kind` makes of its
    /// type.
    fn of_types(
        &self,
        types: Enumerations,
        kind: impl Fn(&Kind, &Enumerations) -> Result<Kind, Undeclared>,
    ) -> Result<Self, Undeclared> {
        let mut next = self.clone();
        let mut columns = next.held.values_mut().flat_map(|table| &mut table.columns);
        columns.try_for_each(|column| {
            column.rekind(|before| kind(before, &types))?;
            Ok::<_, Undeclared>(())
        })?;
        next.domains.rekind(|before| kind(before, &types))?;
        Ok(Self { types, ..next })
    }

    /// These, where `restate` says again each clause of the rows beside it.
    ///
    /// # Errors
    ///
    /// The rows of one that it says nothing for, and what says that.
    pub(super) fn restated(
        &self,
        restate: impl Fn(Rows, &Clause) -> Option<Clause>,
    ) -> Result<Self, (Rows, Teller)> {
        let mut next = self.clone();
        for (rows, table) in &mut next.held {
            let restated = table.restate(|clause| restate(*rows, clause));
            restated.map_err(|teller| (*rows, teller))?;
        }
        Ok(next)
    }

    /// `column`, of the enumerated type that there is by the name of its own.
    fn typed(&self, column: &Column) -> Result<Column, Undeclared> {
        let mut typed = column.clone();
        typed.rekind(|kind| kind.by(&self.types))?;
        Ok(typed)
    }

    /// Nothing, unless `column` goes by a domain otherwise than that says now.
    ///
    /// # Errors
    ///
    /// [`Undeclared::Busy`].
    fn is_confined(&self, column: &Column) -> Result<(), Undeclared> {
        let astray = column.astray(|name| self.domains.said(name));
        astray.map_or(Ok(()), |name| Err(Undeclared::Busy(name.clone())))
    }

    /// The enumerated types and the domains that values of columns are of.
    fn used(&self) -> BTreeSet<&Name> {
        let columns = self.held.values().flat_map(|table| &table.columns);
        let names = columns.flat_map(|column| [column.enumerated(), column.domain()]);
        names.flatten().collect()
    }

    /// These, with those of the enumerated types and the domains of `other` as well that
    /// are called one of `names`, and those that they go by.
    pub(super) fn naming<'n>(self, names: impl Iterator<Item = &'n Name>, other: &Self) -> Self {
        let mut used: BTreeSet<_> = names.collect();
        used.extend(self.used());
        let domains = other.domains.only(&used);
        used.extend(domains.types());
        Self {
            types: other.types.only(&used),
            domains,
            ..self
        }
    }

    /// These, with the types of `other` as well that are called as none of these is, each
    /// of a version of its own after `last`, which is then that of the last one.
    pub(super) fn borrowing(&self, other: &Self, last: &mut u64) -> Self {
        Self {
            types: self.types.borrowing(&other.types, last),
            domains: self.domains.borrowing(&other.domains, last),
            ..self.clone()
        }
    }

    /// Those of `rows` alone, with the types that they have, and no
    /// sequence that is there by itself.
    pub(crate) fn only(&self, rows: impl Fn(Rows) -> bool) -> Self {
        let held = self.iter().filter(|(of, _)| rows(*of));
        Self {
            held: held.map(|(of, table)| (of, table.clone())).collect(),
            ..Self::default()
        }
        .naming(std::iter::empty(), self)
    }

    /// These, with those of `sequences` that are there by themselves in `other`.
    pub(super) fn with_sequences(self, sequences: &BTreeSet<Sequence>, other: &Self) -> Self {
        Self {
            sequences: other.sequences.only(sequences),
            ..self
        }
    }

    /// These, but for what no query that only reads goes by.
    pub(super) fn for_reading(&self) -> Self {
        let held = self.iter();
        Self {
            held: held
                .map(|(rows, table)| (rows, table.for_reading()))
                .collect(),
            ..Self::default()
        }
        .naming(std::iter::empty(), self)
    }

    /// These, none of which a query may go by to look at less.
    pub(super) fn unheeded(&self) -> Self {
        let held = self.iter().map(|(rows, table)| {
            let unheeded = Table {
                telling: Telling::Some,
                ..table.clone()
            };
            (rows, unheeded)
        });
        Self {
            held: held.collect(),
            ..self.clone()
        }
    }

    /// Whether one of them says less than it does of a graph that all is seen
    /// of.
    pub(super) fn hide(&self) -> bool {
        let mut held = self.held.values();
        held.any(|table| table.telling == Telling::Some)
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
            ..Self::default()
        };
        // What only hidden columns have is hidden with them.
        let used = self.used();
        let domains = self.domains.iter().map(|(name, _)| name);
        let free = self.types.iter().map(|(name, _)| name).chain(domains);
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
                .map(Column::property)
                .chain(references.flat_map(|reference| reference.key().properties()))
                .collect(),
        )
    }

    /// Appends `types | domains | count u32 | (rows u8 | label u16 | stage u8 (property u16)? |
    /// since u64 | sure u64 | openness u8 | orphan u8 | telling u8 | keys u32 (name | rank u8 | by)* |
    /// references u32 (reference)* | conditions u32 (condition)* |
    /// ends u32 (from u16 | to u16)* | columns u32 (property u16 | type | need u8 |
    /// storage u8 | has_preset u8 (preset)?)*)* | sequences`, the rows ascending.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> std::io::Result<()> {
        self.types.encode(out)?;
        self.domains.encode(out)?;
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
        let types = Enumerations::decode(reader)?;
        let mut tables = Self {
            domains: Domains::decode(reader, &types)?,
            types,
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
        if held.is_proving(reference.name()) && held.references.contains(reference) {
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
        referring.stage = Stage::Proving(reference.name().clone());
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
        if !(held.is_settled() || held.is_proving(reference)) {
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
        if held.is_proving(condition.name()) && held.conditions.contains(condition) {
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
        requiring.stage = Stage::Proving(condition.name().clone());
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
        if !(held.is_settled() || held.is_proving(condition)) {
            return Some(Err(Undeclared::Busy(name.clone())));
        }
        let mut fewer = held.clone();
        fewer.conditions.retain(|other| other.name() != condition);
        fewer.stage = Stage::Settled;
        fewer.since = since;
        Some(Ok(self.having(rows, fewer)))
    }

    /// These, where the reference or the condition `ruling` of the table of `rows`,
    /// called `name`, `binds` so from `since` on: all rows, once those are looked at
    /// that there are. They alone, when it does.
    fn prove(
        &self,
        rows: Rows,
        (ruling, binds): (&Name, Binds),
        (name, since): (&Name, Mark),
    ) -> Result<Self, Undeclared> {
        let held = self.held.get(&rows);
        let held = held.ok_or_else(|| Undeclared::Missing(name.clone()))?;
        if !(held.is_settled() || held.is_proving(ruling)) {
            return Err(Undeclared::Busy(name.clone()));
        }
        let mut proving = held.clone();
        let mut references = proving.references.iter_mut();
        let mut conditions = proving.conditions.iter_mut();
        let was = if let Some(one) = references.find(|one| one.name() == ruling) {
            mem::replace(one, one.binding(binds)).binds()
        } else if let Some(one) = conditions.find(|one| one.name() == ruling) {
            mem::replace(one, one.binding(binds)).binds()
        } else {
            return Err(Undeclared::NoKey(ruling.clone()));
        };
        if was == binds {
            return Ok(self.clone());
        }
        proving.stage = match binds {
            Binds::All => Stage::Proving(ruling.clone()),
            Binds::Written => Stage::Settled,
        };
        proving.since = since;
        Ok(self.having(rows, proving))
    }
}

/// The one of `all` whose place is the next byte.
fn choice<const N: usize, T: Copy>(reader: &mut Reader<'_>, all: [T; N]) -> Result<T, DecodeError> {
    let at = usize::from(reader.read::<u8>()?);
    all.get(at).copied().ok_or(DecodeError::Invalid)
}
