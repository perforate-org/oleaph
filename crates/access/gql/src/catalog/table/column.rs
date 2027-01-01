//! What the rows of a table keep under a property.

pub(crate) mod preset;

use leaph_gql::Value;
use leaph_gql::ast::{Expr, ValueType};
use leaph_gql_eval::store::NotStored;
use leaph_sql::schema::Steps;
use oleaph_codec::{DecodeError, Reader};
use oleaph_data::PropertyId;

use self::preset::{Filling, Giving, Mint, Preset};
use super::choice;
use super::kind::{Enumerations, Kind};
use super::rows::Rows;
use super::sequence::Sequence;
use crate::catalog::columns::Fixed;
use crate::catalog::mark::Mark;
use crate::catalog::name::Name;
use crate::catalog::permit::visible::Visible;
use crate::catalog::source::Clause;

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

/// What a column goes by that is of a domain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Under {
    name: Name,
    /// The version of the catalog in which the domain came to say so.
    said: u64,
    /// What fails for a value that does not keep to the rules, if there are any.
    rules: Option<Clause>,
    preset: Option<Preset>,
}

impl Under {
    /// That of the domain called `name`, whose `rules` say so of the column since the
    /// catalog of the version `said`. A column of it that says no other has `preset`.
    pub(crate) fn new(
        (name, said): (Name, u64),
        rules: Option<Clause>,
        preset: Option<Preset>,
    ) -> Self {
        Self {
            name,
            said,
            rules,
            preset,
        }
    }

    /// It, to whoever never reads the column.
    fn unseen(self) -> Self {
        Self {
            preset: None,
            ..self
        }
    }

    /// It, of the column for `property`.
    fn moved(&self, property: PropertyId) -> Self {
        Self {
            rules: self.rules.as_ref().map(|rules| rules.moved(property)),
            ..self.clone()
        }
    }

    /// Appends `name | said u64 | has_rules u8 clause? | has_preset u8 preset?`.
    fn encode(&self, out: &mut Vec<u8>) -> std::io::Result<()> {
        self.name.encode(out)?;
        out.extend_from_slice(&self.said.to_le_bytes());
        out.push(u8::from(self.rules.is_some()));
        self.rules.iter().try_for_each(|rules| rules.encode(out))?;
        out.push(u8::from(self.preset.is_some()));
        self.preset.iter().try_for_each(|preset| preset.encode(out))
    }

    /// Takes what [`Self::encode`] appended off the front of `reader`.
    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let name = Name::decode(reader)?;
        let said = reader.read()?;
        let is_ruled = choice(reader, [false, true])?;
        let rules = is_ruled.then(|| Clause::decode(reader)).transpose()?;
        let is_preset = choice(reader, [false, true])?;
        let preset = is_preset.then(|| Preset::decode(reader)).transpose()?;
        Ok(Self {
            name,
            said,
            rules,
            preset,
        })
    }
}

