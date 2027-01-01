//! How the properties of an edge lie in the value that the graph keeps with
//! it (`STORAGE INLINE`).
//!
//! An edge that has just the properties that the [`Layout`] of its label
//! names, each a value of the kind there, carries them all as one number and
//! has no record. Any other has one, and goes by a number of its own.
//!
//! A label has one layout for as long as anything has it: whoever reads an edge by an older catalog
//! or as of an earlier moment is to take its number apart as whoever wrote it
//! put it together, though a property may go by another name since. When a table goes, its name is given another number
//! ([`Catalog::undeclare`](super::Catalog::undeclare)), and its own to nobody
//! before all edges of it are gone.
//!
//! What vertices have with them is in [`Columns`].

use std::collections::BTreeMap;

use lara_graph::{EdgeLabel, ValueKind};
use leaph_gql::Value;
use leaph_gql::ast::CmpOp;
use oleaph_codec::{DecodeError, Reader, put_count};
use oleaph_data::{NodeId, PropertyId, Record};
use oleaph_graph::{AnyProperty, Bounds, Change, EdgeIntent, EdgeValue, Ends, GlobalVertexId};

use super::columns::{Cell, Columns, Fixed, Laying, decode_column, encode_column};
use super::mark::Mark;
use super::numbers::Form;

/// How many bytes the number of an edge has at most.
const WIDEST: u8 = 8;

/// Which properties the edges of a label carry in one number, the first in its
/// highest bytes. One that is hidden from whoever the layout is for takes its
/// bytes and goes by no name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Layout(Vec<(Option<PropertyId>, Fixed)>);

/// Why there is no such layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Unlaid {
    /// Values of the type take more bytes or fewer by what they are.
    #[error("a column of this type cannot be stored inline")]
    Loose,
    /// There is no room for them all.
    #[error("the columns that are stored inline take more than {WIDEST} bytes together")]
    Wide,
}

impl Layout {
    /// That of `columns`, each as [`Column::lies`](super::table::Column::lies)
    /// says; `None` of none.
    pub(crate) fn of(
        columns: impl IntoIterator<Item = Option<(PropertyId, Fixed)>>,
    ) -> Result<Option<Self>, Unlaid> {
        let columns = columns.into_iter();
        let columns = columns.map(|column| column.map(|(id, fixed)| (Some(id), fixed)));
        let columns: Option<_> = columns.collect();
        Self::fitting(columns.ok_or(Unlaid::Loose)?)
    }

    fn fitting(columns: Vec<(Option<PropertyId>, Fixed)>) -> Result<Option<Self>, Unlaid> {
        let layout = Self(columns);
        match layout.width() {
            0 => Ok(None),
            1..=WIDEST => Ok(Some(layout)),
            _ => Err(Unlaid::Wide),
        }
    }

    /// How many bytes the number has.
    fn width(&self) -> u8 {
        let widths = self.0.iter().map(|(_, fixed)| fixed.width());
        widths.fold(0, u8::saturating_add)
    }

    /// Whether it has `column`.
    pub(super) fn has(&self, (property, fixed): (PropertyId, Fixed)) -> bool {
        self.0.contains(&(Some(property), fixed))
    }

    /// It, to whoever is shown only what `shows` says of it.
    fn seen(&self, shows: impl Fn(PropertyId) -> bool) -> Self {
        let columns = self.0.iter().map(|(property, fixed)| {
            let known = property.filter(|property| shows(*property));
            (known, *fixed)
        });
        Self(columns.collect())
    }

    /// The number that says all of `record`, if one does.
    pub(crate) fn pack(&self, record: &Record) -> Option<u64> {
        if record.iter().count() != self.0.len() {
            return None;
        }
        self.0.iter().try_fold(0_u64, |packed, (property, fixed)| {
            let value = Value::from_binary_bytes(record.get((*property)?)?).ok()?;
            let above = packed.checked_shl(u32::from(fixed.width()).saturating_mul(8));
            // The first may take all of it: there was nothing before.
            above.unwrap_or_default().checked_add(fixed.pack(&value)?)
        })
    }

