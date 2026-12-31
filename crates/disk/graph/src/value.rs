//! What a vertex has under a property, and what an edge carries, as they
//! travel: their types are known only as they run, so each is kept beside
//! the bytes.
//!
//! ```text
//! type  = kind (1 raw | 2 bool | 3 unsigned | 4 signed | 5 float | 6 custom)
//!       | width u8, 1 to 32, but an edge's past 16 only 20, 24, 28 or 32
//! value = type | byte * width
//! ```

use std::cmp::Ordering;
use std::fmt::Debug;
use std::hash::Hash;
use std::marker::PhantomData;

use lara_graph::low_level::Width;
use lara_graph::{Property, Value, ValueKind};
use oleaph_codec::{DecodeError, Reader};

const RAW: u8 = 1;
const BOOL: u8 = 2;
const UNSIGNED: u8 = 3;
const SIGNED: u8 = 4;
const FLOAT: u8 = 5;
const CUSTOM: u8 = 6;

/// The widest value a graph keeps, in bytes.
const WIDEST: usize = 32;

mod sealed {
    pub trait Sealed {}
}

/// What a graph keeps a value for: [`UnderProperty`] or [`AtEdge`]. It decides
/// how wide the value may be.
pub trait Keeper: sealed::Sealed + Debug + Copy + Eq + Hash {
    /// Whether values `width` bytes wide are kept there.
    fn keeps(width: u8) -> bool;
}

/// What a vertex has under a property: of any width up to the widest.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[expect(
    clippy::exhaustive_enums,
    reason = "a name for a place, with no values"
)]
pub enum UnderProperty {}

/// What an edge carries: of the widths a [`Width`] tells.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[expect(
    clippy::exhaustive_enums,
    reason = "a name for a place, with no values"
)]
pub enum AtEdge {}

impl sealed::Sealed for UnderProperty {}

impl sealed::Sealed for AtEdge {}

impl Keeper for UnderProperty {
    fn keeps(width: u8) -> bool {
        (1..=WIDEST).contains(&usize::from(width))
    }
}

impl Keeper for AtEdge {
    fn keeps(width: u8) -> bool {
        width != 0 && Width::new(width).is_some()
    }
}

/// A property whose values' type is known only as it runs: the
/// [`Property`] of the same number, whatever its type.
pub type AnyProperty = Property<PropertyValue>;

/// The type of a property's values.
pub type PropertyType = ValueType<UnderProperty>;

/// The type of the values a label's edges carry.
pub type EdgeType = ValueType<AtEdge>;

/// The type of values a graph keeps at `P`: how wide they are, and what they
/// are of that width.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ValueType<P: Keeper> {
    kind: ValueKind,
    width: u8,
    place: PhantomData<P>,
}

/// A value of a property, as its graph keeps it: bytes that sort as the
/// values do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PropertyValue(Typed<UnderProperty>);

/// What an edge carries, as its graph keeps it. Those of one type have an
/// order, that of their bytes, by which every replica finds the least.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct EdgeValue(Typed<AtEdge>);

impl Ord for EdgeValue {
    fn cmp(&self, other: &Self) -> Ordering {
        let key = |value: &Self| (value.0.of.tag(), value.0.of.width, value.0.bytes);
        key(self).cmp(&key(other))
    }
}

impl PartialOrd for EdgeValue {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Bytes, and the type of the value they keep.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct Typed<P: Keeper> {
    of: ValueType<P>,
    /// The value, then zeros.
    bytes: [u8; WIDEST],
}

/// A type whose values are of a width that no graph keeps: under a property
/// they are 1 to 32 bytes, and at an edge 1 to 16, 20, 24, 28 or 32.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("a property is 1 to 32 bytes wide, and what an edge carries 1 to 16, 20, 24, 28 or 32")]
#[non_exhaustive]
pub struct Unkept;

impl<P: Keeper> ValueType<P> {
    /// The type `V`.
    ///
    /// # Errors
    ///
    /// [`Unkept`] when no graph keeps values as wide.
    pub fn of<V: Value>() -> Result<Self, Unkept> {
        Self::sized(V::KIND, V::Bytes::default().as_ref().len())
    }

    /// The type of values of `kind` that are `width` bytes wide.
    ///
    /// # Errors
    ///
    /// [`Unkept`] when no graph keeps values as wide.
    pub fn sized(kind: ValueKind, width: usize) -> Result<Self, Unkept> {
        let width = u8::try_from(width).ok().filter(|&width| P::keeps(width));
        Ok(Self {
            kind,
            width: width.ok_or(Unkept)?,
            place: PhantomData,
        })
    }

