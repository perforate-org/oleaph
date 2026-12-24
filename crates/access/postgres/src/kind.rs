//! The types that `PostgreSQL`'s clients know values by.
//!
//! A client is told a type of each parameter and of each column, by its
//! number in `PostgreSQL`, and writes and reads values as that type has them:
//! as [`text`] or in [`binary`].

mod binary;
mod numeric;
mod text;

use leaph_gql::ast::{Keyword, ValueType};
use leaph_gql::type_check::Type;
use oleaph_gql::{Value, json, store};

use crate::frame::Format;
use crate::refusal::{Refusal, State};
use crate::reply::Filled;

/// A type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    One(Scalar),
    /// An array of them.
    Many(Scalar),
}

/// A type whose values are no arrays.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Scalar {
    Bool,
    Bytes,
    Int2,
    Int4,
    Int8,
    Float4,
    Float8,
    Numeric,
    Text,
    Varchar,
    /// Lists that are no arrays, and records.
    Json,
    Date,
    Time,
    TimeTz,
    Timestamp,
    TimestampTz,
    Interval,
    Uuid,
}

impl Scalar {
    /// All of them, each with its number in `PostgreSQL`, that of its array
    /// and how many bytes a value takes in binary, -1 where that differs.
    const NUMBERS: [(Self, u32, u32, i16); 18] = [
        (Self::Bool, 16, 1000, 1),
        (Self::Bytes, 17, 1001, -1),
        (Self::Int8, 20, 1016, 8),
        (Self::Int2, 21, 1005, 2),
        (Self::Int4, 23, 1007, 4),
        (Self::Text, 25, 1009, -1),
        (Self::Json, 114, 199, -1),
        (Self::Float4, 700, 1021, 4),
        (Self::Float8, 701, 1022, 8),
        (Self::Varchar, 1043, 1015, -1),
        (Self::Date, 1082, 1182, 4),
        (Self::Time, 1083, 1183, 8),
        (Self::Timestamp, 1114, 1115, 8),
        (Self::TimestampTz, 1184, 1185, 8),
        (Self::Interval, 1186, 1187, 16),
        (Self::TimeTz, 1266, 1270, 12),
        (Self::Numeric, 1700, 1231, -1),
        (Self::Uuid, 2950, 2951, 16),
    ];

    fn numbers(self) -> (u32, u32, i16) {
        let mut numbers = Self::NUMBERS.iter();
        let numbers = numbers.find(|(scalar, ..)| *scalar == self);
        // Each is among them, as a test says.
        numbers.map_or((0, 0, -1), |(_, one, many, size)| (*one, *many, *size))
    }

    /// The type of the language that is closest to it.
    fn declared(self) -> ValueType {
        let keyword = Keyword::new("");
        match self {
            Self::Bool => ValueType::Bool { keyword },
            Self::Bytes => ValueType::Bytes { max_length: None },
            Self::Int2 => ValueType::Int16 { keyword },
            Self::Int4 => ValueType::Int32 { keyword },
            Self::Int8 => ValueType::Int64 { keyword },
            Self::Float4 => ValueType::Float32 { keyword },
            Self::Float8 => ValueType::Float64 { keyword },
            Self::Numeric => ValueType::Decimal {
                keyword,
                precision: None,
                scale: None,
            },
            Self::Text | Self::Varchar | Self::Uuid => ValueType::String {
                min_length: None,
                max_length: None,
            },
            Self::Json => ValueType::AnyValue,
            Self::Date => ValueType::Date,
            Self::Time => ValueType::LocalTime { keyword },
            Self::TimeTz => ValueType::ZonedTime { keyword },
            Self::Timestamp => ValueType::LocalDateTime { keyword },
            Self::TimestampTz => ValueType::DateTime,
            Self::Interval => ValueType::Duration,
        }
    }