/// What each row of a table keeps under a property.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Column {
    property: PropertyId,
    /// The type of the values, whatever they are written as.
    kind: Kind,
    need: Need,
    storage: Storage,
    /// What a row has that says nothing of it, if it says that itself.
    preset: Option<Preset>,
    /// What it goes by as one of a domain, if it is.
    domain: Option<Under>,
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
            domain: None,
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

    /// It, whose values are of a domain that it goes by as `domain` says, or of none.
    pub(crate) fn confined(self, domain: Option<Under>) -> Self {
        Self { domain, ..self }
    }

    /// What the domain is called that it goes by otherwise than that says now, if it does:
    /// `said` has the version of the catalog in which one came to say what it does.
    pub(super) fn astray(&self, said: impl Fn(&Name) -> Option<u64>) -> Option<&Name> {
        let under = self.domain.as_ref()?;
        (said(&under.name) != Some(under.said)).then_some(&under.name)
    }

    /// What the domain is called that it is declared of, if it is of one: [`Self::kind`]
    /// is the type below that.
    #[must_use]
    pub fn domain(&self) -> Option<&Name> {
        self.domain.as_ref().map(|under| &under.name)
    }

    /// What fails for a value that does not keep to the rules of its domain, if there
    /// are any.
    pub(crate) fn rules(&self) -> Option<&Clause> {
        self.domain.as_ref()?.rules.as_ref()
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
    pub(super) fn seen(&self, rows: Rows, visible: &Visible) -> Option<Self> {
        // Whoever does not see all that it is computed of cannot tell what it is.
        let is_told = self.computed().is_none_or(|clause| {
            let mut reads = clause.properties();
            reads.all(|property| rows.are_shown(visible, property))
        });
        if !is_told {
            let is_shown = rows.may_be_shown(visible, self.property);
            return is_shown.then(|| self.unseen());
        }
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
    pub(super) fn unseen(&self) -> Self {
        Self {
            need: Need::Optional,
            domain: self.domain.clone().map(Under::unseen),
            ..self.clone().preset_to(None)
        }
    }

    /// What a row has that says nothing of it: its domain says so where it does not.
    #[must_use]
    pub fn filling(&self) -> Option<Filling<'_>> {
        self.fills().map(Preset::filling)
    }

    /// The same, if it says so itself.
    #[must_use]
    pub fn own_filling(&self) -> Option<Filling<'_>> {
        self.preset.as_ref().map(Preset::filling)
    }

    /// What says what a row has that says nothing of it.
    fn fills(&self) -> Option<&Preset> {
        let own = self.preset.as_ref();
        own.or_else(|| self.domain.as_ref()?.preset.as_ref())
    }

    /// How its values would lie with what they are of; `None` for those that take more
    /// bytes or fewer by what they are.
    pub(crate) fn lies(&self) -> Option<(PropertyId, Fixed)> {
        Some((self.property, self.kind.fixed()?))
    }

    /// What it keeps where `value` is written.
    pub(crate) fn stored(&self, value: Value) -> Result<Value, NotStored> {
        self.kind.stored(value)
    }

    /// What it keeps of `value`, which was written when it was of another type.
    pub(super) fn converted(&self, value: Value) -> Result<Value, NotStored> {
        self.kind.converted(value)
    }

    /// What a row that says nothing of it computes for it, unless that is
    /// [made](Self::mint) for the row.
    pub(crate) fn preset(&self) -> Option<&Expr> {
        if let Some(Preset::Source(preset, _)) = self.fills() {
            Some(preset)
        } else {
            None
        }
    }

    /// What it has in each row, computed from what else that has, if it is.
    #[must_use]
    pub const fn computed(&self) -> Option<&Clause> {
        if let Some(Preset::Computed(clause)) = &self.preset {
            Some(clause)
        } else {
            None
        }
    }

    /// What is made for a row of the table of `rows` that says nothing of it.
    pub(crate) fn mint(&self, rows: Rows) -> Option<Mint> {
        match self.fills() {
            Some(Preset::Uuid(uuids)) => Some(Mint::Uuid(*uuids)),
            Some(Preset::Next(sequence)) => Some(Mint::Number(*sequence)),
            Some(Preset::Number { .. }) => self.sequence(rows).map(Mint::Number),
            Some(Preset::Source(..) | Preset::Computed(_)) | None => None,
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

    /// What that is called.
    pub(crate) const fn sequence_name(&self) -> Option<&Name> {
        if let Some(Preset::Number { called, .. }) = &self.preset {
            Some(called)
        } else {
            None
        }
    }

    /// Whether its rows get the numbers of `sequence`, which is not its own.
    pub(crate) fn counts_by(&self, sequence: Sequence) -> bool {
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

    /// It, for `property` from the catalog of `mark` on. What numbers it by itself
    /// goes by that as well.
    pub(super) fn moved(&self, property: PropertyId, mark: Mark) -> Self {
        let preset = self.preset.clone().map(Preset::ended);
        let domain = self.domain.as_ref().map(|under| under.moved(property));
        let moved = Self {
            property,
            preset,
            domain,
            ..self.clone()
        };
        moved.begun(mark)
    }

    /// It, where the sequence of its own counts by `steps` from the catalog of `mark` on.
    pub(super) fn stepping(self, steps: Steps, mark: Mark) -> Self {
        let preset = self.preset.map(|preset| preset.stepping(steps, mark));
        Self { preset, ..self }
    }

    /// It, as it comes with the catalog of `mark`.
    pub(super) fn begun(self, mark: Mark) -> Self {
        let preset = self.preset.map(|preset| preset.begun(mark));
        Self { preset, ..self }
    }

    /// It, once `change` is made to its type.
    pub(super) fn rekind<E>(
        &mut self,
        change: impl FnOnce(&Kind) -> Result<Kind, E>,
    ) -> Result<(), E> {
        self.kind = change(&self.kind)?;
        Ok(())
    }

    /// Whether its values are of the type that those of `other` are of.
    pub(super) fn is_of_kind_of(&self, other: &Self) -> bool {
        self.kind == other.kind
    }

    /// Has its rows get the numbers of `sequence` by default, if there is one, and
    /// nothing else.
    pub(super) fn count_by(&mut self, sequence: Option<Sequence>) {
        self.preset = sequence.map(Preset::Next);
    }

    /// Has the sequence of its own be called `now`.
    pub(super) fn recall(&mut self, now: &Name) {
        self.preset = self.preset.take().map(|preset| preset.recalled(now));
    }

    /// Has `restate` say again each clause that it goes by; `None` when that says
    /// nothing for one.
    pub(super) fn restate(&mut self, restate: impl Fn(&Clause) -> Option<Clause>) -> Option<()> {
        if let Some(Preset::Computed(clause)) = &mut self.preset {
            *clause = restate(clause)?;
        }
        Some(())
    }

    /// Appends `property u16 | kind | is_required u8 | is_inline u8 | is_preset u8
    /// preset? | is_confined u8 domain?`.
    pub(super) fn encode(&self, out: &mut Vec<u8>) -> std::io::Result<()> {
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
        self.preset
            .iter()
            .try_for_each(|preset| preset.encode(out))?;
        out.push(u8::from(self.domain.is_some()));
        self.domain.iter().try_for_each(|domain| domain.encode(out))
    }

    /// Takes what [`Self::encode`] appended off the front of `reader`, where
    /// `types` are the enumerated ones that there are.
    pub(super) fn decode(
        reader: &mut Reader<'_>,
        types: &Enumerations,
    ) -> Result<Self, DecodeError> {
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
            domain: if choice(reader, [false, true])? {
                Some(Under::decode(reader)?)
            } else {
                None
            },
        })
    }
}