    /// What its values are.
    #[must_use]
    pub const fn kind(self) -> ValueKind {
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

    /// The byte its kind travels as.
    const fn tag(self) -> u8 {
        match self.kind {
            ValueKind::RawBytes => RAW,
            ValueKind::Bool => BOOL,
            ValueKind::Unsigned => UNSIGNED,
            ValueKind::Signed => SIGNED,
            ValueKind::Float => FLOAT,
            ValueKind::Custom | _ => CUSTOM,
        }
    }

    /// Appends the type as the module docs write it.
    pub(crate) fn encode(self, out: &mut Vec<u8>) {
        out.extend_from_slice(&[self.tag(), self.width]);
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

impl<P: Keeper> Typed<P> {
    /// The value of type `of` whose bytes are zeros, to be read into.
    const fn zero(of: ValueType<P>) -> Self {
        Self {
            of,
            bytes: [0; WIDEST],
        }
    }

    /// The value of `kind` kept as `bytes`.
    fn new(kind: ValueKind, bytes: &[u8]) -> Result<Self, Unkept> {
        let of = ValueType::sized(kind, bytes.len())?;
        let mut value = Self::zero(of);
        copy(bytes, value.bytes_mut());
        Ok(value)
    }

    /// The bytes that keep a `V`, if it is one: of its width and kind, or
    /// `V` is raw bytes of its width.
    fn read<V: Value>(&self) -> Option<V::Bytes> {
        let of = ValueType::<P>::of::<V>().ok()?;
        self.of.reads_as(of).then(|| {
            let mut bytes = V::Bytes::default();
            copy(self.bytes(), bytes.as_mut());
            bytes
        })
    }

    fn bytes(&self) -> &[u8] {
        self.bytes
            .get(..usize::from(self.of.width))
            .unwrap_or_default()
    }

    fn bytes_mut(&mut self) -> &mut [u8] {
        self.bytes
            .get_mut(..usize::from(self.of.width))
            .unwrap_or_default()
    }

    fn encode(&self, out: &mut Vec<u8>) {
        self.of.encode(out);
        out.extend_from_slice(self.bytes());
    }

    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let mut value = Self::zero(ValueType::decode(reader)?);
        copy(reader.take(usize::from(value.of.width))?, value.bytes_mut());
        Ok(value)
    }
}

/// Copies `from` to `to`, which is as long.
const fn copy(from: &[u8], to: &mut [u8]) {
    if from.len() == to.len() {
        to.copy_from_slice(from);
    }
}

impl PropertyValue {
    /// `value`, to be kept.
    ///
    /// # Errors
    ///
    /// [`Unkept`] when no graph keeps values as wide.
    pub fn of<V: Value>(value: &V) -> Result<Self, Unkept> {
        Typed::new(V::KIND, value.to_sortable_bytes().as_ref()).map(Self)
    }

    /// The value of `kind` its graph keeps as `bytes`, which sort as the
    /// values do.
    ///
    /// # Errors
    ///
    /// [`Unkept`] when no graph keeps values as wide.
    pub fn kept(kind: ValueKind, bytes: &[u8]) -> Result<Self, Unkept> {
        Typed::new(kind, bytes).map(Self)
    }

    /// The value, if it is a `V`: of its width and kind, or `V` is raw
    /// bytes of its width.
    #[must_use]
    pub fn read<V: Value>(&self) -> Option<V> {
        let bytes = self.0.read::<V>()?;
        Some(V::from_sortable_bytes(&bytes))
    }

    /// Its type.
    #[must_use]
    pub const fn value_type(&self) -> PropertyType {
        self.0.of
    }

    /// The value of type `of` whose bytes are zeros, to be read into.
    pub(crate) const fn zero(of: PropertyType) -> Self {
        Self(Typed::zero(of))
    }

    /// The bytes its graph keeps.
    #[must_use]
    pub fn bytes(&self) -> &[u8] {
        self.0.bytes()
    }

    /// The same, to be read into.
    pub(crate) fn bytes_mut(&mut self) -> &mut [u8] {
        self.0.bytes_mut()
    }

    /// Appends the value as the module docs write it.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) {
        self.0.encode(out);
    }

    /// Takes one value off the front of `reader`.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Typed::decode(reader).map(Self)
    }
}

impl EdgeValue {
    /// `value`, to be carried.
    ///
    /// # Errors
    ///
    /// [`Unkept`] when no graph keeps values as wide.
    pub fn of<V: Value>(value: &V) -> Result<Self, Unkept> {
        Typed::new(V::KIND, value.to_bytes().as_ref()).map(Self)
    }

    /// The value, if it is a `V`: of its width and kind, or `V` is raw
    /// bytes of its width.
    #[must_use]
    pub fn read<V: Value>(&self) -> Option<V> {
        let bytes = self.0.read::<V>()?;
        Some(V::from_bytes(&bytes))
    }

