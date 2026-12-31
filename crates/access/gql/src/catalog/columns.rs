//! Which properties the graph keeps with the vertices themselves (`STORAGE
//! INLINE`), under which numbers, and the types that such values are of.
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
use leaph_gql::ast::{CmpOp, ValueType};
use leaph_gql::value::moment::Moment;
use leaph_gql_eval::scalar::eval_compare_expr;
use oleaph_codec::{DecodeError, Reader, put_count};
use oleaph_data::{PropertyId, Record};
use oleaph_graph::{AnyProperty, Bounds, Change, FIRST_NAMED, GlobalVertexId, PropertyValue};

/// The columns, each at the place that its number says.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Columns(Vec<(PropertyId, Fixed)>);

/// Something that a vertex has in a column.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Cell {
    column: AnyProperty,
    value: PropertyValue,
}

/// What a vertex keeps, by where: in its record, and in columns.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Parted {
    record: Record,
    /// By their numbers, ascending.
    cells: Vec<Cell>,
}

/// What is to be written for a vertex to have its properties where they
/// belong.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Laying {
    /// What its record is to be, if that is another.
    record: Option<Record>,
    /// What it is to have in columns that had something else or nothing.
    set: Vec<Cell>,
    /// What it had in columns that are to have nothing.
    cleared: Vec<Cell>,
}

impl Laying {
    /// What the record of the vertex is to be, if that is to be written.
    pub(crate) const fn record(&self) -> Option<&Record> {
        self.record.as_ref()
    }

    /// It, for a vertex that is to have `cells` too, which are in none of these
    /// columns.
    pub(crate) fn beside(mut self, cells: &[Cell]) -> Self {
        self.set.extend_from_slice(cells);
        self
    }

    /// What is to be done to the columns of `vertex`, which it is, that only
    /// programs know of.
    pub(crate) fn of_programs(&self, vertex: GlobalVertexId) -> impl Iterator<Item = Change> {
        let cells = self.set.iter().filter(|cell| cell.is_of_program());
        cells.map(move |cell| cell.set(vertex))
    }

    /// Whether nothing is to be written.
    pub(crate) const fn is_empty(&self) -> bool {
        self.record.is_none() && self.set.is_empty() && self.cleared.is_empty()
    }

    /// What is to be done to the columns of `vertex`, which it is.
    pub(crate) fn changes(&self, vertex: GlobalVertexId) -> impl Iterator<Item = Change> {
        let cleared = self.cleared.iter().map(move |cell| cell.cleared(vertex));
        cleared.chain(self.set.iter().map(move |cell| cell.set(vertex)))
    }
}

impl Cell {
    /// What the graph has in a column, as it said it.
    pub(crate) const fn new(column: AnyProperty, value: PropertyValue) -> Self {
        Self { column, value }
    }

    /// Whether a program numbered the property that it is of: no query sees
    /// what it is.
    pub(crate) const fn is_of_program(&self) -> bool {
        self.column.id() < FIRST_NAMED
    }

    /// The change that has `vertex` have it.
    const fn set(&self, vertex: GlobalVertexId) -> Change {
        Change::SetProperty {
            vertex,
            property: self.column,
            value: self.value,
        }
    }

