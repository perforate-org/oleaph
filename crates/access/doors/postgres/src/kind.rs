//! The types that `PostgreSQL`'s clients know values by.
//!
//! A client is told a type of each parameter and of each column, by its
//! number in `PostgreSQL`, and writes and reads values as that type has them.

use std::fmt;

use leaph_gql::ast::{Keyword, ValueType};
use leaph_gql::type_check::Type;
use leaph_sql::Column;
use leaph_sql::catalog::ColumnType;
use oleaph_gql::Value;
pub(crate) use oleaph_system::Scalar;
use oleaph_system::{Labelled, modifier};

/// A type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    One(Scalar),
    /// An array of them.
    Many(Scalar),
    /// A label of an enumerated type, which is a text.
    Label(Labelled),
    /// An array of them.
    Labels(Labelled),
}

/// How many values one of a type is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Extent {
    One,
    Many,
}

/// As it is written in SQL.
impl fmt::Display for Kind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.plain() {
            (scalar, Extent::One) => f.write_str(scalar.names().1),
            (scalar, Extent::Many) => write!(f, "{}[]", scalar.names().1),
        }
    }
}

/// The type of the language that is closest to that of the parameter `kind`, unless a value
/// that is said to be of it may be meant as another, or is told of by what it is called.
pub(crate) fn meant(kind: Kind) -> Option<ValueType> {
    let is_plain = |scalar: Scalar| {
        !matches!(
            scalar,
            Scalar::Json
                | Scalar::Object
                | Scalar::Class
                | Scalar::Function
                | Scalar::Namespace
                | Scalar::Type
                | Scalar::Int2Vector
                | Scalar::ObjectVector
        )
    };
    match kind {
        Kind::One(scalar) => is_plain(scalar).then(|| declared(scalar)),
        Kind::Many(scalar) => is_plain(scalar).then(|| listed(scalar)),
        // Which labels there are is told where it is used.
        Kind::Label(_) | Kind::Labels(_) => None,
    }
}

/// The type of the language that is closest to `scalar`.
pub(crate) fn declared(scalar: Scalar) -> ValueType {
    let keyword = Keyword::new("");
    match scalar {
        Scalar::Bool => ValueType::Bool { keyword },
        Scalar::Bytes => ValueType::Bytes { max_length: None },
        Scalar::Int2 => ValueType::Int16 { keyword },
        Scalar::Int4 => ValueType::Int32 { keyword },
        Scalar::Int8 => ValueType::Int64 { keyword },
        Scalar::Object | Scalar::Class | Scalar::Function | Scalar::Namespace | Scalar::Type => {
            ValueType::Uint32 { keyword }
        }
        Scalar::Float4 => ValueType::Float32 { keyword },
        Scalar::Float8 => ValueType::Float64 { keyword },
        Scalar::Numeric => ValueType::Decimal {
            keyword,
            precision: None,
            scale: None,
        },
        Scalar::Uuid => ValueType::Uuid,
        Scalar::Inet => ValueType::Inet,
        Scalar::Cidr => ValueType::Cidr,
        Scalar::TsVector => ValueType::TsVector,
        Scalar::TsQuery => ValueType::TsQuery,
        Scalar::Vector => ValueType::Vector { dimensions: None },
        Scalar::Text | Scalar::Varchar | Scalar::Char | Scalar::Letter | Scalar::Name => {
            ValueType::String {
                min_length: None,
                max_length: None,
            }
        }
        Scalar::Json => ValueType::AnyValue,
        Scalar::Jsonb => ValueType::Json,
        Scalar::Date => ValueType::Date,
        Scalar::Time => ValueType::LocalTime {
            keyword,
            precision: None,
        },
        Scalar::TimeTz => ValueType::ZonedTime {
            keyword,
            precision: None,
        },
        Scalar::Timestamp => ValueType::LocalDateTime {
            keyword,
            precision: None,
        },
        Scalar::TimestampTz => ValueType::ZonedDateTime {
            keyword,
            precision: None,
        },
        Scalar::Interval => ValueType::Duration,
        Scalar::Int2Vector => listed(Scalar::Int2),
        Scalar::ObjectVector => listed(Scalar::Object),
    }
}

/// How long or precise the values of `ty` are, as `PostgreSQL` has it, those
/// in an array too; -1 where that is not said.
pub(crate) fn precision(ty: &Type) -> i32 {
    match ty {
        Type::NonNull(inner) | Type::TypedList(inner) => precision(inner),
        Type::Scalar(scalar) => modifier(scalar),
        Type::Record(_)
        | Type::Path(_)
        | Type::Node(_)
        | Type::Edge(_)
        | Type::Union(_)
        | Type::Unknown
        | Type::Never => -1,
    }
}

/// The type of the arrays of `entry`.
pub(crate) fn listed(entry: Scalar) -> ValueType {
    ValueType::List {
        keyword: Keyword::new("LIST"),
        element_type: Box::new(declared(entry)),
        max_length: None,
    }
}

