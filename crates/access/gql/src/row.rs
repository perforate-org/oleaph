//! The rows that go through a query.

pub(crate) mod element;

use std::borrow::Cow;
use std::io;
use std::mem;
use std::sync::Arc;

use leaph_gql::Value;
use oleaph_codec::{DecodeError, Reader, put_bytes, put_count};
use oleaph_graph::GlobalVertexId;

use crate::plan::Slot;
use crate::row::element::{Element, Elements};

/// What one place of a row holds. A part of the graph lies there itself: as a
/// [`Value`] it would ask for memory of its own, in each row that has it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Held {
    /// A part of the graph.
    Element(Element),
    /// Anything else that is no list and no record.
    Value(Value),
    /// A list or a record of anything, of which the rows that are made of one have the same.
    Shared(Arc<Value>),
}

/// What a place of a row holds, for who reads it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Part<'h> {
    /// A part of the graph.
    Element(&'h Element),
    /// Anything else.
    Value(&'h Value),
}

impl Held {
    /// What a place holds where nothing is yet.
    pub(crate) const NOTHING: Self = Self::Value(Value::Null);

    /// The value it is.
    pub(crate) fn value(&self) -> Cow<'_, Value> {
        match self {
            Self::Element(element) => Cow::Owned(element.clone().into_value()),
            Self::Value(value) => Cow::Borrowed(value),
            Self::Shared(value) => Cow::Borrowed(value),
        }
    }

    /// It, as what it is.
    pub(crate) fn part(&self) -> Part<'_> {
        match self {
            Self::Element(element) => Part::Element(element),
            Self::Value(value) => Part::Value(value),
            Self::Shared(value) => Part::Value(value),
        }
    }

    /// Whether it is not only the same as `other`, but lies where that does.
    fn is_shared_with(&self, other: &Self) -> bool {
        matches!((self, other), (Self::Shared(one), Self::Shared(other)) if Arc::ptr_eq(one, other))
    }

    /// The parts of the graph that it is or lists.
    pub(crate) fn elements(&self) -> impl Iterator<Item = &Element> {
        let entries = match self.part() {
            Part::Value(Value::List(entries)) => entries.as_slice(),
            Part::Element(_) | Part::Value(_) => &[],
        };
        self.element()
            .into_iter()
            .chain(entries.iter().filter_map(Element::of))
    }

    /// The vertex it is, if it is one.
    pub(crate) const fn vertex(&self) -> Option<GlobalVertexId> {
        match self {
            Self::Element(element) => element.vertex(),
            Self::Value(_) | Self::Shared(_) => None,
        }
    }

    /// The part of the graph it is, if it is one.
    const fn element(&self) -> Option<&Element> {
        match self {
            Self::Element(element) => Some(element),
            Self::Value(_) | Self::Shared(_) => None,
        }
    }
}

impl From<Element> for Held {
    fn from(element: Element) -> Self {
        Self::Element(element)
    }
}

impl From<Value> for Held {
    fn from(value: Value) -> Self {
        if let Some(element) = Element::of(&value) {
            return Self::Element(element.clone());
        }
        if matches!(value, Value::List(_) | Value::Record(_)) {
            return Self::Shared(Arc::new(value));
        }
        Self::Value(value)
    }
}

/// What each variable is in one row, by its place; NULL where it is
/// nothing yet.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Row(Vec<Held>);

impl From<Held> for Value {
    fn from(held: Held) -> Self {
        match held {
            Held::Element(element) => element.into_value(),
            Held::Value(value) => value,
            Held::Shared(value) => Arc::unwrap_or_clone(value),
        }
    }
}

/// What each of its places holds, in order.
impl IntoIterator for Row {
    type Item = Held;
    type IntoIter = std::vec::IntoIter<Held>;

    fn into_iter(self) -> Self::IntoIter {
        self.0.into_iter()
    }
}

impl<'r> IntoIterator for &'r Row {
    type Item = &'r Held;
    type IntoIter = std::slice::Iter<'r, Held>;

    fn into_iter(self) -> Self::IntoIter {
        self.0.iter()
    }
}

impl Row {
    /// A row of `values` and nothing else.
    pub(crate) fn of<T: Into<Held>>(values: impl IntoIterator<Item = (Slot, T)>) -> Self {
        Self::default().with(values)
    }

    /// What `slot` holds.
    pub(crate) fn held(&self, slot: Slot) -> &Held {
        self.0.get(slot.get()).unwrap_or(&Held::NOTHING)
    }

    /// Puts `value` in `slot`.
    pub(crate) fn put(&mut self, slot: Slot, value: impl Into<Held>) {
        let length = self.0.len().max(slot.next().get());
        // There are many rows, and few of them grow again.
        self.0.reserve_exact(length.saturating_sub(self.0.len()));
        self.0.resize(length, Held::NOTHING);
        if let Some(held) = self.0.get_mut(slot.get()) {
            *held = value.into();
        }
    }

    /// Whether it holds at `place`, as the other that it may have been made of, what is not only
    /// the same as `held` but lies where that does.
    pub(crate) fn shares(&self, place: usize, held: &Held) -> bool {
        self.0
            .get(place)
            .is_some_and(|own| own.is_shared_with(held))
    }

    /// What `slot` holds, which holds nothing from then on.
    pub(crate) fn take(&mut self, slot: Slot) -> Held {
        let held = self.0.get_mut(slot.get());
        held.map_or(Held::NOTHING, |held| mem::replace(held, Held::NOTHING))
    }

