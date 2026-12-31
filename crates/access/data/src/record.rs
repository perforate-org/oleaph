//! Records: what a node, or whatever else has properties, has under each.

use std::collections::BTreeMap;
use std::fmt;

use crate::error::{Malformed, TooLarge};
use crate::value::Value;

/// The number a property goes by.
///
/// It is the number a graph keeps a property of its own under, so a
/// property goes by one number wherever its values are kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PropertyId(u16);

impl PropertyId {
    /// Property `number`.
    #[must_use]
    pub const fn new(number: u16) -> Self {
        Self(number)
    }

    /// Its number.
    #[must_use]
    pub const fn get(self) -> u16 {
        self.0
    }
}

impl fmt::Display for PropertyId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// Set beside the count of a record whose ends take four bytes each.
const WIDE: u16 = 1 << 15;

/// How many bytes each end takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Width {
    /// Two: the values take up to 65,535 bytes.
    Narrow,
    /// Four.
    Wide,
}

impl Width {
    /// The narrowest for values of `length` bytes.
    const fn of(length: u32) -> Self {
        if length > 0xFFFF {
            Self::Wide
        } else {
            Self::Narrow
        }
    }

    const fn bytes(self) -> usize {
        match self {
            Self::Narrow => 2,
            Self::Wide => 4,
        }
    }
}

/// What a node has under each of its properties: bytes, whose types who
/// writes them knows.
///
/// ```text
/// record = count u16 | property u16 * count | end * count | value * count
/// ```
///
/// Integers are little-endian. The properties ascend, so one is found by
/// halving, without reading the others or their values; `end` is where a
/// value ends, counted from the first value's start. An end takes two
/// bytes, or four with the top bit of the count set, which it is exactly
/// when the values take more than 65,535. So one set of properties has one
/// encoding, whatever order they were given in.
///
/// ```
/// use oleaph_data::{PropertyId, Record, Value as _};
///
/// const NAME: PropertyId = PropertyId::new(1);
/// const CITY: PropertyId = PropertyId::new(2);
/// let record = Record::of([(CITY, b"Kyoto".to_vec()), (NAME, b"Aki".to_vec())])?;
/// assert_eq!(record.get(NAME), Some(b"Aki".as_slice()));
/// assert_eq!(record.get(PropertyId::new(3)), None);
/// assert_eq!(record.to_bytes(), *b"\x02\0\x01\0\x02\0\x03\0\x08\0AkiKyoto");
/// # Ok::<(), oleaph_data::TooLarge>(())
/// ```
///
/// It may lie in bytes that are lent ([`Self::read`]), as where one value of a
/// record that is kept is wanted.
#[derive(Clone, PartialEq, Eq)]
pub struct Record<B = Vec<u8>> {
    bytes: B,
    count: u16,
    width: Width,
}

impl<B: AsRef<[u8]>> fmt::Debug for Record<B> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_map().entries(self.iter()).finish()
    }
}

impl Record {
    /// The record that has each value of `values` under its property, the
    /// last where one is given twice.
    ///
    /// # Errors
    ///
    /// [`TooLarge`] when there are more than 32,767 properties, or their
    /// values take 4 GiB or more.
    pub fn of(values: impl IntoIterator<Item = (PropertyId, Vec<u8>)>) -> Result<Self, TooLarge> {
        let values: BTreeMap<PropertyId, Vec<u8>> = values.into_iter().collect();
        Self::sorted(values.iter().map(|(id, value)| (*id, value.as_slice())))
    }

    /// This record with `value` under `property`, whatever it had there.
    ///
    /// # Errors
    ///
    /// As [`Self::of`].
    pub fn with(&self, property: PropertyId, value: &[u8]) -> Result<Self, TooLarge> {
        let below = self.iter().take_while(|(id, _)| *id < property);
        let above = self.iter().skip_while(|(id, _)| *id <= property);
        Self::sorted(below.chain([(property, value)]).chain(above))
    }

    /// This record with nothing under `property`.
    #[must_use]
    pub fn without(&self, property: PropertyId) -> Self {
        // What is left of a record is no larger than the record.
        Self::sorted(self.iter().filter(|(id, _)| *id != property))
            .unwrap_or_else(|TooLarge| self.clone())
    }

    /// The record of `values`, whose properties ascend.
    fn sorted<'v>(values: impl Iterator<Item = (PropertyId, &'v [u8])>) -> Result<Self, TooLarge> {
        let mut ids = Vec::new();
        let mut ends = Vec::new();
        let mut kept = Vec::new();
        for (id, value) in values {
            ids.extend_from_slice(&id.0.to_le_bytes());
            kept.extend_from_slice(value);
            ends.push(u32::try_from(kept.len()).map_err(|_| TooLarge)?);
        }
        let count = u16::try_from(ends.len()).map_err(|_| TooLarge)?;
        if count >= WIDE {
            return Err(TooLarge);
        }
        let width = Width::of(ends.last().copied().unwrap_or(0));
        let mut bytes = match width {
            Width::Narrow => count,
            // The count leaves the bit clear, so adding sets it.
            Width::Wide => count.saturating_add(WIDE),
        }
        .to_le_bytes()
        .to_vec();
        bytes.append(&mut ids);
        for end in ends {
            // Little-endian: the low bytes come first.
            bytes.extend(end.to_le_bytes().into_iter().take(width.bytes()));
        }
        bytes.append(&mut kept);
        Ok(Self {
            bytes,
            count,
            width,
        })
    }
}