    /// The record that [`Self::pack`] made `packed` of; `None` for a number
    /// that is of none. What is hidden is left out.
    pub(crate) fn unpack(&self, mut packed: u64) -> Option<Record> {
        let mut values = Vec::new();
        for (property, fixed) in self.0.iter().rev() {
            let bits = u32::from(fixed.width()).saturating_mul(8);
            let own = u64::MAX.unbounded_shr(64_u32.saturating_sub(bits));
            let value = fixed.unpack(packed & own)?;
            if let Some(property) = property {
                values.push((*property, value.to_binary_bytes().ok()?));
            }
            packed = packed.unbounded_shr(bits);
        }
        Record::of(values).ok()
    }

    /// What the graph keeps with an edge whose number is `packed`.
    pub(crate) fn value(&self, packed: u64) -> Option<EdgeValue> {
        let bytes = packed.to_be_bytes();
        let from = bytes.len().checked_sub(self.width().into())?;
        EdgeValue::carried(ValueKind::RawBytes, bytes.get(from..)?)
    }
}

/// Where properties lie with what they are of, as of a catalog.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Layouts {
    /// How edges have theirs, by those labels where some do.
    edges: BTreeMap<EdgeLabel, Layout>,
    /// Where vertices have theirs.
    columns: Columns,
    /// That of the catalog, once it is asked for them.
    mark: Mark,
}

impl Layouts {
    /// That of the edges of `label`.
    pub(crate) fn get(&self, label: EdgeLabel) -> Option<&Layout> {
        self.edges.get(&label)
    }

    /// Whether the edges of no label have any.
    pub(crate) fn are_of_no_edge(&self) -> bool {
        self.edges.is_empty()
    }

    /// Whether vertices have something in columns.
    pub(crate) const fn have_columns(&self) -> bool {
        !self.columns.is_empty()
    }

    /// The columns that a value of `property` may be in.
    pub(crate) fn columns_of(&self, property: PropertyId) -> impl Iterator<Item = AnyProperty> {
        self.columns.of(property)
    }

    /// Where the columns for `property` have what compares as `compared` says,
    /// as [`Columns::bounds`] tells.
    pub(crate) fn bounds(
        &self,
        property: PropertyId,
        compared: &[(CmpOp, Value)],
    ) -> impl Iterator<Item = Bounds> {
        self.columns.bounds(property, compared)
    }

    /// Whether something in `record` is of a property that a column is for.
    pub(crate) fn have_columns_for(&self, record: &Record) -> bool {
        self.columns.are_for_any(record)
    }

    /// The property that the values in `column` are of, if there is such a
    /// column.
    pub(crate) fn property(&self, column: AnyProperty) -> Option<PropertyId> {
        self.columns.property(column)
    }

    /// The property that `cell` is of, and its value, if there is such a
    /// column.
    pub(crate) fn read(&self, cell: &Cell) -> Option<(PropertyId, Vec<u8>)> {
        self.columns.read(cell)
    }

    /// `record` and what `cells` have besides, if there are such columns.
    pub(crate) fn whole(&self, record: Record, cells: &[Cell]) -> Option<Record> {
        self.columns.whole(record, cells)
    }

    /// What is to be written for a new vertex to have `all`.
    pub(crate) fn laying(&self, all: &Record) -> Laying {
        self.columns.laying(all)
    }

    /// What is to be written for a vertex to have `after`, as
    /// [`Columns::relaying`] says.
    pub(crate) fn relaying(&self, before: (&Record, Option<&Record>), after: &Record) -> Laying {
        self.columns.relaying(before, after)
    }

    /// Whether vertices of a partition that is marked `mark` may have
    /// something in columns that these do not know of.
    pub(crate) fn are_older(&self, mark: Mark) -> bool {
        self.mark < mark
    }