    /// The one whose values are written as those of `declared`.
    #[expect(
        clippy::wildcard_enum_match_arm,
        reason = "what there is no type for is written as JSON"
    )]
    const fn of_type(declared: &ValueType) -> Self {
        match declared {
            ValueType::Bool { .. } => Self::Bool,
            ValueType::Bytes { .. } | ValueType::Binary { .. } | ValueType::Varbinary { .. } => {
                Self::Bytes
            }
            ValueType::Int8 { .. } | ValueType::Int16 { .. } | ValueType::Uint8 { .. } => {
                Self::Int2
            }
            ValueType::Int32 { .. } | ValueType::Uint16 { .. } => Self::Int4,
            ValueType::Int64 { .. } | ValueType::Uint32 { .. } => Self::Int8,
            ValueType::Float16 { .. } | ValueType::Float32 { .. } => Self::Float4,
            ValueType::Float64 { .. } | ValueType::FloatPrecision { .. } => Self::Float8,
            ValueType::IntPrecision { .. }
            | ValueType::UintPrecision { .. }
            | ValueType::Int128 { .. }
            | ValueType::Int256 { .. }
            | ValueType::Uint64 { .. }
            | ValueType::Uint128 { .. }
            | ValueType::Uint256 { .. }
            | ValueType::Decimal { .. } => Self::Numeric,
            ValueType::String { .. } | ValueType::Null => Self::Text,
            ValueType::Char { .. } | ValueType::Varchar { .. } => Self::Varchar,
            ValueType::Date => Self::Date,
            ValueType::Time | ValueType::LocalTime { .. } => Self::Time,
            ValueType::ZonedTime { .. } => Self::TimeTz,
            ValueType::LocalDateTime { .. } | ValueType::Timestamp => Self::Timestamp,
            ValueType::DateTime | ValueType::ZonedDateTime { .. } => Self::TimestampTz,
            ValueType::Duration
            | ValueType::DurationYearToMonth
            | ValueType::DurationDayToSecond => Self::Interval,
            _ => Self::Json,
        }
    }

    /// The one that `value`, which is not NULL, is written as.
    #[expect(
        clippy::wildcard_enum_match_arm,
        reason = "what there is no type for is written as JSON"
    )]
    fn of_value(value: &Value) -> Self {
        match value {
            Value::Bool(_) => Self::Bool,
            Value::Bytes(_) => Self::Bytes,
            Value::Int8(_) | Value::Int16(_) | Value::Uint8(_) => Self::Int2,
            Value::Int32(_) | Value::Uint16(_) => Self::Int4,
            Value::Int64(_) | Value::Uint32(_) => Self::Int8,
            Value::Float32(_) => Self::Float4,
            Value::Float64(_) => Self::Float8,
            Value::Text(_) => Self::Text,
            Value::Date(_) => Self::Date,
            Value::Time(_) | Value::LocalTime(_) => Self::Time,
            Value::ZonedTime(..) => Self::TimeTz,
            Value::LocalDateTime(..) => Self::Timestamp,
            Value::DateTime(..) | Value::ZonedDateTime(..) => Self::TimestampTz,
            Value::Duration(..) => Self::Interval,
            value if value.is_numeric() => Self::Numeric,
            _ => Self::Json,
        }
    }

    /// Whether its values are numbers.
    const fn is_number(self) -> bool {
        matches!(
            self,
            Self::Int2 | Self::Int4 | Self::Int8 | Self::Float4 | Self::Float8 | Self::Numeric
        )
    }

    /// One that has room for the values of both.
    fn with(self, other: Self) -> Self {
        if self == other {
            self
        } else if self.is_number() && other.is_number() {
            let widths = [Self::Int2, Self::Int4, Self::Int8];
            let width = |one| widths.iter().position(|width| *width == one);
            match (width(self), width(other)) {
                (Some(one), Some(two)) if one > two => self,
                (Some(_), Some(_)) => other,
                _ if self == Self::Numeric || other == Self::Numeric => Self::Numeric,
                _ => Self::Float8,
            }
        } else {
            Self::Text
        }
    }
}

impl Kind {
    pub(crate) const TEXT: Self = Self::One(Scalar::Text);

