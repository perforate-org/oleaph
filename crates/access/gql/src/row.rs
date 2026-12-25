//! The rows that go through a query.

pub(crate) mod element;

use std::io;

use leaph_gql::Value;
use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_graph::GlobalVertexId;

use crate::plan::Slot;
use crate::row::element::{Element, Elements};

/// What each variable is in one row, by its place; NULL where it is
/// nothing yet.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Row(Vec<Value>);

impl Row {
    /// A row of `values` and nothing else.
    pub(crate) fn of(values: impl IntoIterator<Item = (Slot, Value)>) -> Self {
        let mut row = Self::default();
        for (slot, value) in values {
            row.put(slot, value);
        }
        row
    }

    /// What `slot` holds.
    pub(crate) fn get(&self, slot: Slot) -> &Value {
        self.0.get(slot.get()).unwrap_or(&Value::Null)
    }

    /// How many places it has: any other holds nothing.
    pub(crate) const fn places(&self) -> usize {
        self.0.len()
    }

    /// Puts `value` in `slot`.
    pub(crate) fn put(&mut self, slot: Slot, value: Value) {
        let length = self.0.len().max(slot.next().get());
        // There are many rows, and few of them grow again.
        self.0.reserve_exact(length.saturating_sub(self.0.len()));
        self.0.resize(length, Value::Null);
        if let Some(held) = self.0.get_mut(slot.get()) {
            *held = value;
        }
    }

    /// The row and `value` in `slot`.
    pub(crate) fn with(&self, slot: Slot, value: Value) -> Self {
        self.with_each([Some((slot, value))])
    }

    /// The row and each of `values` in its place.
    pub(crate) fn with_each<const N: usize>(&self, values: [Option<(Slot, Value)>; N]) -> Self {
        let slots = values.iter().flatten().map(|(slot, _)| slot.next().get());
        let length = slots.fold(self.0.len(), usize::max);
        // Rows are made by the thousand, so each asks for its memory once.
        let mut row = Self(Vec::with_capacity(length));
        row.0.extend_from_slice(&self.0);
        for (slot, value) in values.into_iter().flatten() {
            row.put(slot, value);
        }
        row
    }

    /// The vertices it holds, those in lists among them.
    pub(crate) fn nodes(&self) -> impl Iterator<Item = GlobalVertexId> {
        let held = self.0.iter().flat_map(|value| {
            if let Value::List(entries) = value {
                entries.as_slice()
            } else {
                std::slice::from_ref(value)
            }
        });
        held.filter_map(Element::node)
    }

    /// Appends it: how many places it has, and what each holds.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        put_count(out, self.0.len())?;
        self.0.iter().try_for_each(|value| put_value(out, value))
    }

    /// Reads what [`Self::encode`] wrote.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let values = (0..reader.read::<u32>()?).map(|_| read_value(reader));
        values.collect::<Result<_, _>>().map(Self)
    }
}

/// Appends `count`.
pub(crate) fn put_count(out: &mut Vec<u8>, count: usize) -> io::Result<()> {
    let count = u32::try_from(count).map_err(io::Error::other)?;
    out.extend_from_slice(&count.to_le_bytes());
    Ok(())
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

    use super::Row;
    use crate::row::element::Element;
    use crate::row::element::tests::values;

    #[test]
    fn a_row_holds_the_vertices_in_its_lists_too() {
        let vertices = [1, 2].map(|bits| GlobalVertexId::from_bits(bits).unwrap());
        let [one, two] = vertices.map(|vertex| Element::Node(vertex).into_value());
        let row = Row(vec![Value::Null, one, Value::List(vec![Value::Null, two])]);
        assert_eq!(row.nodes().collect::<Vec<_>>(), vertices);
    }

    proptest! {
        #[test]
        fn a_row_comes_back_as_it_was(held in vec(values(), 0..6)) {
            let row = Row(held);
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
