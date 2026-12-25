//! Which properties the graph keeps with the vertices themselves (`STORAGE
//! INLINE`), and under which numbers.
//!
//! A value lies where its property and its type say, whatever the vertex
//! carries: in the column of the two, or in the vertex's record when there is
//! no such column. So whoever knows the columns there are knows the one place
//! where it may be, but for what was written before its column came, which
//! stays in the record until it is written again.
//!
//! A column is there for good, and no other gets its number. Whoever knows
//! of fewer than whoever wrote is told so by the mark of the vertex's
//! partition ([`Mark`](crate::Mark)).

use lara_graph::ValueKind;
use leaph_gql::Value;
use oleaph_codec::{DecodeError, Reader};
use oleaph_data::{PropertyId, Record};
use oleaph_graph::{AnyProperty, Change, FIRST_NAMED, GlobalVertexId, PropertyValue};

use super::Fixed;

/// The columns, each at the place that its number says.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Columns(Vec<(PropertyId, Fixed)>);

/// Something that a vertex has in a column.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cell {
    column: AnyProperty,
    value: PropertyValue,
}

/// What a vertex keeps, by where: in its record, and in columns.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Parted {
    pub record: Record,
    /// By their numbers, ascending.
    pub cells: Vec<Cell>,
}

impl Cell {
    /// What the graph has in a column, as it said it.
    pub(crate) const fn new(column: AnyProperty, value: PropertyValue) -> Self {
        Self { column, value }
    }

    /// The change that has `vertex` have it.
    #[must_use]
    pub const fn set(&self, vertex: GlobalVertexId) -> Change {
        Change::SetProperty {
            vertex,
            property: self.column,
            value: self.value,
        }
    }

    /// The change that has `vertex` have nothing in the column.
    #[must_use]
    pub const fn cleared(&self, vertex: GlobalVertexId) -> Change {
        Change::RemoveProperty {
            vertex,
            property: self.column,
            of: self.value.value_type(),
        }
    }

    /// Whether `other` is in the same column.
    pub(crate) fn is_beside(&self, other: &Self) -> bool {
        self.column == other.column
    }
}

impl Fixed {
    /// What the graph keeps as `packed`, a number that [`Self::pack`] made.
    fn kept(self, packed: u64) -> Option<PropertyValue> {
        let bytes = packed.to_be_bytes();
        let from = bytes.len().checked_sub(self.width().into())?;
        PropertyValue::kept(ValueKind::RawBytes, bytes.get(from..)?).ok()
    }

    /// The value that the graph keeps as `kept`; `None` when it is none of
    /// these.
    fn read(self, kept: &PropertyValue) -> Option<Value> {
        let mut bytes = [0; 8];
        let own = kept.bytes();
        let from = bytes.len().checked_sub(own.len())?;
        bytes.get_mut(from..)?.copy_from_slice(own);
        (own.len() == usize::from(self.width())).then_some(())?;
        self.unpack(u64::from_be_bytes(bytes))
    }
}

impl Columns {
    /// Whether there are none.
    pub(crate) const fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// These, and each of `more` that is none of them, as far as there are
    /// numbers.
    pub(in crate::catalog) fn with(&self, more: impl Iterator<Item = (PropertyId, Fixed)>) -> Self {
        let mut columns = self.clone();
        for column in more {
            let is_free = number(columns.0.len()).is_some();
            if is_free && !columns.0.contains(&column) {
                columns.0.push(column);
            }
        }
        columns
    }

    /// Each, with its number.
    fn numbered(&self) -> impl Iterator<Item = (AnyProperty, PropertyId, Fixed)> {
        let numbers = (0..).map_while(number);
        let columns = numbers.zip(&self.0);
        columns.map(|(number, (property, fixed))| (number, *property, *fixed))
    }

    /// Those that a value of `property` may be in.
    pub(crate) fn of(&self, property: PropertyId) -> impl Iterator<Item = AnyProperty> {
        let own = self.numbered().filter(move |(_, of, _)| *of == property);
        own.map(|(number, ..)| number)
    }

    /// Where the values of `record` lie.
    pub(crate) fn part(&self, record: &Record) -> Parted {
        if self.is_empty() {
            return Parted {
                record: record.clone(),
                cells: Vec::new(),
            };
        }
        let cells = self.numbered().filter_map(|(column, property, fixed)| {
            let value = Value::from_binary_bytes(record.get(property)?).ok()?;
            let value = fixed.kept(fixed.pack(&value)?)?;
            Some((property, Cell { column, value }))
        });
        let (parted, cells): (Vec<_>, _) = cells.unzip();
        let rest = parted.into_iter();
        Parted {
            record: rest.fold(record.clone(), |rest, property| rest.without(property)),
            cells,
        }
    }

    /// The property that `cell` is of, and its value; `None` in a column that
    /// is none of these.
    pub(crate) fn read(&self, cell: &Cell) -> Option<(PropertyId, Vec<u8>)> {
        let place = cell.column.id().checked_sub(FIRST_NAMED)?;
        let (property, fixed) = self.0.get(usize::from(place))?;
        let value = fixed.read(&cell.value)?;
        Some((*property, value.to_binary_bytes().ok()?))
    }

    /// `record` and what `cells` have besides; `None` when one of them is in
    /// a column that is none of these.
    pub(crate) fn whole(&self, record: Record, cells: &[Cell]) -> Option<Record> {
        if cells.is_empty() {
            return Some(record);
        }
        let cells = cells.iter().map(|cell| self.read(cell));
        let cells: Vec<_> = cells.collect::<Option<_>>()?;
        let loose = record.iter();
        let loose = loose.map(|(property, value)| (property, value.to_vec()));
        Record::of(loose.chain(cells)).ok()
    }

    /// Appends `count u32 | (property u16 | kind u8)*`.
    pub(super) fn encode(&self, out: &mut Vec<u8>) -> std::io::Result<()> {
        let count = u32::try_from(self.0.len()).map_err(std::io::Error::other)?;
        out.extend_from_slice(&count.to_le_bytes());
        for column in &self.0 {
            super::encode_column(*column, out);
        }
        Ok(())
    }

    /// Takes what [`Self::encode`] appended off the front of `reader`.
    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let mut columns = Self::default();
        for _ in 0..reader.read::<u32>()? {
            let column = super::decode_column(reader)?;
            let longer = columns.with(std::iter::once(column));
            if longer == columns {
                return Err(DecodeError::Invalid);
            }
            columns = longer;
        }
        Ok(columns)
    }
}

/// The number of the column at `place`, if there may be so many.
fn number(place: usize) -> Option<AnyProperty> {
    let number = FIRST_NAMED.checked_add(u16::try_from(place).ok()?)?;
    // The last has no place in the graph.
    (number < u16::MAX).then(|| AnyProperty::new(number))
}