impl<B: AsRef<[u8]>> Record<B> {
    /// The record that `bytes` are.
    ///
    /// # Errors
    ///
    /// [`Malformed`] when they are none.
    pub fn read(bytes: B) -> Result<Self, Malformed> {
        let head = bytes
            .as_ref()
            .first_chunk::<2>()
            .ok_or(Malformed::Truncated)?;
        let head = u16::from_le_bytes(*head);
        let record = Self {
            count: head & !WIDE,
            width: if head & WIDE == 0 {
                Width::Narrow
            } else {
                Width::Wide
            },
            bytes,
        };
        if record.holds() {
            Ok(record)
        } else {
            Err(Malformed::Record)
        }
    }

    /// What it has under `property`.
    #[must_use]
    pub fn get(&self, property: PropertyId) -> Option<&[u8]> {
        let (ids, _) = self.ids().as_chunks::<2>();
        let place = ids
            .binary_search_by_key(&property.0, |id| u16::from_le_bytes(*id))
            .ok()?;
        self.value(place)
    }

    /// Its properties, ascending, and what it has under each.
    pub fn iter(&self) -> impl Iterator<Item = (PropertyId, &[u8])> {
        let (ids, _) = self.ids().as_chunks::<2>();
        ids.iter().enumerate().filter_map(|(place, id)| {
            let id = PropertyId(u16::from_le_bytes(*id));
            Some((id, self.value(place)?))
        })
    }

    /// The bytes that it is.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        self.bytes.as_ref()
    }

    /// Whether it has no property.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.count == 0
    }

    /// What follows the count: the properties, the ends and the values.
    fn parts(&self) -> Option<(&[u8], &[u8], &[u8])> {
        let count = usize::from(self.count);
        let (ids, rest) = self
            .bytes
            .as_ref()
            .get(2..)?
            .split_at_checked(count.checked_mul(2)?)?;
        let (ends, values) = rest.split_at_checked(count.checked_mul(self.width.bytes())?)?;
        Some((ids, ends, values))
    }

    fn ids(&self) -> &[u8] {
        self.parts().map_or(&[], |(ids, _, _)| ids)
    }

    /// The value at `place`.
    fn value(&self, place: usize) -> Option<&[u8]> {
        let (_, ends, values) = self.parts()?;
        let start = match place.checked_sub(1) {
            Some(before) => self.end(ends, before)?,
            None => 0,
        };
        values.get(start..self.end(ends, place)?)
    }

    /// The end at `place` among `ends`.
    fn end(&self, ends: &[u8], place: usize) -> Option<usize> {
        match self.width {
            Width::Narrow => ends
                .as_chunks::<2>()
                .0
                .get(place)
                .map(|end| usize::from(u16::from_le_bytes(*end))),
            Width::Wide => {
                let end = ends.as_chunks::<4>().0.get(place)?;
                usize::try_from(u32::from_le_bytes(*end)).ok()
            }
        }
    }

    /// Whether the properties ascend, and the values lie one after another
    /// to the end, under ends no wider than they need.
    fn holds(&self) -> bool {
        let Some((ids, ends, values)) = self.parts() else {
            return false;
        };
        let ids = ids
            .as_chunks::<2>()
            .0
            .iter()
            .map(|id| u16::from_le_bytes(*id));
        let ends = (0..usize::from(self.count)).filter_map(|place| self.end(ends, place));
        let last = ends.clone().next_back().unwrap_or(0);
        ids.is_sorted_by(|a, b| a < b)
            && ends.is_sorted()
            && last == values.len()
            && u32::try_from(last).is_ok_and(|last| Width::of(last) == self.width)
    }
}

impl Default for Record {
    /// The record of no property.
    fn default() -> Self {
        Self {
            bytes: vec![0; 2],
            count: 0,
            width: Width::Narrow,
        }
    }
}

impl Value for Record {
    fn to_bytes(&self) -> Vec<u8> {
        self.bytes.clone()
    }

