//! How the properties of an edge lie in the value that the graph keeps with
//! it (`STORAGE INLINE`).
//!
//! An edge that has just the properties that the [`Layout`] of its label
//! names, each a value of the kind there, carries them all as one number and
//! has no record. Any other has one, and goes by a number of its own.
//!
//! A label has one layout for good: whoever reads an edge by an older catalog
//! or as of an earlier moment is to take its number apart as whoever wrote it
//! put it together. When a table goes, its name is given another number
//! ([`Catalog::undeclare`](super::Catalog::undeclare)).

use std::collections::BTreeMap;

use lara_graph::{EdgeLabel, ValueKind};
use leaph_gql::Value;
use leaph_gql::ast::ValueType;
use leaph_gql::value::moment::Moment;
use oleaph_codec::{DecodeError, Reader, put_count};
use oleaph_data::{PropertyId, Record};
use oleaph_graph::EdgeValue;

use super::visible::Visible;

/// How many bytes the number of an edge has at most.
const WIDEST: u8 = 8;

/// Set in the tag of a column that is hidden.
const HIDDEN: u8 = 1 << 7;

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
    const ALL: [Self; 17] = [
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
    pub(super) fn of(kind: &ValueType) -> Option<Self> {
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
    const fn width(self) -> u8 {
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
    fn pack(self, value: &Value) -> Option<u64> {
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
                (if bits >> 31 == 0 {
                    bits.saturating_add(1 << 31)
                } else {
                    !bits
                })
                .into()
            }
            (Self::Float64, Value::Float64(value)) => {
                let bits = value.to_bits();
                if bits >> 63 == 0 {
                    bits.saturating_add(1 << 63)
                } else {
                    !bits
                }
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
    fn unpack(self, packed: u64) -> Option<Value> {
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
}

/// `value` so that the order stays as it is.
const fn signed(value: i64) -> u64 {
    value.cast_unsigned() ^ (1 << 63)
}

/// What [`signed`] made `value` of.
const fn unsigned(value: u64) -> i64 {
    (value ^ (1 << 63)).cast_signed()
}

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

    /// It, that of `label`, to whoever sees what is `visible`.
    fn seen(&self, label: EdgeLabel, visible: &Visible) -> Self {
        let columns = self.0.iter().map(|(property, fixed)| {
            let shown = property.filter(|property| visible.edge_shows(label, *property));
            (shown, *fixed)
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

/// The number that an edge carries as `value`.
pub(crate) fn packed(value: &EdgeValue) -> Option<u64> {
    let mut bytes = [0; 8];
    let from = bytes.len().checked_sub(value.bytes().len())?;
    bytes.get_mut(from..)?.copy_from_slice(value.bytes());
    Some(u64::from_be_bytes(bytes))
}

/// The layouts of the labels that have one.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Layouts(BTreeMap<EdgeLabel, Layout>);

impl Layouts {
    /// That of the edges of `label`.
    pub(crate) fn get(&self, label: EdgeLabel) -> Option<&Layout> {
        self.0.get(&label)
    }

    /// Whether no label has any.
    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// These, as they are to whoever sees what is `visible`.
    pub(super) fn seen(&self, visible: &Visible) -> Self {
        let held = self
            .0
            .iter()
            .filter(|(label, _)| visible.has_edges(**label));
        let seen = held.map(|(label, layout)| (*label, layout.seen(*label, visible)));
        Self(seen.collect())
    }

    /// These with `layout` for `label`, unless it has one.
    pub(super) fn with(&self, label: EdgeLabel, layout: Option<Layout>) -> Self {
        let mut layouts = self.clone();
        if let Some(layout) = layout {
            let _held = layouts.0.entry(label).or_insert(layout);
        }
        layouts
    }

    /// Whether they hide a column from whoever they are for.
    pub(super) fn hide(&self) -> bool {
        let mut columns = self.0.values().flat_map(|Layout(columns)| columns);
        columns.any(|(property, _)| property.is_none())
    }

    /// Appends `count u32 | (label u16 | columns u8 | (property u16 | kind
    /// u8)*)*`, the labels ascending. The kind of a column that is hidden has
    /// its highest bit set, and its property is 0.
    pub(super) fn encode(&self, out: &mut Vec<u8>) -> std::io::Result<()> {
        put_count(out, self.0.len())?;
        for (label, Layout(columns)) in &self.0 {
            out.extend_from_slice(&label.id().to_le_bytes());
            out.push(u8::try_from(columns.len()).map_err(std::io::Error::other)?);
            for (property, fixed) in columns {
                let tag = Fixed::ALL.iter().position(|kind| kind == fixed);
                let tag = tag.and_then(|tag| u8::try_from(tag).ok());
                let tag = tag.unwrap_or(u8::MAX);
                let shown = property.map(|property| (property.get(), tag));
                let (number, tag) = shown.unwrap_or_else(|| (0, tag.saturating_add(HIDDEN)));
                out.extend_from_slice(&number.to_le_bytes());
                out.push(tag);
            }
        }
        Ok(())
    }

    /// Takes what [`Self::encode`] appended off the front of `reader`.
    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let mut layouts = BTreeMap::new();
        for _ in 0..reader.read::<u32>()? {
            let label = EdgeLabel::new(reader.read()?);
            let columns = (0..reader.read::<u8>()?).map(|_| {
                let (property, tag) = (reader.read()?, reader.read::<u8>()?);
                let property = match (tag & HIDDEN, property) {
                    (0, property) => Some(PropertyId::new(property)),
                    (_, 0) => None,
                    _ => return Err(DecodeError::Invalid),
                };
                let fixed = Fixed::ALL.get(usize::from(tag & !HIDDEN));
                Ok((property, *fixed.ok_or(DecodeError::Invalid)?))
            });
            let layout = Layout::fitting(columns.collect::<Result<_, DecodeError>>()?);
            let layout = layout.ok().flatten().ok_or(DecodeError::Invalid)?;
            let last = layouts.last_key_value();
            if last.is_some_and(|(last, _)| *last >= label) {
                return Err(DecodeError::Invalid);
            }
            let _none = layouts.insert(label, layout);
        }
        Ok(Self(layouts))
    }
}

#[cfg(test)]
mod tests {
    use leaph_gql::ast::Keyword;
    use leaph_gql::value::cmp::compare_values;
    use proptest::prelude::*;

    use super::*;

    const SECOND: i128 = 1_000_000_000;
    const DAY: u64 = 86_400_000_000_000;

    fn moment() -> impl Strategy<Value = (i64, u32)> {
        any::<i64>().prop_map(|nanos| Moment::Within(nanos).parts())
    }

    /// The values of a type, for a table to keep.
    fn values(fixed: Fixed) -> BoxedStrategy<Value> {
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
            Fixed::Float32 => any::<f32>().prop_map(Value::Float32).boxed(),
            Fixed::Float64 => any::<f64>().prop_map(Value::Float64).boxed(),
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

    proptest! {
        #[test]
        fn a_number_says_all_of_a_record((layout, values) in laid()) {
            let record = record(&values);
            let number = layout.pack(&record).unwrap();
            prop_assert_eq!(layout.unpack(number), Some(record));
            let value = layout.value(number).unwrap();
            prop_assert_eq!(value.bytes().len(), usize::from(layout.width()));
            prop_assert_eq!(packed(&value), Some(number));
        }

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
            let layouts = Layouts(laid.collect());
            let mut columns = layouts.0.values().flat_map(|Layout(columns)| columns);
            prop_assert_eq!(layouts.hide(), columns.any(|(id, _)| id.is_none()));
            let mut bytes = Vec::new();
            layouts.encode(&mut bytes).unwrap();
            let mut reader = Reader::new(&bytes);
            prop_assert_eq!(Layouts::decode(&mut reader), Ok(layouts));
            prop_assert!(reader.finish().is_ok());
        }
    }

    #[test]
    fn the_types_of_a_fixed_width_are_told() {
        let named = |name: &str| Keyword::new(name);
        for (kind, fixed) in [
            (
                ValueType::Bool {
                    keyword: named("BOOL"),
                },
                Fixed::Bool,
            ),
            (
                ValueType::Int8 {
                    keyword: named("INT8"),
                },
                Fixed::Int8,
            ),
            (
                ValueType::Int16 {
                    keyword: named("INT16"),
                },
                Fixed::Int16,
            ),
            (
                ValueType::Int32 {
                    keyword: named("INT32"),
                },
                Fixed::Int32,
            ),
            (
                ValueType::Int64 {
                    keyword: named("INT64"),
                },
                Fixed::Int64,
            ),
            (
                ValueType::Uint8 {
                    keyword: named("UINT8"),
                },
                Fixed::Uint8,
            ),
            (
                ValueType::Uint16 {
                    keyword: named("UINT16"),
                },
                Fixed::Uint16,
            ),
            (
                ValueType::Uint32 {
                    keyword: named("UINT32"),
                },
                Fixed::Uint32,
            ),
            (
                ValueType::Uint64 {
                    keyword: named("UINT64"),
                },
                Fixed::Uint64,
            ),
            (
                ValueType::Float32 {
                    keyword: named("FLOAT32"),
                },
                Fixed::Float32,
            ),
            (
                ValueType::Float64 {
                    keyword: named("FLOAT64"),
                },
                Fixed::Float64,
            ),
            (ValueType::Date, Fixed::Date),
            (ValueType::Time, Fixed::Time),
            (
                ValueType::LocalTime {
                    keyword: named("LOCAL TIME"),
                },
                Fixed::LocalTime,
            ),
            (ValueType::DateTime, Fixed::DateTime),
            (ValueType::Timestamp, Fixed::LocalDateTime),
        ] {
            assert_eq!(Fixed::of(&kind), Some(fixed), "{kind:?}");
            let never_null = ValueType::NotNull(Box::new(kind));
            assert_eq!(Fixed::of(&never_null), Some(fixed));
        }
        assert_eq!(Fixed::of(&ValueType::Json), None);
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
        let read = |bytes: &[u8]| Layouts::decode(&mut Reader::new(bytes));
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