    /// The row and each of `values` in its place.
    pub(crate) fn with<T: Into<Held>>(&self, values: impl IntoIterator<Item = (Slot, T)>) -> Self {
        let values = values.into_iter();
        // Rows are made by the thousand, so each asks for its memory once,
        // as if all of these came after what it has.
        let (_, more) = values.size_hint();
        let length = self.0.len().saturating_add(more.unwrap_or_default());
        let mut row = Self(Vec::with_capacity(length));
        row.0.extend_from_slice(&self.0);
        for (slot, value) in values {
            row.put(slot, value);
        }
        row
    }

    /// Appends it: how many places it has, and what each holds.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        put_count(out, self.0.len())?;
        self.0
            .iter()
            .try_for_each(|held| put_value(out, &held.value()))
    }

    /// Reads what [`Self::encode`] wrote.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let values = (0..reader.read::<u32>()?).map(|_| read_value(reader).map(Held::from));
        values.collect::<Result<_, _>>().map(Self)
    }
}

/// Appends `value`, whatever it holds of the graph included.
pub(crate) fn put_value(out: &mut Vec<u8>, value: &Value) -> io::Result<()> {
    put_bytes(out, &value.to_binary_bytes().map_err(io::Error::other)?)
}

/// Reads what [`put_value`] wrote.
pub(crate) fn read_value(reader: &mut Reader<'_>) -> Result<Value, DecodeError> {
    Value::from_binary_bytes_with_extensions(reader.bytes()?, &Elements)
        .map_err(|_| DecodeError::Invalid)
}

#[cfg(test)]
mod tests {
    use leaph_gql::Value;
    use oleaph_codec::{DecodeError, Reader};
    use oleaph_graph::GlobalVertexId;
    use proptest::collection::vec;
    use proptest::prelude::*;

    use super::{Held, Row};
    use crate::plan::Slot;
    use crate::row::element::Element;
    use crate::row::element::tests::values;

    #[test]
    fn what_a_row_holds_has_the_vertices_in_lists_too() {
        let vertices = [1, 2].map(|bits| GlobalVertexId::from_bits(bits).unwrap());
        let [one, two] = vertices.map(|vertex| Element::Node(vertex).into_value());
        let values = [Value::Null, one, Value::List(vec![Value::Null, two])];
        let row = Row(values.map(Held::from).into());
        let elements = (&row).into_iter().flat_map(Held::elements);
        let found: Vec<_> = elements.filter_map(Element::vertex).collect();
        assert_eq!(found, vertices);
    }

    #[test]
    fn a_part_of_the_graph_is_held_as_one_whatever_it_comes_as() {
        let vertex = GlobalVertexId::from_bits(1).unwrap();
        let row = Row::of([(Slot::FIRST, Element::Node(vertex))]);
        let value = Element::Node(vertex).into_value();
        assert_eq!(Row::of([(Slot::FIRST, value.clone())]), row);
        assert_eq!(*row.held(Slot::FIRST).value(), value);
        assert_eq!(row.held(Slot::FIRST).vertex(), Some(vertex));
        assert_eq!(row.held(Slot::FIRST.next()).vertex(), None);
    }

    #[test]
    fn what_is_taken_from_a_row_is_there_no_more() {
        let second = Slot::FIRST.next();
        let mut row = Row::of([(second, Value::Int64(1))]);
        assert_eq!(row.take(second), Held::from(Value::Int64(1)));
        assert_eq!(row.take(second), Held::NOTHING);
        assert_eq!(row.take(second.next()), Held::NOTHING);
    }

    #[test]
    fn a_list_lies_in_one_place_for_the_rows_made_of_one() {
        let second = Slot::FIRST.next();
        let list = || Value::List(vec![Value::Int64(1)]);
        let row = Row::of([(Slot::FIRST, list()), (second, Value::Int64(1))]);
        let mut next = row.with([(second, list())]);
        let shared = |one: &Row| [0, 1, 2].map(|place| row.shares(place, one.held(Slot::FIRST)));
        assert_eq!(shared(&next), [true, false, false]);
        let same = Row::of([(Slot::FIRST, list())]);
        assert_eq!(shared(&same), [false; 3], "it is another that is like it");
        assert_eq!(Value::from(next.take(Slot::FIRST)), list());
        assert_eq!(
            *row.held(Slot::FIRST).value(),
            list(),
            "the other has it still"
        );
    }

    proptest! {
        #[test]
        fn a_row_comes_back_as_it_was(held in vec(values(), 0..6)) {
            let row = Row(held.into_iter().map(Held::from).collect());
            let mut bytes = Vec::new();
            row.encode(&mut bytes).unwrap();
            let mut reader = Reader::new(&bytes);
            prop_assert_eq!(Row::decode(&mut reader), Ok(row));
            prop_assert_eq!(reader.finish(), Ok(()));
        }

        #[test]
        fn any_bytes_are_a_row_or_none(bytes in vec(any::<u8>(), 0..64)) {
            let _row = Row::decode(&mut Reader::new(&bytes));
        }
    }

    #[test]
    fn a_row_that_is_cut_short_is_none() {
        let cut = Row::decode(&mut Reader::new(&[1, 0, 0, 0]));
        assert_eq!(cut, Err(DecodeError::Truncated));
    }
}