    /// These, which a catalog says that has `mark`.
    pub(super) fn marked(&self, mark: Mark) -> Self {
        Self {
            mark,
            ..self.clone()
        }
    }

    /// These, as they are to whoever sees edges as `has` says, and of these
    /// what `shows` says. The columns of vertices are all there, as which are
    /// seen is for the labels of each vertex to say.
    pub(super) fn seen(
        &self,
        has: impl Fn(EdgeLabel) -> bool,
        shows: impl Fn(EdgeLabel, PropertyId) -> bool,
    ) -> Self {
        let held = self.edges.iter().filter(|(label, _)| has(**label));
        let seen = held.map(|(label, layout)| {
            let known = layout.seen(|property| shows(*label, property));
            (*label, known)
        });
        Self {
            edges: seen.collect(),
            ..self.clone()
        }
    }

    /// These with `layout` for `label`, unless it has one.
    pub(super) fn with(&self, label: EdgeLabel, layout: Option<Layout>) -> Self {
        let mut layouts = self.clone();
        if let Some(layout) = layout {
            let _held = layouts.edges.entry(label).or_insert(layout);
        }
        layouts
    }

    /// Has the edges of `label` have none: there are none, and what comes next by
    /// that number may have another.
    pub(super) fn forget(&mut self, label: EdgeLabel) {
        let _layout = self.edges.remove(&label);
    }

    /// Has the edges of the second label, which it comes to, carry what those of the
    /// first do.
    pub(super) fn follow(&mut self, [before, now]: [EdgeLabel; 2]) -> EdgeLabel {
        if let Some(layout) = self.edges.get(&before).cloned() {
            let _none = self.edges.insert(now, layout);
        }
        now
    }

    /// These, where the edges of `label` carry what they did under the first of two
    /// properties as the second.
    pub(super) fn moved(&self, label: EdgeLabel, [from, to]: [PropertyId; 2]) -> Self {
        let mut layouts = self.clone();
        let layout = layouts.edges.get_mut(&label).into_iter();
        for (property, _) in layout.flat_map(|Layout(columns)| columns) {
            if *property == Some(from) {
                *property = Some(to);
            }
        }
        layouts
    }

    /// These, where vertices have each of `columns` with them as well.
    pub(super) fn with_columns(&self, columns: impl Iterator<Item = (PropertyId, Fixed)>) -> Self {
        Self {
            columns: self.columns.with(columns),
            ..self.clone()
        }
    }

    /// Whether they hide a column of edges from whoever they are for.
    pub(super) fn hide(&self) -> bool {
        let mut columns = self.edges.values().flat_map(|Layout(columns)| columns);
        columns.any(|(property, _)| property.is_none())
    }

    /// Appends `count u32 | (label u16 | columns u8 | (property u16 | kind
    /// u8)*)*`, the labels ascending, and the columns of vertices.
    pub(super) fn encode(&self, out: &mut Vec<u8>) -> std::io::Result<()> {
        put_count(out, self.edges.len())?;
        for (label, Layout(columns)) in &self.edges {
            out.extend_from_slice(&label.id().to_le_bytes());
            out.push(u8::try_from(columns.len()).map_err(std::io::Error::other)?);
            for (property, fixed) in columns {
                encode_column((*property, *fixed), out);
            }
        }
        self.columns.encode(out)
    }

