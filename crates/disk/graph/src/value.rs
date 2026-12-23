//! What a vertex has under a property, as it travels: its type is known
//! only as it runs, so it is kept beside the bytes.
//!
//! ```text
//! type  = kind (1 raw | 2 bool | 3 unsigned | 4 signed | 5 float | 6 custom)
//!       | width u8, 1 to 16
//! value = type | byte * width
//! ```

use lara_graph::{Property, Value, ValueKind};
use oleaph_codec::{DecodeError, Reader};

const RAW: u8 = 1;
const BOOL: u8 = 2;
const UNSIGNED: u8 = 3;
const SIGNED: u8 = 4;
const FLOAT: u8 = 5;
const CUSTOM: u8 = 6;

/// The widest value a graph keeps under a property.
const WIDEST: usize = 16;

/// A property whose values' type is known only as it runs: the
/// [`Property`] of the same number, whatever its type.
pub type AnyProperty = Property<PropertyValue>;

/// The type of a property's values: how wide they are, and what they are
/// of that width.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ValueType {
    kind: ValueKind,
    width: u8,
}

/// A value of a property, as its graph keeps it: bytes that sort as the
/// values do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PropertyValue {
    of: ValueType,
    /// The value, then zeros.
    bytes: [u8; WIDEST],
}

/// A type whose values are no bytes wide, or more than 16, which no
/// property keeps.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("a property's value is 1 to 16 bytes wide")]
#[non_exhaustive]
pub struct Unkept;

impl ValueType {
    /// The type `V`.
    ///
    /// # Errors
    ///
    /// [`Unkept`] when no property keeps values as wide.
    pub fn of<V: Value>() -> Result<Self, Unkept> {
        Self::sized(V::KIND, V::Bytes::default().as_ref().len())
    }

    /// The type of values of `kind` that are `width` bytes wide.
    pub(crate) fn sized(kind: ValueKind, width: usize) -> Result<Self, Unkept> {
        match u8::try_from(width) {
            Ok(width) if (1..=WIDEST).contains(&usize::from(width)) => Ok(Self { kind, width }),
            _ => Err(Unkept),
        }
    }

    pub(crate) const fn kind(self) -> ValueKind {
        self.kind
    }

    pub(crate) const fn width(self) -> u8 {
        self.width
    }

    /// Whether a value of this type is read as one of `other`: raw bytes
    /// are what any value of the width is read as.
    pub(crate) fn reads_as(self, other: Self) -> bool {
        self.width == other.width && (other.kind == ValueKind::RawBytes || self.kind == other.kind)
    }

    /// Appends the type as the module docs write it.
    pub(crate) fn encode(self, out: &mut Vec<u8>) {
        out.push(match self.kind {
            ValueKind::RawBytes => RAW,
            ValueKind::Bool => BOOL,
            ValueKind::Unsigned => UNSIGNED,
            ValueKind::Signed => SIGNED,
            ValueKind::Float => FLOAT,
            ValueKind::Custom | _ => CUSTOM,
        });
        out.push(self.width);
    }

    /// Takes one type off the front of `reader`.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let kind = match reader.read::<u8>()? {
            RAW => ValueKind::RawBytes,
            BOOL => ValueKind::Bool,
            UNSIGNED => ValueKind::Unsigned,
            SIGNED => ValueKind::Signed,
            FLOAT => ValueKind::Float,
            CUSTOM => ValueKind::Custom,
            other => return Err(DecodeError::Tag(other)),
        };
        let width = usize::from(reader.read::<u8>()?);
        Self::sized(kind, width).map_err(|Unkept| DecodeError::Invalid)
    }
}

impl PropertyValue {
    /// `value`, to be kept.
    ///
    /// # Errors
    ///
    /// [`Unkept`] when no property keeps values as wide.
    pub fn of<V: Value>(value: &V) -> Result<Self, Unkept> {
        let bytes = value.to_sortable_bytes();
        let of = ValueType::sized(V::KIND, bytes.as_ref().len())?;
        Ok(Self::zero(of).with(bytes.as_ref()))
    }

    /// The value of type `of` whose bytes are zeros, to be read into.
    pub(crate) const fn zero(of: ValueType) -> Self {
        Self {
            of,
            bytes: [0; WIDEST],
        }
    }

    /// The value, if it is a `V`: of its width and kind, or `V` is raw
    /// bytes of its width.
    #[must_use]
    pub fn read<V: Value>(&self) -> Option<V> {
        let of = ValueType::of::<V>().ok()?;
        if !self.of.reads_as(of) {
            return None;
        }
        let mut bytes = V::Bytes::default();
        bytes
            .as_mut()
            .iter_mut()
            .zip(self.bytes())
            .for_each(|(read, byte)| *read = *byte);
        Some(V::from_sortable_bytes(&bytes))
    }