    /// The change that has `vertex` have nothing in the column.
    const fn cleared(&self, vertex: GlobalVertexId) -> Change {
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

impl Columns {
    /// Whether there are none.
    pub(super) const fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// These, and each of `more` that is none of them, as far as there are
    /// numbers.
    pub(super) fn with(&self, more: impl Iterator<Item = (PropertyId, Fixed)>) -> Self {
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
    pub(super) fn of(&self, property: PropertyId) -> impl Iterator<Item = AnyProperty> {
        let own = self.numbered().filter(move |(_, of, _)| *of == property);
        own.map(|(number, ..)| number)
    }

    /// For each that a value of `property` may be in, where it has those that
    /// compare with others as each of `compared` says, as far as that is a
    /// stretch of them.
    pub(super) fn bounds(
        &self,
        property: PropertyId,
        compared: &[(CmpOp, Value)],
    ) -> impl Iterator<Item = Bounds> {
        let own = self.numbered().filter(move |(_, of, _)| *of == property);
        own.filter_map(|(column, _, fixed)| {
            let mut spans = compared
                .iter()
                .filter_map(|(op, with)| fixed.span(*op, with));
            let first = spans.next()?;
            let (low, high) = spans.fold(first, |(low, high), (from, to)| {
                (low.max(from), high.min(to))
            });
            let bounds = Bounds::new(column, fixed.kept(low)?, fixed.kept(high)?);
            // What compares with nothing is for the condition to refuse.
            let (least, most) = fixed.ends()?;
            Some(bounds.among(fixed.kept(least)?, fixed.kept(most)?))
        })
    }

    /// Whether something in `record` is of a property that one of these is for.
    pub(super) fn are_for_any(&self, record: &Record) -> bool {
        let mut properties = record.iter().map(|(property, _)| property);
        !self.is_empty() && properties.any(|property| self.of(property).next().is_some())
    }

    /// Where the values of `record` lie.
    fn part(&self, record: &Record) -> Parted {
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

    /// What is to be written for a new vertex to have `all`.
    pub(super) fn laying(&self, all: &Record) -> Laying {
        let Parted { record, cells } = self.part(all);
        Laying {
            record: (!record.is_empty()).then_some(record),
            set: cells,
            cleared: Vec::new(),
        }
    }

    /// What is to be written for a vertex to have `after` that has `before`:
    /// of that, what is in its record is `loose`, if something there belongs
    /// in a column.
    pub(super) fn relaying(
        &self,
        (before, loose): (&Record, Option<&Record>),
        after: &Record,
    ) -> Laying {
        let (mut before, after) = (self.part(before), self.part(after));
        if let Some(loose) = loose {
            let is_loose = |cell: &Cell| {
                let property = self.read(cell).map(|(property, _)| property);
                property.is_some_and(|property| loose.get(property).is_some())
            };
            before.cells.retain(|cell| !is_loose(cell));
            before.record = loose.clone();
        }
        let stays = |cell: &Cell| after.cells.iter().any(|other| other.is_beside(cell));
        let cleared = before.cells.iter().filter(|cell| !stays(cell));
        let cleared = cleared.copied().collect();
        let set = after
            .cells
            .iter()
            .filter(|cell| !before.cells.contains(cell));
        Laying {
            set: set.copied().collect(),
            record: (before.record != after.record).then_some(after.record),
            cleared,
        }
    }

    /// What `column` is for.
    fn at(&self, column: AnyProperty) -> Option<&(PropertyId, Fixed)> {
        let place = column.id().checked_sub(FIRST_NAMED)?;
        self.0.get(usize::from(place))
    }

    /// The property that the values in `column` are of.
    pub(super) fn property(&self, column: AnyProperty) -> Option<PropertyId> {
        self.at(column).map(|(property, _)| *property)
    }

    /// The property that `cell` is of, and its value; `None` in a column that
    /// is none of these.
    pub(super) fn read(&self, cell: &Cell) -> Option<(PropertyId, Vec<u8>)> {
        let (property, fixed) = self.at(cell.column)?;
        let value = fixed.read(&cell.value)?;
        Some((*property, value.to_binary_bytes().ok()?))
    }

    /// `record` and what `cells` have besides; `None` when one of them is in
    /// a column that is none of these.
    pub(super) fn whole(&self, record: Record, cells: &[Cell]) -> Option<Record> {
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
        put_count(out, self.0.len())?;
        for (property, fixed) in &self.0 {
            encode_column((Some(*property), *fixed), out);
        }
        Ok(())
    }

    /// Takes what [`Self::encode`] appended off the front of `reader`.
    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let mut columns = Self::default();
        for _ in 0..reader.read::<u32>()? {
            let (property, fixed) = decode_column(reader)?;
            let column = (property.ok_or(DecodeError::Invalid)?, fixed);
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

/// The values that take as many bytes whatever they are, by their type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Fixed {
    Bool,
    Int8,
    Int16,
    Int32,
    Int64,
    Uint8,
    Uint16,
    Uint32,
    Uint64,
    Float32,
    Float64,
    Date,
    Time,
    LocalTime,
    /// Those that nanoseconds since 1970 reach in 8 bytes, as of the next
    /// two.
    DateTime,
    LocalDateTime,
    /// Those of no offset, which is what a table keeps.
    ZonedDateTime,
}

impl Fixed {
    /// Each, at the place that is its tag.
    pub(super) const ALL: [Self; 17] = [
        Self::Bool,
        Self::Int8,
        Self::Int16,
        Self::Int32,
        Self::Int64,
        Self::Uint8,
        Self::Uint16,
        Self::Uint32,
        Self::Uint64,
        Self::Float32,
        Self::Float64,
        Self::Date,
        Self::Time,
        Self::LocalTime,
        Self::DateTime,
        Self::LocalDateTime,
        Self::ZonedDateTime,
    ];

    /// The values of `kind`, if they are such.
    #[expect(
        clippy::wildcard_enum_match_arm,
        reason = "no other type has values of a fixed width that are worth it"
    )]
    pub(crate) fn of(kind: &ValueType) -> Option<Self> {
        Some(match kind {
            ValueType::NotNull(inner) => return Self::of(inner),
            ValueType::Bool { .. } => Self::Bool,
            ValueType::Int8 { .. } => Self::Int8,
            ValueType::Int16 { .. } => Self::Int16,
            ValueType::Int32 { .. } => Self::Int32,
            ValueType::Int64 { .. } => Self::Int64,
            ValueType::Uint8 { .. } => Self::Uint8,
            ValueType::Uint16 { .. } => Self::Uint16,
            ValueType::Uint32 { .. } => Self::Uint32,
            ValueType::Uint64 { .. } => Self::Uint64,
            ValueType::Float32 { .. } => Self::Float32,
            ValueType::Float64 { .. } => Self::Float64,
            ValueType::Date => Self::Date,
            ValueType::Time => Self::Time,
            ValueType::LocalTime { .. } => Self::LocalTime,
            ValueType::DateTime => Self::DateTime,
            ValueType::LocalDateTime { .. } | ValueType::Timestamp => Self::LocalDateTime,
            ValueType::ZonedDateTime { .. } => Self::ZonedDateTime,
            _ => return None,
        })
    }

    /// How many bytes one takes.
    pub(super) const fn width(self) -> u8 {
        match self {
            Self::Bool | Self::Int8 | Self::Uint8 => 1,
            Self::Int16 | Self::Uint16 => 2,
            Self::Int32 | Self::Uint32 | Self::Float32 | Self::Date => 4,
            // The nanoseconds of a day are fewer than 2^47.
            Self::Time | Self::LocalTime => 6,
            Self::Int64
            | Self::Uint64
            | Self::Float64
            | Self::DateTime
            | Self::LocalDateTime
            | Self::ZonedDateTime => 8,
        }
    }

    /// `value` as a number of that width, in the order of the values; `None`
    /// for one that is not of these.
    pub(super) fn pack(self, value: &Value) -> Option<u64> {
        Some(match (self, value) {
            (Self::Bool, Value::Bool(value)) => u64::from(*value),
            (Self::Int8, Value::Int8(value)) => (value.cast_unsigned() ^ (1 << 7)).into(),
            (Self::Int16, Value::Int16(value)) => (value.cast_unsigned() ^ (1 << 15)).into(),
            (Self::Int32, Value::Int32(value)) | (Self::Date, Value::Date(value)) => {
                (value.cast_unsigned() ^ (1 << 31)).into()
            }
            (Self::Int64, Value::Int64(value)) => signed(*value),
            (Self::Uint8, Value::Uint8(value)) => (*value).into(),
            (Self::Uint16, Value::Uint16(value)) => (*value).into(),
            (Self::Uint32, Value::Uint32(value)) => (*value).into(),
            (Self::Uint64, Value::Uint64(value)) => *value,
            (Self::Float32, Value::Float32(value)) => {
                let bits = value.to_bits();
                let turned = if bits >> 31 == 0 { 1 << 31 } else { u32::MAX };
                (bits ^ turned).into()
            }
            (Self::Float64, Value::Float64(value)) => {
                let bits = value.to_bits();
                let turned = if bits >> 63 == 0 { 1 << 63 } else { u64::MAX };
                bits ^ turned
            }
            (Self::Time, Value::Time(nanos)) | (Self::LocalTime, Value::LocalTime(nanos)) => {
                (*nanos >> 48 == 0).then_some(*nanos)?
            }
            (Self::DateTime, Value::DateTime(seconds, nanos))
            | (Self::LocalDateTime, Value::LocalDateTime(seconds, nanos))
            | (Self::ZonedDateTime, Value::ZonedDateTime(seconds, nanos, 0)) => {
                let Moment::Within(moment) = Moment::of(*seconds, *nanos)? else {
                    return None;
                };
                signed(moment)
            }
            _ => return None,
        })
    }

    /// The value that [`Self::pack`] made `packed` of.
    pub(super) fn unpack(self, packed: u64) -> Option<Value> {
        let moment = || Moment::Within(unsigned(packed)).parts();
        let int = || Some((u32::try_from(packed).ok()? ^ (1 << 31)).cast_signed());
        Some(match self {
            Self::Bool => Value::Bool(packed != 0),
            Self::Int8 => Value::Int8((u8::try_from(packed).ok()? ^ (1 << 7)).cast_signed()),
            Self::Int16 => Value::Int16((u16::try_from(packed).ok()? ^ (1 << 15)).cast_signed()),
            Self::Int32 => Value::Int32(int()?),
            Self::Date => Value::Date(int()?),
            Self::Int64 => Value::Int64(unsigned(packed)),
            Self::Uint8 => Value::Uint8(packed.try_into().ok()?),
            Self::Uint16 => Value::Uint16(packed.try_into().ok()?),
            Self::Uint32 => Value::Uint32(packed.try_into().ok()?),
            Self::Uint64 => Value::Uint64(packed),
            Self::Float32 => {
                let bits = u32::try_from(packed).ok()?;
                let bits = if bits >> 31 == 0 {
                    !bits
                } else {
                    bits ^ 1 << 31
                };
                Value::Float32(f32::from_bits(bits))
            }
            Self::Float64 => {
                let bits = if packed >> 63 == 0 {
                    !packed
                } else {
                    packed ^ 1 << 63
                };
                Value::Float64(f64::from_bits(bits))
            }
            Self::Time => Value::Time(packed),
            Self::LocalTime => Value::LocalTime(packed),
            Self::DateTime => {
                let (seconds, nanos) = moment();
                Value::DateTime(seconds, nanos)
            }
            Self::LocalDateTime => {
                let (seconds, nanos) = moment();
                Value::LocalDateTime(seconds, nanos)
            }
            Self::ZonedDateTime => {
                let (seconds, nanos) = moment();
                Value::ZonedDateTime(seconds, nanos, 0)
            }
        })
    }

    /// The first and the last number that a value goes by which compares with
    /// others: of the floats, all but NaN, which is past either infinity.
    fn ends(self) -> Option<(u64, u64)> {
        let floats = |least, most| Some((self.pack(&least)?, self.pack(&most)?));
        match self {
            Self::Float32 => floats(
                Value::Float32(f32::NEG_INFINITY),
                Value::Float32(f32::INFINITY),
            ),
            Self::Float64 => floats(
                Value::Float64(f64::NEG_INFINITY),
                Value::Float64(f64::INFINITY),
            ),
            Self::Bool => Some((0, 1)),
            Self::Int8
            | Self::Int16
            | Self::Int32
            | Self::Int64
            | Self::Uint8
            | Self::Uint16
            | Self::Uint32
            | Self::Uint64
            | Self::Date
            | Self::Time
            | Self::LocalTime
            | Self::DateTime
            | Self::LocalDateTime
            | Self::ZonedDateTime => {
                let bits = u32::from(self.width()).saturating_mul(8);
                Some((0, u64::MAX.unbounded_shr(64_u32.saturating_sub(bits))))
            }
        }
    }

    /// The numbers, from one to another, of the values that compare `with` one
    /// as `op` says; the first is after the last when there are none. `None`
    /// where they are no stretch, or do not compare.
    fn span(self, op: CmpOp, with: &Value) -> Option<(u64, u64)> {
        let (least, most) = self.ends()?;
        let all = (u128::from(least), u128::from(most).saturating_add(1));
        let first = |of| {
            first_of(all, |packed| {
                let value = self.unpack(packed)?;
                match eval_compare_expr(value, of, with.clone()) {
                    Ok(Value::Bool(is)) => Some(is),
                    _ => None,
                }
            })
        };
        let (from, to) = match op {
            CmpOp::Gt | CmpOp::Ge => (first(op)?, all.1),
            CmpOp::Lt => (all.0, first(CmpOp::Ge)?),
            CmpOp::Le => (all.0, first(CmpOp::Gt)?),
            CmpOp::Eq => (first(CmpOp::Ge)?, first(CmpOp::Gt)?),
            CmpOp::Ne => return None,
        };
        if from == to {
            return Some((1, 0));
        }
        Some((from.try_into().ok()?, to.checked_sub(1)?.try_into().ok()?))
    }

    /// What the graph keeps as `packed`, a number that [`Self::pack`] made.
    pub(super) fn kept(self, packed: u64) -> Option<PropertyValue> {
        let bytes = packed.to_be_bytes();
        let from = bytes.len().checked_sub(self.width().into())?;
        PropertyValue::kept(ValueKind::RawBytes, bytes.get(from..)?).ok()
    }

    /// The value that the graph keeps as `kept`; `None` when it is none of
    /// these.
    pub(super) fn read(self, kept: &PropertyValue) -> Option<Value> {
        let mut bytes = [0; 8];
        let own = kept.bytes();
        let from = bytes.len().checked_sub(own.len())?;
        bytes.get_mut(from..)?.copy_from_slice(own);
        (own.len() == usize::from(self.width())).then_some(())?;
        self.unpack(u64::from_be_bytes(bytes))
    }
}

/// The first of the numbers `from` one on and before `to` another of which
/// `is` holds, as it then does of each after that; `to` when it holds of none.
/// `None` where it does not tell.
fn first_of((mut from, mut to): (u128, u128), is: impl Fn(u64) -> Option<bool>) -> Option<u128> {
    while from < to {
        let middle = from.midpoint(to);
        if is(middle.try_into().ok()?)? {
            to = middle;
        } else {
            from = middle.checked_add(1)?;
        }
    }
    Some(from)
}

/// `value` so that the order stays as it is.
const fn signed(value: i64) -> u64 {
    value.cast_unsigned() ^ (1 << 63)
}

/// What [`signed`] made `value` of.
const fn unsigned(value: u64) -> i64 {
    (value ^ (1 << 63)).cast_signed()
}

/// Set in the kind of a column that is hidden.
pub(super) const HIDDEN: u8 = 1 << 7;

/// Appends `property u16 | kind u8`. The kind of a column that is hidden has
/// its highest bit set, and its property is 0.
pub(super) fn encode_column((property, fixed): (Option<PropertyId>, Fixed), out: &mut Vec<u8>) {
    let tag = Fixed::ALL.iter().position(|kind| *kind == fixed);
    let tag = tag.and_then(|tag| u8::try_from(tag).ok());
    let tag = tag.unwrap_or(u8::MAX);
    let shown = property.map(|property| (property.get(), tag));
    let (number, tag) = shown.unwrap_or_else(|| (0, tag.saturating_add(HIDDEN)));
    out.extend_from_slice(&number.to_le_bytes());
    out.push(tag);
}

/// Takes what [`encode_column`] appended off the front of `reader`.
pub(super) fn decode_column(
    reader: &mut Reader<'_>,
) -> Result<(Option<PropertyId>, Fixed), DecodeError> {
    let (property, tag) = (reader.read()?, reader.read::<u8>()?);
    let property = match (tag & HIDDEN, property) {
        (0, property) => Some(PropertyId::new(property)),
        (_, 0) => None,
        _ => return Err(DecodeError::Invalid),
    };
    let fixed = Fixed::ALL.get(usize::from(tag & !HIDDEN));
    Ok((property, *fixed.ok_or(DecodeError::Invalid)?))
}

#[cfg(test)]
pub(super) mod tests {
    use leaph_gql::parser::parse_value_type;
    use leaph_gql::value::cmp::compare_values;
    use proptest::prelude::*;

    use super::*;

    const AGE: PropertyId = PropertyId::new(3);
    const NAME: PropertyId = PropertyId::new(5);

    /// What a vertex has: each `(property, value)`.
    fn having<const N: usize>(all: [(PropertyId, Value); N]) -> Record {
        let all = all.map(|(of, value)| (of, value.to_binary_bytes().unwrap()));
        Record::of(all).unwrap()
    }

    /// Two for ages of either width, and one for whether there is a name.
    fn columns() -> Columns {
        let all = [
            (AGE, Fixed::Int16),
            (AGE, Fixed::Int32),
            (NAME, Fixed::Bool),
        ];
        Columns::default().with(all.into_iter())
    }

    /// `value` in the column at `place`.
    fn cell(place: u16, value: &[u8]) -> Cell {
        let value = PropertyValue::kept(ValueKind::RawBytes, value).unwrap();
        Cell::new(number(place.into()).unwrap(), value)
    }

    #[test]
    fn a_column_keeps_its_number() {
        let columns = columns();
        assert_eq!(columns.with(std::iter::once((AGE, Fixed::Int32))), columns);
        let more = columns.with([(NAME, Fixed::Int16), (AGE, Fixed::Bool)].into_iter());
        let numbers = |all: &Columns, of| {
            let numbers = all.of(of).map(|number| number.id() - FIRST_NAMED);
            numbers.collect::<Vec<_>>()
        };
        assert_eq!(numbers(&columns, AGE), [0, 1]);
        assert_eq!(numbers(&more, AGE), [0, 1, 4]);
        assert_eq!(numbers(&more, NAME), [2, 3]);
    }

    #[test]
    fn there_are_as_many_columns_as_numbers() {
        let last = usize::from(u16::MAX - FIRST_NAMED);
        let highest = AnyProperty::new(u16::MAX - 1);
        assert_eq!(number(last - 1), Some(highest));
        assert_eq!(number(last), None);
        let last_but_one = Columns(vec![(AGE, Fixed::Int16); last - 1]);
        let more = [(AGE, Fixed::Bool), (NAME, Fixed::Bool)];
        assert_eq!(last_but_one.with(more.into_iter()).0.len(), last);
    }

    #[test]
    fn a_value_is_where_its_property_and_type_say() {
        let columns = columns();
        for (value, cells) in [
            (Value::Int16(1), vec![cell(0, &[0x80, 1])]),
            (Value::Int32(1), vec![cell(1, &[0x80, 0, 0, 1])]),
            (Value::Int64(1), vec![]),
        ] {
            let all = having([(AGE, value), (NAME, Value::Text("Ann".into()))]);
            let parted = columns.part(&all);
            let expected = if cells.is_empty() { 2 } else { 1 };
            assert_eq!(parted.record.iter().count(), expected, "{cells:?}");
            assert_eq!(parted.cells, cells);
            assert_eq!(columns.whole(parted.record, &cells), Some(all.clone()));
            let laid = columns.laying(&all);
            assert_eq!((laid.set, laid.cleared), (cells, vec![]));
        }
        let small = having([(AGE, Value::Int16(1))]);
        assert_eq!(columns.laying(&small).record(), None, "nothing is left");
        assert_eq!(Columns::default().laying(&small).record(), Some(&small));
    }

    #[test]
    fn a_cell_of_no_column_is_not_read() {
        let columns = columns();
        for cell in [
            cell(3, &[1]),
            cell(0, &[1]),
            cell(0, &[0x80, 0, 0, 1]),
            Cell::new(AnyProperty::new(FIRST_NAMED - 1), cell(2, &[1]).value),
        ] {
            assert_eq!(columns.read(&cell), None, "{cell:?}");
            assert_eq!(columns.whole(Record::default(), &[cell]), None);
        }
        assert!(columns.read(&cell(2, &[1])).is_some());
    }

    #[test]
    fn only_what_becomes_another_is_written() {
        let columns = columns();
        let named = |age| having([(AGE, age), (NAME, Value::Text("Ann".into()))]);
        let (one, two) = (named(Value::Int16(1)), named(Value::Int16(2)));
        assert_eq!(columns.relaying((&one, None), &one), Laying::default());
        let set = vec![cell(0, &[0x80, 2])];
        let changed = columns.relaying((&one, None), &two);
        let expected = Laying {
            set,
            ..Laying::default()
        };
        assert_eq!(changed, expected);
        // It is in another column then.
        let wider = columns.relaying((&one, None), &named(Value::Int32(1)));
        assert_eq!(wider.cleared, [cell(0, &[0x80, 1])]);
        assert_eq!(wider.set, [cell(1, &[0x80, 0, 0, 1])]);
        assert_eq!(wider.record(), None);
        let vertex = GlobalVertexId::from_bits(7).unwrap();
        let written: Vec<_> = wider.changes(vertex).collect();
        assert!(
            matches!(
                written[..],
                [
                    Change::RemoveProperty { .. },
                    Change::SetProperty { vertex: of, .. }
                ] if of == vertex
            ),
            "{written:?}"
        );
    }

    #[test]
    fn what_was_written_before_its_column_goes_there() {
        let columns = columns();
        let all = having([(AGE, Value::Int16(1)), (NAME, Value::Bool(true))]);
        let age = having([(AGE, Value::Int16(1))]);
        assert!(columns.are_for_any(&age));
        assert!(!columns.are_for_any(&having([(PropertyId::new(4), Value::Bool(true))])));
        assert!(!Columns::default().are_for_any(&age));
        // The age is in the record still, and the other in its column.
        let laid = columns.relaying((&all, Some(&age)), &all);
        assert_eq!(laid.record(), Some(&Record::default()));
        assert_eq!(laid.set, [cell(0, &[0x80, 1])]);
        assert_eq!(laid.cleared, []);
        let gone = columns.relaying((&all, Some(&age)), &Record::default());
        assert_eq!(gone.record(), Some(&Record::default()));
        assert_eq!(gone.cleared, [cell(2, &[1])], "the age is in no column");
    }

    #[test]
    fn columns_are_read_as_written() {
        let mut out = Vec::new();
        columns().encode(&mut out).unwrap();
        let read = |bytes: &[u8]| Columns::decode(&mut Reader::new(bytes));
        assert_eq!(read(&out), Ok(columns()));
        let twice = [&[2, 0, 0, 0][..], &out[4..7], &out[4..7]].concat();
        assert_eq!(read(&twice), Err(DecodeError::Invalid));
    }

    const SECOND: i128 = 1_000_000_000;
    const DAY: u64 = 86_400_000_000_000;

    fn moment() -> impl Strategy<Value = (i64, u32)> {
        any::<i64>().prop_map(|nanos| Moment::Within(nanos).parts())
    }

    /// Floats, among them those that are past all numbers.
    fn floats<F: Arbitrary + From<f32> + Clone>() -> impl Strategy<Value = F> {
        let past = [f32::NAN, -f32::NAN, f32::INFINITY, f32::NEG_INFINITY];
        let past = proptest::sample::select(past.to_vec());
        prop_oneof![4 => any::<F>(), 1 => past.prop_map(F::from)]
    }

    /// The values of a type, for a table to keep.
    pub(crate) fn values(fixed: Fixed) -> BoxedStrategy<Value> {
        match fixed {
            Fixed::Bool => any::<bool>().prop_map(Value::Bool).boxed(),
            Fixed::Int8 => any::<i8>().prop_map(Value::Int8).boxed(),
            Fixed::Int16 => any::<i16>().prop_map(Value::Int16).boxed(),
            Fixed::Int32 => any::<i32>().prop_map(Value::Int32).boxed(),
            Fixed::Int64 => any::<i64>().prop_map(Value::Int64).boxed(),
            Fixed::Uint8 => any::<u8>().prop_map(Value::Uint8).boxed(),
            Fixed::Uint16 => any::<u16>().prop_map(Value::Uint16).boxed(),
            Fixed::Uint32 => any::<u32>().prop_map(Value::Uint32).boxed(),
            Fixed::Uint64 => any::<u64>().prop_map(Value::Uint64).boxed(),
            Fixed::Float32 => floats().prop_map(Value::Float32).boxed(),
            Fixed::Float64 => floats().prop_map(Value::Float64).boxed(),
            Fixed::Date => any::<i32>().prop_map(Value::Date).boxed(),
            Fixed::Time => (0..DAY).prop_map(Value::Time).boxed(),
            Fixed::LocalTime => (0..DAY).prop_map(Value::LocalTime).boxed(),
            Fixed::DateTime => moment().prop_map(|(s, n)| Value::DateTime(s, n)).boxed(),
            Fixed::LocalDateTime => moment()
                .prop_map(|(s, n)| Value::LocalDateTime(s, n))
                .boxed(),
            Fixed::ZonedDateTime => moment()
                .prop_map(|(s, n)| Value::ZonedDateTime(s, n, 0))
                .boxed(),
        }
    }

    proptest! {
        #[test]
        fn numbers_are_in_the_order_of_the_values(
            (fixed, one, other) in proptest::sample::select(Fixed::ALL.to_vec())
                .prop_flat_map(|fixed| (Just(fixed), values(fixed), values(fixed)))
        ) {
            let numbers = [&one, &other].map(|value| fixed.pack(value).unwrap());
            let order = match (&one, &other) {
                (Value::Float32(one), Value::Float32(other)) => one.total_cmp(other),
                (Value::Float64(one), Value::Float64(other)) => one.total_cmp(other),
                _ => compare_values(&one, &other).unwrap(),
            };
            prop_assert_eq!(numbers[0].cmp(&numbers[1]), order);
            let kept = fixed.kept(numbers[0]).unwrap();
            prop_assert_eq!(kept.bytes().len(), usize::from(fixed.width()));
            let read = fixed.read(&kept).unwrap();
            prop_assert_eq!(read.to_binary_bytes(), one.to_binary_bytes());
        }
    }

    /// Values that others compare with: also of other types, and at the ends.
    fn compared(fixed: Fixed) -> BoxedStrategy<Value> {
        let numbers = prop_oneof![
            any::<i8>().prop_map(|value| Value::Int64(value.into())),
            any::<i64>().prop_map(Value::Int64),
            any::<u64>().prop_map(Value::Uint64),
            (-300_i16..300).prop_map(|whole| Value::Float64(whole.into())),
            Just(Value::Float64(-1.5)),
            Just(Value::Float64(99.5)),
            floats().prop_map(Value::Float64),
            Just(Value::Float64(-0.0)),
            Just(Value::Null),
            Just(Value::Text("1".into())),
        ];
        prop_oneof![values(fixed), numbers].boxed()
    }

    proptest! {
        #[test]
        fn a_span_has_the_values_that_compare_so(
            (fixed, one, with) in proptest::sample::select(Fixed::ALL.to_vec())
                .prop_flat_map(|fixed| (Just(fixed), values(fixed), compared(fixed))),
            near in any::<bool>(),
        ) {
            // Often the very same, as that is where a span ends.
            let one = if near && fixed.pack(&with).is_some() { with.clone() } else { one };
            let packed = fixed.pack(&one).unwrap();
            for op in [CmpOp::Eq, CmpOp::Lt, CmpOp::Le, CmpOp::Gt, CmpOp::Ge] {
                let is = eval_compare_expr(one.clone(), op, with.clone());
                match (fixed.span(op, &with), is) {
                    (Some((low, high)), Ok(is)) => {
                        let is_within = low <= packed && packed <= high;
                        prop_assert_eq!(Value::Bool(is_within), is, "{:?}", op);
                    }
                    (Some((low, high)), Err(_)) => {
                        prop_assert!(packed < low || high < packed, "{one:?} compares with none");
                    }
                    (None, is) => prop_assert!(!matches!(is, Ok(Value::Bool(_))), "{op:?}: {is:?}"),
                }
            }
            prop_assert_eq!(fixed.span(CmpOp::Ne, &with), None);
        }
    }

    #[test]
    fn the_bounds_of_a_property_are_of_each_of_its_columns() {
        let columns = columns();
        let of = |compared: &[(CmpOp, i64)]| {
            let compared = compared.iter().map(|(op, with)| (*op, Value::Int64(*with)));
            let compared: Vec<_> = compared.collect();
            columns.bounds(AGE, &compared).collect::<Vec<_>>()
        };
        let bounds = |place, low: &[u8], high: &[u8]| {
            let (low, high) = (cell(place, low), cell(place, high));
            Bounds::new(low.column, low.value, high.value)
        };
        assert_eq!(
            of(&[
                (CmpOp::Gt, 1),
                (CmpOp::Ge, 1),
                (CmpOp::Le, 9),
                (CmpOp::Ne, 5)
            ]),
            [
                bounds(0, &[0x80, 2], &[0x80, 9]),
                bounds(1, &[0x80, 0, 0, 2], &[0x80, 0, 0, 9]),
            ]
        );
        assert_eq!(of(&[(CmpOp::Ne, 5)]), []);
        let nothing = bounds(0, &[0, 1], &[0, 0]);
        assert_eq!(of(&[(CmpOp::Gt, 40_000)])[0], nothing, "none is as large");
        assert_eq!(of(&[(CmpOp::Lt, -40_000)])[0], nothing, "nor as small");
        assert_eq!(columns.bounds(PropertyId::new(9), &[]).count(), 0);
    }

    #[test]
    fn bounds_say_nothing_of_what_compares_with_none() {
        let columns = Columns(vec![(AGE, Fixed::Float64)]);
        let kept = |value| {
            let packed = Fixed::Float64.pack(&Value::Float64(value)).unwrap();
            Fixed::Float64.kept(packed).unwrap()
        };
        let above = [(CmpOp::Gt, Value::Float64(1.0))];
        let column = columns.of(AGE).next().unwrap();
        let wanted = Bounds::new(column, kept(1.0_f64.next_up()), kept(f64::INFINITY));
        let wanted = wanted.among(kept(f64::NEG_INFINITY), kept(f64::INFINITY));
        assert_eq!(columns.bounds(AGE, &above).collect::<Vec<_>>(), [wanted]);
    }

    #[test]
    fn each_type_of_a_fixed_width_has_its_values() {
        for (kind, fixed) in [
            ("BOOL", Fixed::Bool),
            ("INT8", Fixed::Int8),
            ("INT16", Fixed::Int16),
            ("INT32", Fixed::Int32),
            ("INT64", Fixed::Int64),
            ("UINT8", Fixed::Uint8),
            ("UINT16", Fixed::Uint16),
            ("UINT32", Fixed::Uint32),
            ("UINT64", Fixed::Uint64),
            ("FLOAT32", Fixed::Float32),
            ("FLOAT64", Fixed::Float64),
            ("DATE", Fixed::Date),
            ("TIME", Fixed::Time),
            ("LOCAL TIME", Fixed::LocalTime),
            ("DATETIME", Fixed::DateTime),
            ("LOCAL DATETIME", Fixed::LocalDateTime),
            ("TIMESTAMP", Fixed::LocalDateTime),
            ("ZONED DATETIME", Fixed::ZonedDateTime),
        ] {
            let of = |text: &str| Fixed::of(&parse_value_type(text).unwrap());
            assert_eq!(of(kind), Some(fixed), "{kind}");
            assert_eq!(of(&format!("{kind} NOT NULL")), Some(fixed), "{kind}");
        }
        for kind in ["STRING", "ZONED TIME", "DECIMAL(10, 2)", "INT128"] {
            assert_eq!(Fixed::of(&parse_value_type(kind).unwrap()), None, "{kind}");
        }
    }

    #[test]
    fn a_moment_out_of_reach_has_no_number() {
        let (last, first) = (i64::MAX, i64::MIN);
        for (edge, beyond) in [(last, 1), (first, -1)] {
            let within = Moment::Within(edge).parts();
            let total = i128::from(within.0) * SECOND + i128::from(within.1);
            assert_eq!(total, i128::from(edge));
            let past = total + beyond;
            let past = (
                i64::try_from(past.div_euclid(SECOND)).unwrap(),
                u32::try_from(past.rem_euclid(SECOND)).unwrap(),
            );
            for (fixed, (seconds, nanos), number) in [
                (Fixed::DateTime, within, Some(signed(edge))),
                (Fixed::DateTime, past, None),
                (Fixed::LocalDateTime, within, Some(signed(edge))),
                (Fixed::LocalDateTime, past, None),
                (Fixed::ZonedDateTime, within, Some(signed(edge))),
                (Fixed::ZonedDateTime, past, None),
            ] {
                let numbers = [
                    Value::DateTime(seconds, nanos),
                    Value::LocalDateTime(seconds, nanos),
                    Value::ZonedDateTime(seconds, nanos, 0),
                ];
                let numbers = numbers.iter().filter_map(|value| fixed.pack(value));
                assert_eq!(
                    numbers.collect::<Vec<_>>(),
                    Vec::from_iter(number),
                    "{fixed:?}"
                );
            }
        }
        let elsewhere = Value::ZonedDateTime(0, 0, 60);
        assert_eq!(Fixed::ZonedDateTime.pack(&elsewhere), None);
    }
}