    /// Takes what [`Self::encode`] appended off the front of `reader`.
    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let mut edges = BTreeMap::new();
        for _ in 0..reader.read::<u32>()? {
            let label = EdgeLabel::new(reader.read()?);
            let columns = (0..reader.read::<u8>()?).map(|_| decode_column(reader));
            let layout = Layout::fitting(columns.collect::<Result<_, DecodeError>>()?);
            let layout = layout.ok().flatten().ok_or(DecodeError::Invalid)?;
            let last = edges.last_key_value();
            if last.is_some_and(|(last, _)| *last >= label) {
                return Err(DecodeError::Invalid);
            }
            let _none = edges.insert(label, layout);
        }
        Ok(Self {
            edges,
            columns: Columns::decode(reader)?,
            mark: Mark::NONE,
        })
    }

    /// Appends them with the mark of their catalog, for whoever has only them:
    /// `layouts | mark`.
    pub(crate) fn encode_marked(&self, out: &mut Vec<u8>) -> std::io::Result<()> {
        self.encode(out)?;
        out.extend_from_slice(&self.mark.encode());
        Ok(())
    }

    /// Reads what [`Self::encode_marked`] wrote.
    pub(crate) fn decode_marked(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let layouts = Self::decode(reader)?;
        Ok(Self {
            mark: Mark::read(reader)?,
            ..layouts
        })
    }
}

/// An edge that has properties: its ends, with the label of such edges, and
/// the number that it carries. That says what it has, or where the graph keeps
/// that; the label tells which.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[expect(clippy::exhaustive_structs, reason = "that says which it is")]
pub struct Numbered {
    /// Its ends.
    pub ends: Ends,
    /// Its number, which no other edge alike has, nor any that leaves the same
    /// vertex where it does not say what the edge has.
    pub number: u64,
}

/// An edge with what it carries, which tells it from those alike.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[expect(clippy::exhaustive_enums, reason = "a graph has no others")]
pub enum Bond {
    /// One without properties. It carries nothing: any of those alike will do.
    Bare(Ends),
    /// One that carries the number by which the graph keeps its properties.
    Numbered(Numbered),
    /// One that carries its properties, as this value. No other alike does.
    Packed(Ends, EdgeValue),
    /// One under a label that a program numbered, which carries this value for
    /// that program: no query sees what it is.
    Valued(Ends, EdgeValue),
}

impl Bond {
    /// The edge between `ends` that carries `value`, as its label says.
    #[must_use]
    pub fn of(ends: Ends, value: Option<EdgeValue>) -> Self {
        let Some(value) = value else {
            return Self::Bare(ends);
        };
        match Form::of(ends.label()) {
            Some(Form::Numbered) => value.read().map_or(Self::Valued(ends, value), |number| {
                Self::Numbered(Numbered { ends, number })
            }),
            Some(Form::Packed) if Self::carried(&value).is_some() => Self::Packed(ends, value),
            _ => Self::Valued(ends, value),
        }
    }

    /// The number that an edge carries as `value`.
    pub(crate) fn carried(value: &EdgeValue) -> Option<u64> {
        let mut bytes = [0; 8];
        let from = bytes.len().checked_sub(value.bytes().len())?;
        bytes.get_mut(from..)?.copy_from_slice(value.bytes());
        Some(u64::from_be_bytes(bytes))
    }

    /// The vertices that it is between, and the label that the graph has it
    /// under.
    #[must_use]
    pub const fn ends(&self) -> Ends {
        match self {
            Self::Bare(ends)
            | Self::Numbered(Numbered { ends, .. })
            | Self::Packed(ends, _)
            | Self::Valued(ends, _) => *ends,
        }
    }

    /// It, as the entries of indexes tell of it; `None` for one without
    /// properties, which has none.
    #[must_use]
    pub fn numbered(&self) -> Option<Numbered> {
        match self {
            Self::Bare(_) | Self::Valued(..) => None,
            Self::Numbered(edge) => Some(*edge),
            Self::Packed(ends, value) => Some(Numbered {
                ends: *ends,
                number: Self::carried(value)?,
            }),
        }
    }

    /// The change that adds it, whatever others there are: `None` for one that
    /// no graph can have.
    #[must_use]
    pub fn added(&self) -> Option<Change> {
        self.change(Change::AddEdge, |ends, value| Change::AddEdgeWithValue {
            ends,
            value,
        })
    }

    /// The change that takes it away, likewise.
    #[must_use]
    pub fn removed(&self) -> Option<Change> {
        self.change(Change::RemoveEdge, |ends, value| {
            Change::RemoveEdgeWithValue { ends, value }
        })
    }