    /// Its type.
    #[must_use]
    pub const fn value_type(&self) -> ValueType {
        self.of
    }

    /// The bytes its graph keeps.
    pub(crate) fn bytes(&self) -> &[u8] {
        self.bytes
            .get(..usize::from(self.of.width))
            .unwrap_or_default()
    }

    /// The same, to be read into.
    pub(crate) fn bytes_mut(&mut self) -> &mut [u8] {
        self.bytes
            .get_mut(..usize::from(self.of.width))
            .unwrap_or_default()
    }

    /// The value of its type kept as `bytes`, which are as wide.
    fn with(mut self, bytes: &[u8]) -> Self {
        self.bytes_mut()
            .iter_mut()
            .zip(bytes)
            .for_each(|(kept, byte)| *kept = *byte);
        self
    }

    /// Appends the value as the module docs write it.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) {
        self.of.encode(out);
        out.extend_from_slice(self.bytes());
    }

    /// Takes one value off the front of `reader`.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let of = ValueType::decode(reader)?;
        let bytes = reader.take(usize::from(of.width))?;
        Ok(Self::zero(of).with(bytes))
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use proptest::prelude::*;

    use super::*;

    /// Values of several types.
    pub(crate) fn values() -> impl Strategy<Value = PropertyValue> {
        prop_oneof![
            any::<u32>().prop_map(|value| PropertyValue::of(&value)),
            any::<i64>().prop_map(|value| PropertyValue::of(&value)),
            any::<f64>().prop_map(|value| PropertyValue::of(&value)),
            any::<bool>().prop_map(|value| PropertyValue::of(&value)),
            any::<[u8; 16]>().prop_map(|value| PropertyValue::of(&value)),
            any::<u8>().prop_map(|value| PropertyValue::of(&Mine(value))),
        ]
        .prop_filter_map("kept", Result::ok)
    }

    /// A type of the caller's own.
    #[derive(Debug, PartialEq, Eq)]
    struct Mine(u8);

    impl Value for Mine {
        type Bytes = [u8; 1];

        fn to_bytes(&self) -> Self::Bytes {
            [self.0]
        }

        fn from_bytes([byte]: &Self::Bytes) -> Self {
            Self(*byte)
        }
    }

    proptest! {
        #[test]
        fn a_value_comes_back_as_it_went(value in values()) {
            let mut out = Vec::new();
            value.encode(&mut out);
            let mut reader = Reader::new(&out);
            prop_assert_eq!(PropertyValue::decode(&mut reader), Ok(value));
            prop_assert!(reader.finish().is_ok(), "read whole");
        }

        #[test]
        fn any_bytes_decode_or_fail_without_panicking(bytes in proptest::collection::vec(any::<u8>(), 0..32)) {
            let mut reader = Reader::new(&bytes);
            if let Ok(value) = PropertyValue::decode(&mut reader) {
                let used = bytes.len().saturating_sub(reader.remaining());
                let mut again = Vec::new();
                value.encode(&mut again);
                prop_assert_eq!(Some(&again[..]), bytes.get(..used), "the same bytes");
            }
        }
    }

    #[test]
    fn a_value_is_read_as_its_own_type_or_as_raw_bytes() {
        let value = PropertyValue::of(&-7_i32).expect("four bytes");
        assert_eq!(value.read::<i32>(), Some(-7));
        assert_eq!(value.read::<u32>(), None, "another kind");
        assert_eq!(value.read::<i64>(), None, "another width");
        assert_eq!(
            value.read::<[u8; 4]>(),
            Some([0x7f, 0xff, 0xff, 0xf9]),
            "raw"
        );
        let raw = PropertyValue::of(&[1_u8, 2, 3, 4]).expect("four bytes");
        assert_eq!(raw.read::<i32>(), None, "raw bytes are no number");
        let mine = PropertyValue::of(&Mine(3)).expect("one byte");
        assert_eq!(mine.read::<Mine>(), Some(Mine(3)));
    }

    #[test]
    fn what_no_property_keeps_is_refused() {
        assert_eq!(PropertyValue::of(&()), Err(Unkept), "no bytes");
        assert_eq!(PropertyValue::of(&[0_u8; 17]), Err(Unkept), "too many");
        assert_eq!(ValueType::of::<()>(), Err(Unkept));
        assert!(ValueType::of::<[u8; 16]>().is_ok(), "the widest");
        let decode = |bytes: [u8; 2]| ValueType::decode(&mut Reader::new(&bytes));
        assert_eq!(decode([UNSIGNED, 0]), Err(DecodeError::Invalid));
        assert_eq!(decode([RAW, 17]), Err(DecodeError::Invalid));
        assert_eq!(decode([9, 1]), Err(DecodeError::Tag(9)));
    }
}
