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

use leaph_gql::Value;
use oleaph_codec::{DecodeError, Reader, put_count};
use oleaph_data::{PropertyId, Record};
use oleaph_graph::{AnyProperty, Change, FIRST_NAMED, GlobalVertexId, PropertyValue};

use super::fixed::{Fixed, decode_column, encode_column};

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
    pub(crate) const fn is_empty(&self) -> bool {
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
    pub(crate) fn of(&self, property: PropertyId) -> impl Iterator<Item = AnyProperty> {
        let own = self.numbered().filter(move |(_, of, _)| *of == property);
        own.map(|(number, ..)| number)
    }

    /// Whether something in `record` is of a property that one of these is for.
    pub(crate) fn are_for_any(&self, record: &Record) -> bool {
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
    pub(crate) fn laying(&self, all: &Record) -> Laying {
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
    pub(crate) fn relaying(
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
    pub(crate) fn property(&self, column: AnyProperty) -> Option<PropertyId> {
        self.at(column).map(|(property, _)| *property)
    }

    /// The property that `cell` is of, and its value; `None` in a column that
    /// is none of these.
    pub(crate) fn read(&self, cell: &Cell) -> Option<(PropertyId, Vec<u8>)> {
        let (property, fixed) = self.at(cell.column)?;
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

#[cfg(test)]
mod tests {
    use lara_graph::ValueKind;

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
}
