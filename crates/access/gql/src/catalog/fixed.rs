//! The values that a graph can have with what they are of, as they take as
//! many bytes whatever they are.

use lara_graph::ValueKind;
use leaph_gql::Value;
use leaph_gql::ast::ValueType;
use leaph_gql::value::moment::Moment;
use oleaph_codec::{DecodeError, Reader};
use oleaph_data::PropertyId;
use oleaph_graph::PropertyValue;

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

    const SECOND: i128 = 1_000_000_000;
    const DAY: u64 = 86_400_000_000_000;

    fn moment() -> impl Strategy<Value = (i64, u32)> {
        any::<i64>().prop_map(|nanos| Moment::Within(nanos).parts())
    }

    /// The values of a type, for a table to keep.
    pub(in crate::catalog) fn values(fixed: Fixed) -> BoxedStrategy<Value> {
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