    fn from_bytes(bytes: Vec<u8>) -> Result<Self, Malformed> {
        Self::read(bytes)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use proptest::collection::{btree_map, vec};
    use proptest::prelude::*;

    use super::{PropertyId, Record};
    use crate::error::{Malformed, TooLarge};
    use crate::value::Value as _;

    fn values() -> impl Strategy<Value = BTreeMap<PropertyId, Vec<u8>>> {
        btree_map(
            any::<u16>().prop_map(PropertyId::new),
            vec(any::<u8>(), 0..6),
            0..8,
        )
    }

    fn of(values: &BTreeMap<PropertyId, Vec<u8>>) -> Record {
        Record::of(values.clone()).unwrap()
    }

    fn all(record: &Record) -> BTreeMap<PropertyId, Vec<u8>> {
        record
            .iter()
            .map(|(id, value)| (id, value.to_vec()))
            .collect()
    }

    proptest! {
        #[test]
        fn a_record_is_the_map_it_was_made_of(
            mut model in values(), id in 0_u16..12, value in vec(any::<u8>(), 0..6),
        ) {
            let record = of(&model);
            prop_assert_eq!(all(&record), model.clone());
            prop_assert_eq!(record.is_empty(), model.is_empty());
            prop_assert_eq!(Record::from_bytes(record.to_bytes()), Ok(record.clone()));
            let bytes = record.to_bytes();
            let lent = Record::read(bytes.as_slice()).unwrap();
            prop_assert!(lent.iter().eq(record.iter()));
            // One it has, if it has one, else likely none.
            let id = model.keys().nth(usize::from(id)).copied().unwrap_or_else(|| PropertyId::new(id));
            prop_assert_eq!(record.get(id), model.get(&id).map(Vec::as_slice));
            let _before = model.insert(id, value.clone());
            prop_assert_eq!(record.with(id, &value), Ok(of(&model)));
            let _it = model.remove(&id);
            prop_assert_eq!(record.without(id), of(&model));
        }

        #[test]
        fn bytes_that_read_are_the_only_ones_of_their_record(
            head in 0_u8..4, wide: bool, rest in vec(0_u8..4, 0..24),
        ) {
            let bytes = [vec![head, if wide { 0x80 } else { 0 }], rest].concat();
            if let Ok(record) = Record::from_bytes(bytes.clone()) {
                prop_assert_eq!(of(&all(&record)).to_bytes(), bytes);
            }
        }
    }

    #[test]
    fn ends_take_four_bytes_past_two_bytes_reach() {
        let id = PropertyId::new;
        let narrow = Record::of([(id(1), vec![7; 0xFFFF])]).unwrap();
        assert_eq!(narrow.to_bytes().len(), 2 + 2 + 2 + 0xFFFF);
        let wide = narrow.with(id(9), b"x").unwrap();
        assert_eq!(wide.to_bytes().len(), 2 + 2 * (2 + 4) + 0x1_0000);
        assert_eq!(wide.get(id(1)), Some(vec![7; 0xFFFF].as_slice()));
        assert_eq!(wide.get(id(9)), Some(b"x".as_slice()));
        assert_eq!(Record::from_bytes(wide.to_bytes()), Ok(wide.clone()));
        assert_eq!(wide.without(id(9)), narrow, "narrow again");
    }

    #[test]
    fn a_record_keeps_so_many_properties() {
        let many = |count: u16| Record::of((0..count).map(|id| (PropertyId::new(id), Vec::new())));
        let most = many(0x7FFF).unwrap();
        assert_eq!(most.get(PropertyId::new(0x7FFE)), Some(b"".as_slice()));
        assert_eq!(Record::from_bytes(most.to_bytes()), Ok(most));
        assert_eq!(many(0x8000), Err(TooLarge));
    }

    #[test]
    fn other_bytes_are_no_record() {
        let read = |bytes: &[u8]| Record::from_bytes(bytes.to_vec());
        assert_eq!(read(&[0, 0]), Ok(Record::default()));
        assert_eq!(read(&[0]), Err(Malformed::Truncated));
        for (bytes, why) in [
            (b"\x01\0\x01\0".as_slice(), "no end"),
            (b"\x01\0\x01", "half a property"),
            (b"\x01\0\x01\0\x02\0a", "a value cut short"),
            (b"\x01\0\x01\0\x01\0ab", "bytes after the last value"),
            (b"\0\0a", "bytes after none"),
            (b"\x02\0\x01\0\x01\0\0\0\0\0", "a property twice"),
            (b"\x02\0\x02\0\x01\0\0\0\0\0", "properties out of order"),
            (b"\x02\0\x01\0\x02\0\x01\0\0\0", "ends out of order"),
            (b"\x01\x80\x01\0\x01\0\0\0a", "ends wider than they need"),
            (b"\0\x80", "wide ends of no value"),
        ] {
            assert_eq!(read(bytes), Err(Malformed::Record), "{why}");
        }
    }

    #[test]
    fn a_property_is_its_number() {
        assert_eq!(PropertyId::new(7).get(), 7);
        assert_eq!(PropertyId::new(7).to_string(), "7");
        let record = Record::of([(PropertyId::new(7), vec![1])]).unwrap();
        assert_eq!(format!("{record:?}"), "{PropertyId(7): [1]}");
    }
}