/// The one that `value`, which is not NULL, is written as.
#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "what there is no type for is written as JSON"
)]
fn written(value: &Value) -> Scalar {
    match value {
        Value::Bool(_) => Scalar::Bool,
        Value::Bytes(_) => Scalar::Bytes,
        Value::Int8(_) | Value::Int16(_) | Value::Uint8(_) => Scalar::Int2,
        Value::Int32(_) | Value::Uint16(_) => Scalar::Int4,
        Value::Int64(_) => Scalar::Int8,
        Value::Uint32(_) => Scalar::Object,
        Value::Float32(_) => Scalar::Float4,
        Value::Float64(_) => Scalar::Float8,
        Value::Text(_) => Scalar::Text,
        Value::Uuid(_) => Scalar::Uuid,
        Value::Inet(_) => Scalar::Inet,
        Value::Cidr(_) => Scalar::Cidr,
        Value::TsVector(_) => Scalar::TsVector,
        Value::TsQuery(_) => Scalar::TsQuery,
        Value::Vector(_) => Scalar::Vector,
        Value::Json(_) => Scalar::Jsonb,
        Value::Date(_) => Scalar::Date,
        Value::Time(_) | Value::LocalTime(_) => Scalar::Time,
        Value::ZonedTime(..) => Scalar::TimeTz,
        Value::LocalDateTime(..) => Scalar::Timestamp,
        Value::DateTime(..) | Value::ZonedDateTime(..) => Scalar::TimestampTz,
        Value::Duration(..) => Scalar::Interval,
        value if value.is_numeric() => Scalar::Numeric,
        _ => Scalar::Json,
    }
}

/// Whether the values of `scalar` are numbers.
const fn is_number(scalar: Scalar) -> bool {
    matches!(
        scalar,
        Scalar::Int2
            | Scalar::Int4
            | Scalar::Int8
            | Scalar::Object
            | Scalar::Float4
            | Scalar::Float8
            | Scalar::Numeric
    )
}

/// One that has room for the values of both.
fn wider(one: Scalar, other: Scalar) -> Scalar {
    if one == other {
        one
    } else if is_number(one) && is_number(other) {
        let both = [one, other];
        let whole = [Scalar::Int8, Scalar::Int4, Scalar::Int2, Scalar::Object];
        if both.contains(&Scalar::Numeric) {
            Scalar::Numeric
        } else if !both.iter().all(|each| whole.contains(each)) {
            Scalar::Float8
        } else if both.contains(&Scalar::Object) {
            // It has a number that no shorter integer has room for.
            Scalar::Int8
        } else {
            let widest = whole.into_iter().find(|scalar| both.contains(scalar));
            widest.unwrap_or(one)
        }
    } else {
        Scalar::Text
    }
}

impl Kind {
    pub(crate) const TEXT: Self = Self::One(Scalar::Text);

    /// Its number in `PostgreSQL`.
    pub(crate) fn oid(self) -> u32 {
        match self {
            Self::One(scalar) => scalar.numbers().0,
            Self::Many(scalar) => scalar.numbers().1,
            Self::Label(of) => of.one(),
            Self::Labels(of) => of.many(),
        }
    }

    /// What its values, or those in its arrays, are written as.
    pub(crate) const fn plain(self) -> (Scalar, Extent) {
        match self {
            Self::One(scalar) => (scalar, Extent::One),
            Self::Many(scalar) => (scalar, Extent::Many),
            Self::Label(_) => (Scalar::Text, Extent::One),
            Self::Labels(_) => (Scalar::Text, Extent::Many),
        }
    }

    /// It, where its values are the labels of `of`, or arrays of them.
    pub(crate) const fn labelled(self, of: Labelled) -> Self {
        match self.plain().1 {
            Extent::One => Self::Label(of),
            Extent::Many => Self::Labels(of),
        }
    }

    /// The one with the number `oid`, if this knows it.
    pub(crate) fn of_oid(oid: u32) -> Option<Self> {
        let known = Scalar::all().find_map(|scalar| {
            let (one, many) = scalar.numbers();
            if one == oid {
                Some(Self::One(scalar))
            } else {
                (many == oid).then_some(Self::Many(scalar))
            }
        });
        known.or_else(|| {
            let of = Labelled::having(oid)?;
            Some(if of.one() == oid {
                Self::Label(of)
            } else {
                Self::Labels(of)
            })
        })
    }

    /// How many bytes a value takes in binary; -1 when that differs.
    pub(crate) fn size(self) -> i16 {
        match self {
            Self::One(scalar) => scalar.size(),
            Self::Label(_) => 4,
            Self::Many(_) | Self::Labels(_) => -1,
        }
    }

    /// The one whose values are written as those of `ty`, as far as that is
    /// known.
    pub(crate) fn of_type(ty: &Type) -> Option<Self> {
        match ty {
            Type::NonNull(inner) => Self::of_type(inner),
            Type::Scalar(scalar) => Some(Self::One(Scalar::of_type(scalar))),
            // An array of any number of dimensions is of one type.
            Type::TypedList(entry) => match Self::of_type(entry) {
                Some(entry) if entry.plain().0 != Scalar::Json => Some(Self::Many(entry.plain().0)),
                _ => Some(Self::One(Scalar::Json)),
            },
            Type::Record(_) | Type::Path(_) | Type::Node(_) | Type::Edge(_) => {
                Some(Self::One(Scalar::Json))
            }
            Type::Union(_) | Type::Unknown | Type::Never => None,
        }
    }

    /// The one whose values are written as those of `column`, as far as that is
    /// known.
    pub(crate) fn of_column(column: &Column) -> Option<Self> {
        match column.system {
            Some(ColumnType::Name) => Some(Self::One(Scalar::Name)),
            Some(ColumnType::Names) => Some(Self::Many(Scalar::Name)),
            Some(ColumnType::Letter) => Some(Self::One(Scalar::Letter)),
            Some(ColumnType::Int2Vector) => Some(Self::One(Scalar::Int2Vector)),
            Some(ColumnType::ObjectVector) => Some(Self::One(Scalar::ObjectVector)),
            _ => Self::of_type(&column.value_type),
        }
    }

    /// The one that all of `values` can be written as.
    pub(crate) fn of_values<'a>(values: impl Iterator<Item = &'a Value>) -> Self {
        let values = values.filter(|value| **value != Value::Null);
        let kinds = values.map(written);
        Self::One(kinds.reduce(wider).unwrap_or(Scalar::Text))
    }
}

#[cfg(test)]
mod tests;