    /// The value of `kind` an edge carries as `bytes`; `None` for no bytes,
    /// or as many as no graph keeps.
    #[must_use]
    pub fn carried(kind: ValueKind, bytes: &[u8]) -> Option<Self> {
        Typed::new(kind, bytes).map(Self).ok()
    }

    /// Its type.
    #[must_use]
    pub const fn value_type(&self) -> EdgeType {
        self.0.of
    }

    /// The bytes its graph keeps.
    #[must_use]
    pub fn bytes(&self) -> &[u8] {
        self.0.bytes()
    }

    /// Appends the value as the module docs write it.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) {
        self.0.encode(out);
    }

    /// Takes one value off the front of `reader`.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Typed::decode(reader).map(Self)
    }
}

/// The values under a property that are of use: from one to another, both
/// among them, as their bytes sort.
///
/// A vertex that has none under the property is not ruled out: what it has may
/// be kept elsewhere. Neither is one that has a value that nothing [is said
/// of](Self::among).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Bounds {
    property: AnyProperty,
    low: PropertyValue,
    high: PropertyValue,
    /// The first and the last value that they say something of.
    among: (PropertyValue, PropertyValue),
}

impl Bounds {
    /// Those of `property` from `low` to `high`: none, if `low` comes after
    /// `high`.
    #[must_use]
    pub fn new(property: AnyProperty, low: PropertyValue, high: PropertyValue) -> Self {
        Self {
            property,
            low,
            high,
            among: (filled(low, u8::MIN), filled(low, u8::MAX)),
        }
    }

    /// The same, but that they say nothing of what comes before `least` or
    /// after `most`, as wide as they are: that is not ruled out.
    #[must_use]
    pub const fn among(self, least: PropertyValue, most: PropertyValue) -> Self {
        Self {
            among: (least, most),
            ..self
        }
    }

    /// The property they are of.
    pub(crate) const fn property(&self) -> AnyProperty {
        self.property
    }

    /// Whether `value` is of their type and none of them.
    pub(crate) fn rule_out(&self, value: &PropertyValue) -> bool {
        let is_told = is_within(value, (&self.among.0, &self.among.1));
        value.bytes().len() == self.low.bytes().len()
            && is_told
            && !is_within(value, (&self.low, &self.high))
    }

    /// The first and the last of the values before them that they rule out, and
    /// of those after them, where there are any.
    pub(crate) fn others(&self) -> impl Iterator<Item = (PropertyValue, PropertyValue)> {
        let (least, most) = self.among;
        let before = beside(self.low, |byte| byte.checked_sub(1), u8::MAX);
        let before = before.map(|last| (least, sorted(last, most).0));
        let after = beside(self.high, |byte| byte.checked_add(1), u8::MIN);
        let after = after.map(|first| (sorted(first, least).1, most));
        let both = before.into_iter().chain(after);
        both.filter(|(first, last)| first.bytes() <= last.bytes())
    }
}

/// Whether `value` is one of those from one to another, as their bytes sort.
fn is_within(value: &PropertyValue, (first, last): (&PropertyValue, &PropertyValue)) -> bool {
    first.bytes() <= value.bytes() && value.bytes() <= last.bytes()
}

/// The two as their bytes sort.
fn sorted(one: PropertyValue, other: PropertyValue) -> (PropertyValue, PropertyValue) {
    if one.bytes() <= other.bytes() {
        (one, other)
    } else {
        (other, one)
    }
}

/// A value as wide as `like`, each of whose bytes is `byte`.
fn filled(mut like: PropertyValue, byte: u8) -> PropertyValue {
    like.bytes_mut().fill(byte);
    like
}