    /// Its number in `PostgreSQL`.
    pub(crate) fn oid(self) -> u32 {
        match self {
            Self::One(scalar) => scalar.numbers().0,
            Self::Many(scalar) => scalar.numbers().1,
        }
    }

    /// The one with the number `oid`, if this knows it.
    pub(crate) fn of_oid(oid: u32) -> Option<Self> {
        Scalar::NUMBERS.iter().find_map(|(scalar, one, many, _)| {
            if *one == oid {
                Some(Self::One(*scalar))
            } else {
                (*many == oid).then_some(Self::Many(*scalar))
            }
        })
    }

    /// How many bytes a value takes in binary; -1 when that differs.
    pub(crate) fn size(self) -> i16 {
        match self {
            Self::One(scalar) => scalar.numbers().2,
            Self::Many(_) => -1,
        }
    }

    /// The one whose values are written as those of `ty`, as far as that is
    /// known.
    pub(crate) fn of_type(ty: &Type) -> Option<Self> {
        match ty {
            Type::NonNull(inner) => Self::of_type(inner),
            Type::Scalar(scalar) => Some(Self::One(Scalar::of_type(scalar))),
            Type::TypedList(entry) => match Self::of_type(entry) {
                Some(Self::One(entry)) if entry != Scalar::Json => Some(Self::Many(entry)),
                _ => Some(Self::One(Scalar::Json)),
            },
            Type::Record(_) | Type::Path(_) | Type::Node(_) | Type::Edge(_) => {
                Some(Self::One(Scalar::Json))
            }
            Type::Union(_) | Type::Unknown | Type::Never => None,
        }
    }

    /// The one that all of `values` can be written as.
    pub(crate) fn of_values<'a>(values: impl Iterator<Item = &'a Value>) -> Self {
        let values = values.filter(|value| **value != Value::Null);
        let kinds = values.map(Scalar::of_value);
        Self::One(kinds.reduce(Scalar::with).unwrap_or(Scalar::Text))
    }

    /// The value that a client wrote as `bytes`, for a parameter that is
    /// used as `wanted`.
    ///
    /// # Errors
    ///
    /// When it is none of the type.
    pub(crate) fn read(
        self,
        format: Format,
        bytes: &[u8],
        wanted: Option<Self>,
    ) -> Result<Value, Refusal> {
        let value = match format {
            Format::Text => str::from_utf8(bytes)
                .ok()
                .and_then(|spelt| text::read(self, spelt)),
            Format::Binary => binary::read(self, bytes),
        };
        let value = value.ok_or_else(|| {
            let said = format!("invalid input for the type {}", self.oid());
            Refusal::new(State::Unreadable, said)
        })?;
        // Many clients write a text for whatever the type is.
        Ok(match wanted {
            Some(Self::One(wanted)) if self != Self::One(wanted) => {
                store(value.clone(), &wanted.declared()).unwrap_or(value)
            }
            _ => value,
        })
    }

    /// Appends `value` as a client reads it.
    ///
    /// # Errors
    ///
    /// When it is of another type, and written in binary.
    pub(crate) fn write(
        self,
        format: Format,
        value: &Value,
        out: &mut Vec<u8>,
    ) -> Result<Filled, Refusal> {
        if *value == Value::Null {
            return Ok(Filled::Null);
        }
        let is_written = match format {
            // A column of no type that is known is told of as text, whatever
            // is in it.
            Format::Binary if self != Self::TEXT => binary::write(self, value, out),
            Format::Text | Format::Binary => {
                out.extend_from_slice(text::write(self, value).as_bytes());
                Some(())
            }
        };
        is_written.map(|()| Filled::Value).ok_or_else(|| {
            let said = format!("a value is not of the type {} of its column", self.oid());
            Refusal::new(State::Mistyped, said)
        })
    }
}

/// `value` as JSON.
fn to_json(value: &Value) -> String {
    json::written(value).to_string()
}

/// The value that `spelt` is as JSON.
fn from_json(spelt: &str) -> Option<Value> {
    serde_json::from_str(spelt)
        .ok()
        .map(|json| json::read(&json))
}

#[cfg(test)]
mod tests;
