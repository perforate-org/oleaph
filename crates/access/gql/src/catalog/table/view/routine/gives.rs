//! What a function gives.

use leaph_gql::ast::ValueType;
use leaph_sql::{Returns, Row, Rows, type_name};
use oleaph_codec::{DecodeError, Reader, put_bytes, put_count};

use crate::catalog::name::Name;
use crate::catalog::source::text;
use crate::catalog::table::choice;
use crate::catalog::table::kind::{Enumerations, Kind};

const VALUE: u8 = 0;
const COLUMNS: u8 = 1;
const TABLE: u8 = 2;
const TRIGGER: u8 = 3;

/// What a row is of those that a function gives.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Each {
    Value(Kind),
    /// These columns, by their names.
    Columns(Vec<(Box<str>, Kind)>),
    /// What a row is of the table of this name.
    Table(Name),
    /// What a trigger makes of the row that it is for.
    Trigger,
}

/// What a function gives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Gives {
    each: Each,
    rows: Rows,
}

impl Gives {
    /// What `returns` says; `None` when a type of its values cannot be kept.
    pub(super) fn new(returns: &Returns) -> Option<Self> {
        let each = match returns.row() {
            Row::Value(of) => Each::Value(Kind::new(of)?),
            Row::Columns(columns) => {
                let columns = columns.iter();
                let columns =
                    columns.map(|(name, of)| Some((name.as_str().into(), Kind::new(of)?)));
                Each::Columns(columns.collect::<Option<_>>()?)
            }
            Row::Table(name) => Each::Table(Name::new(name).ok()?),
            Row::Trigger => Each::Trigger,
        };
        let rows = returns.rows();
        Some(Self { each, rows })
    }

    /// It for whoever reads a statement, where `of` says what each type is.
    pub(super) fn returns<E>(
        &self,
        of: impl Fn(&Kind) -> Result<ValueType, E>,
    ) -> Result<Returns, E> {
        let row = match &self.each {
            Each::Value(kind) => Row::Value(of(kind)?),
            Each::Columns(columns) => {
                let columns = columns.iter();
                let columns = columns.map(|(name, kind)| Ok((name.to_string(), of(kind)?)));
                Row::Columns(columns.collect::<Result<_, E>>()?)
            }
            Each::Table(name) => Row::Table(name.to_string()),
            Each::Trigger => Row::Trigger,
        };
        Ok(Returns::new(row, self.rows))
    }

    /// The types of the values that it says itself.
    pub(super) fn kinds(&self) -> impl Iterator<Item = &Kind> {
        let (value, columns) = match &self.each {
            Each::Value(kind) => (Some(kind), &[][..]),
            Each::Columns(columns) => (None, columns.as_slice()),
            Each::Table(_) | Each::Trigger => (None, &[][..]),
        };
        value
            .into_iter()
            .chain(columns.iter().map(|(_, kind)| kind))
    }

    /// The table whose rows it gives.
    pub(super) const fn table(&self) -> Option<&Name> {
        match &self.each {
            Each::Table(name) => Some(name),
            Each::Value(_) | Each::Columns(_) | Each::Trigger => None,
        }
    }

    /// It, where the table called `name` is called `now`.
    pub(super) fn recalled(self, name: &Name, now: &Name) -> Self {
        if self.table() != Some(name) {
            return self;
        }
        let each = Each::Table(now.clone());
        Self { each, ..self }
    }

    /// Whether whoever reads what `before` gives may read this.
    pub(super) fn fits(&self, before: &Self) -> bool {
        let same = |one: &Kind, other: &Kind| type_name(one.says()) == type_name(other.says());
        self.rows == before.rows
            && match (&self.each, &before.each) {
                (Each::Columns(now), Each::Columns(was)) if now.len() > 1 => {
                    let mut pairs = now.iter().zip(was);
                    now.len() == was.len()
                        && pairs.all(|(one, other)| one.0 == other.0 && same(&one.1, &other.1))
                }
                (Each::Table(now), Each::Table(was)) => now == was,
                (Each::Trigger, Each::Trigger) => true,
                _ => {
                    let [own, other] = [self, before].map(Self::only);
                    own.zip(other).is_some_and(|(own, other)| same(own, other))
                }
            }
    }

    /// The type of the only value of a row, if it is no more than that.
    fn only(&self) -> Option<&Kind> {
        let mut kinds = self.kinds();
        kinds.next().filter(|_| kinds.next().is_none())
    }

    /// Whether a row is of several columns that it says itself.
    pub(super) fn is_of_columns(&self) -> bool {
        matches!(self.each, Each::Columns(_)) && self.only().is_none()
    }

    /// Appends `tag u8 | (kind | count u32 | (name | kind)* | name) | rows u8`.
    pub(super) fn encode(&self, out: &mut Vec<u8>) -> std::io::Result<()> {
        match &self.each {
            Each::Value(kind) => {
                out.push(VALUE);
                kind.encode(out)?;
            }
            Each::Columns(columns) => {
                out.push(COLUMNS);
                put_count(out, columns.len())?;
                for (name, kind) in columns {
                    put_bytes(out, name.as_bytes())?;
                    kind.encode(out)?;
                }
            }
            Each::Table(name) => {
                out.push(TABLE);
                name.encode(out)?;
            }
            Each::Trigger => out.push(TRIGGER),
        }
        out.push(match self.rows {
            Rows::First => 0,
            Rows::All => 1,
        });
        Ok(())
    }

    /// Takes what [`Self::encode`] appended off the front of `reader`, where `types` are
    /// the enumerated ones that there are.
    pub(super) fn decode(
        reader: &mut Reader<'_>,
        types: &Enumerations,
    ) -> Result<Self, DecodeError> {
        let each = match reader.read::<u8>()? {
            VALUE => Each::Value(Kind::decode(reader, types)?),
            COLUMNS => {
                let columns = (0..reader.read::<u32>()?)
                    .map(|_| Ok((text(reader)?.into(), Kind::decode(reader, types)?)));
                Each::Columns(columns.collect::<Result<_, DecodeError>>()?)
            }
            TABLE => Each::Table(Name::decode(reader)?),
            TRIGGER => Each::Trigger,
            other => return Err(DecodeError::Tag(other)),
        };
        let rows = choice(reader, [Rows::First, Rows::All])?;
        Ok(Self { each, rows })
    }
}