/// The value beside `value`, on the side that `step` takes a byte to; those it
/// takes no further begin anew at `anew`. `None` past the last one.
fn beside(
    mut value: PropertyValue,
    step: impl Fn(u8) -> Option<u8>,
    anew: u8,
) -> Option<PropertyValue> {
    for byte in value.bytes_mut().iter_mut().rev() {
        if let Some(next) = step(*byte) {
            *byte = next;
            return Some(value);
        }
        *byte = anew;
    }
    None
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
            any::<[u8; 17]>().prop_map(|value| PropertyValue::of(&value)),
            any::<[u8; 32]>().prop_map(|value| PropertyValue::of(&value)),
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

    /// Values edges carry, of few types and small, so that some are alike.
    pub(crate) fn carried() -> impl Strategy<Value = EdgeValue> {
        prop_oneof![
            (0_u32..3).prop_map(|value| EdgeValue::of(&value)),
            (-1_i64..2).prop_map(|value| EdgeValue::of(&value)),
            (0_u8..3).prop_map(|value| EdgeValue::of(&[value; 32])),
        ]
        .prop_filter_map("kept", Result::ok)
    }

    proptest! {
        #[test]
        fn an_edges_value_comes_back_as_it_went(value in carried()) {
            let mut out = Vec::new();
            value.encode(&mut out);
            let mut reader = Reader::new(&out);
            prop_assert_eq!(EdgeValue::decode(&mut reader), Ok(value));
            prop_assert!(reader.finish().is_ok(), "read whole");
        }

        #[test]
        fn a_value_comes_back_as_it_went(value in values()) {
            let mut out = Vec::new();
            value.encode(&mut out);
            let mut reader = Reader::new(&out);
            prop_assert_eq!(PropertyValue::decode(&mut reader), Ok(value));
            prop_assert!(reader.finish().is_ok(), "read whole");
        }

        #[test]
        fn any_bytes_decode_or_fail_without_panicking(bytes in proptest::collection::vec(any::<u8>(), 0..40)) {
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
    fn an_edge_keeps_a_value_as_lara_graph_does() {
        let value = EdgeValue::of(&-7_i32).expect("four bytes");
        assert_eq!(value.bytes(), (-7_i32).to_bytes());
        assert_eq!(value.read::<i32>(), Some(-7));
        assert_eq!(value.read::<u32>(), None, "another kind");
        assert_eq!(EdgeValue::of(&()), Err(Unkept), "no value");
    }

    #[test]
    fn an_edge_keeps_what_lara_graph_carries() {
        for width in 0..=40 {
            let kept = u8::try_from(width).ok().and_then(Width::new);
            let bytes = vec![7; width];
            let value = EdgeValue::carried(ValueKind::RawBytes, &bytes);
            assert_eq!(value.is_some(), width > 0 && kept.is_some(), "{width}");
            assert!(value.is_none_or(|value| value.bytes() == bytes), "{width}");
        }
        assert_eq!(usize::from(lara_graph::MAX_WIDTH), WIDEST, "the widest");
    }

    #[test]
    fn what_no_property_keeps_is_refused() {
        assert_eq!(PropertyValue::of(&()), Err(Unkept), "no bytes");
        assert_eq!(PropertyType::of::<()>(), Err(Unkept));
        for width in 0..=40 {
            let value = PropertyValue::kept(ValueKind::RawBytes, &vec![7; width]);
            assert_eq!(value.is_ok(), (1..=32).contains(&width), "{width}");
        }
        let decode = |bytes: [u8; 2]| PropertyType::decode(&mut Reader::new(&bytes));
        assert_eq!(decode([UNSIGNED, 0]), Err(DecodeError::Invalid));
        assert!(decode([RAW, 17]).is_ok(), "no edge's");
        assert_eq!(decode([RAW, 33]), Err(DecodeError::Invalid));
        let edge = |bytes: [u8; 2]| EdgeType::decode(&mut Reader::new(&bytes));
        assert_eq!(edge([RAW, 17]), Err(DecodeError::Invalid), "a property's");
        assert_eq!(decode([9, 1]), Err(DecodeError::Tag(9)));
    }

    fn value(bytes: &[u8]) -> PropertyValue {
        PropertyValue::kept(ValueKind::RawBytes, bytes).unwrap()
    }

    /// Bytes at either end of what there are, and few enough of them for the
    /// ends to meet.
    fn ends() -> impl Strategy<Value = [u8; 2]> {
        proptest::array::uniform2(prop_oneof![0_u8..3, 253_u8..])
    }

    proptest! {
        #[test]
        fn the_others_are_those_that_are_ruled_out(
            low in ends(),
            high in ends(),
            among in proptest::option::of((ends(), ends())),
            one in proptest::array::uniform2(prop_oneof![0_u8..4, 252_u8..]),
        ) {
            let bounds = Bounds::new(AnyProperty::new(3), value(&low), value(&high));
            let bounds = among.map_or(bounds, |(least, most)| {
                bounds.among(value(&least), value(&most))
            });
            let is_told = among.is_none_or(|(least, most)| (least..=most).contains(&one));
            let is_other = bounds
                .others()
                .any(|(first, last)| first.bytes() <= &one[..] && &one[..] <= last.bytes());
            prop_assert_eq!(is_other, is_told && !(low..=high).contains(&one));
            prop_assert_eq!(bounds.rule_out(&value(&one)), is_other);
        }
    }

    #[test]
    fn a_value_of_another_width_is_not_ruled_out() {
        let bounds = Bounds::new(AnyProperty::new(3), value(&[2, 0]), value(&[3, 0]));
        assert!(bounds.rule_out(&value(&[1, 0])));
        assert!(!bounds.rule_out(&value(&[1])) && !bounds.rule_out(&value(&[1, 0, 0])));
    }
}