    /// What adds it to a graph that has none like it where none may be,
    /// likewise.
    #[must_use]
    pub fn link(&self) -> Option<EdgeIntent> {
        let link = self.added()?.intent()?;
        Some(match self {
            Self::Bare(_) | Self::Numbered(_) | Self::Valued(..) => link,
            Self::Packed(..) => link.alone(),
        })
    }

    /// What takes it out of the graph, likewise.
    #[must_use]
    pub fn unlink(&self) -> Option<EdgeIntent> {
        self.removed()?.intent()
    }

    /// The change to its ends that `bare` makes for one that carries nothing,
    /// and `carrying` with what another carries.
    fn change(
        &self,
        bare: fn(Ends) -> Change,
        carrying: fn(Ends, EdgeValue) -> Change,
    ) -> Option<Change> {
        Some(match self {
            Self::Bare(ends) => bare(*ends),
            Self::Numbered(Numbered { ends, number }) => {
                carrying(*ends, EdgeValue::of(number).ok()?)
            }
            Self::Packed(ends, value) | Self::Valued(ends, value) => carrying(*ends, *value),
        })
    }
}

/// `vertex`, as what is kept beside it goes by it.
pub(crate) const fn node_of(vertex: GlobalVertexId) -> NodeId {
    let [_, _, _, _, number @ ..] = vertex.to_bits().to_be_bytes();
    NodeId::new(vertex.vgp().get(), u32::from_be_bytes(number))
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;
    use crate::catalog::columns::HIDDEN;
    use crate::catalog::columns::tests::values;

    /// A layout, and the values of an edge that it is for.
    fn laid() -> impl Strategy<Value = (Layout, Vec<Value>)> {
        let kinds = proptest::sample::subsequence(Fixed::ALL.to_vec(), 1..=4).prop_shuffle();
        let kinds = kinds.prop_map(|mut kinds| {
            let mut left = WIDEST;
            kinds.retain(|kind| {
                let fits = left.checked_sub(kind.width());
                left = fits.unwrap_or(left);
                fits.is_some()
            });
            kinds
        });
        kinds.prop_flat_map(|kinds| {
            let values: Vec<_> = kinds.iter().copied().map(values).collect();
            let columns = (0_u16..).map(PropertyId::new).zip(kinds).map(Some);
            (Just(Layout::of(columns).unwrap().unwrap()), values)
        })
    }

    fn record(values: &[Value]) -> Record {
        let ids = (0_u16..).map(PropertyId::new);
        let values = values.iter().map(|value| value.to_binary_bytes().unwrap());
        Record::of(ids.zip(values)).unwrap()
    }

    #[test]
    fn one_property_goes_by_another_among_those_of_its_label() {
        let of = |ids: [u16; 2]| {
            let columns = ids.map(|id| Some((PropertyId::new(id), Fixed::ALL[0])));
            Layout::of(columns).unwrap()
        };
        let [here, there] = [1, 2].map(EdgeLabel::new);
        let layouts = |one, other| {
            Layouts::default()
                .with(here, of(one))
                .with(there, of(other))
        };
        let moved = layouts([3, 4], [3, 4]).moved(here, [3, 5].map(PropertyId::new));
        assert_eq!(moved, layouts([5, 4], [3, 4]));
    }

    proptest! {
        #[test]
        fn a_number_says_all_of_a_record((layout, values) in laid()) {
            let record = record(&values);
            let number = layout.pack(&record).unwrap();
            prop_assert_eq!(layout.unpack(number), Some(record));
            let value = layout.value(number).unwrap();
            prop_assert_eq!(value.bytes().len(), usize::from(layout.width()));
            prop_assert_eq!(Bond::carried(&value), Some(number));
        }

        #[test]
        fn layouts_are_read_as_they_were_written(
            all in proptest::collection::btree_map(any::<u16>(), laid(), 0..4),
            hidden in proptest::option::of(0_u16..4),
        ) {
            let hidden = hidden.map(PropertyId::new);
            let laid = all.into_iter().map(|(label, (Layout(columns), _))| {
                let columns = columns.into_iter();
                let columns = columns.map(|(id, fixed)| (id.filter(|id| Some(*id) != hidden), fixed));
                (EdgeLabel::new(label), Layout(columns.collect()))
            });
            let layouts = Layouts {
                edges: laid.collect(),
                ..Layouts::default()
            };
            let mut columns = layouts.edges.values().flat_map(|Layout(columns)| columns);
            prop_assert_eq!(layouts.hide(), columns.any(|(id, _)| id.is_none()));
            let mut bytes = Vec::new();
            layouts.encode(&mut bytes).unwrap();
            let mut reader = Reader::new(&bytes);
            prop_assert_eq!(Layouts::decode(&mut reader), Ok(layouts));
            prop_assert!(reader.finish().is_ok());
        }
    }

    #[test]
    fn a_record_that_is_not_as_laid_out_has_no_number() {
        let columns = [(0, Fixed::Int16), (1, Fixed::Bool)];
        let columns = columns.map(|(id, fixed)| Some((PropertyId::new(id), fixed)));
        let layout = Layout::of(columns).unwrap().unwrap();
        assert_eq!(layout.width(), 3);
        let (one, yes) = (Value::Int16(1), Value::Bool(true));
        assert_eq!(
            layout.pack(&record(&[one.clone(), yes.clone()])),
            Some(0x80_01_01)
        );
        assert_eq!(
            layout.pack(&record(std::slice::from_ref(&one))),
            None,
            "one is missing"
        );
        let more = [one, yes.clone(), Value::Int8(0)];
        assert_eq!(layout.pack(&record(&more)), None, "there is another");
        let wide = [Value::Int32(1), yes];
        assert_eq!(layout.pack(&record(&wide)), None, "it is of another type");
    }

    #[test]
    fn columns_have_eight_bytes_together() {
        let of = |kinds: &[Fixed]| {
            let ids = (0_u16..).map(PropertyId::new);
            Layout::of(ids.zip(kinds.iter().copied()).map(Some))
        };
        assert_eq!(of(&[]), Ok(None));
        assert!(matches!(of(&[Fixed::Time, Fixed::Int16]), Ok(Some(_))));
        assert_eq!(of(&[Fixed::Int64, Fixed::Bool]), Err(Unlaid::Wide));
        assert_eq!(of(&[Fixed::Int64; 40]), Err(Unlaid::Wide));
    }

    #[test]
    fn what_is_no_layout_is_not_read() {
        // There are no columns after them.
        let read = |bytes: &[u8]| Layouts::decode(&mut Reader::new(&[bytes, &[0; 4]].concat()));
        let bool = |label: u8| [label, 0, 1, 0, 0, 0];
        assert!(read(&[&[2, 0, 0, 0], &bool(4)[..], &bool(8)].concat()).is_ok());
        assert!(read(&[1, 0, 0, 0, 4, 0, 1, 0, 0, HIDDEN]).is_ok());
        for (bytes, why) in [
            (
                [&[2, 0, 0, 0], &bool(8)[..], &bool(4)].concat(),
                "descending",
            ),
            ([&[2, 0, 0, 0], &bool(4)[..], &bool(4)].concat(), "twice"),
            (vec![1, 0, 0, 0, 4, 0, 1, 0, 0, 17], "a kind there is not"),
            (
                vec![1, 0, 0, 0, 4, 0, 1, 9, 0, HIDDEN],
                "a hidden one by its number",
            ),
            (vec![1, 0, 0, 0, 4, 0, 0], "no columns"),
            (vec![1, 0, 0, 0, 4, 0, 2, 0, 0, 4, 1, 0, 0], "too wide"),
        ] {
            assert_eq!(read(&bytes), Err(DecodeError::Invalid), "{why}");
        }
    }
}
