//! Values as the clients of `PostgreSQL` write and read them: each type as
//! [`text`] or in [`binary`].

mod array;
mod binary;
mod numeric;
mod text;

use leaph_gql::ast::ValueType;
use leaph_gql::type_check::types::{Type, exact_scale};
use leaph_gql_eval::postgres::SessionZone;
use oleaph_gql::{Column, Value, json};

use self::array::Array;
use crate::frame::Format;
use crate::kind::{Extent, Kind, Scalar, declared};
use crate::refusal::{Refusal, State};

/// Whether a value of a row was written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Filled {
    Value,
    Null,
}

/// The value that a client whose clocks are set to `zone` wrote as `bytes`, for
/// a parameter that is used as `wanted`.
///
/// # Errors
///
/// When it is none of the type.
pub(crate) fn read(
    (kind, wanted): (Kind, Option<Kind>),
    format: Format,
    bytes: &[u8],
    zone: Option<&SessionZone>,
) -> Result<Value, Refusal> {
    let value = match format {
        Format::Text => str::from_utf8(bytes)
            .ok()
            .and_then(|spelt| text::read(kind, spelt, zone)),
        Format::Binary => binary::read(kind, bytes),
    };
    let value = value.ok_or_else(|| unreadable(kind, format, bytes))?;
    // A list or a record, which is told of as JSON.
    if wanted == Some(Kind::One(Scalar::Json)) && matches!(value, Value::Json(_)) {
        return Ok(json::read(&json::written(&value)));
    }
    // Many clients write a text for whatever the type is.
    Ok(match wanted.filter(|wanted| *wanted != kind) {
        Some(Kind::One(wanted)) => {
            text::kept(value.clone(), &declared(wanted), zone).unwrap_or(value)
        }
        _ => value,
    })
}

/// Why `bytes` in `format` are no value of the type `kind`.
fn unreadable(kind: Kind, format: Format, bytes: &[u8]) -> Refusal {
    let said = match format {
        Format::Text => {
            let spelt = String::from_utf8_lossy(bytes);
            format!("invalid input syntax for type {kind}: \"{spelt}\"")
        }
        Format::Binary => format!("incorrect binary data format of type {kind}"),
    };
    let (scalar, _) = kind.plain();
    let is_time = matches!(
        scalar,
        Scalar::Date
            | Scalar::Time
            | Scalar::TimeTz
            | Scalar::Timestamp
            | Scalar::TimestampTz
            | Scalar::Interval
    );
    let state = if is_time {
        State::UnreadableTime
    } else {
        State::Unreadable
    };
    Refusal::new(state, said)
}

/// Appends `value` as a client reads it, a decimal with `scale` digits after
/// the point at least, and an interval as one whose session goes by `zone` has
/// it written.
///
/// # Errors
///
/// When the type has no room for it, when it is an array of uneven ones, or
/// when it is of another type and written in binary.
pub(crate) fn write(
    kind: Kind,
    format: Format,
    (value, scale): (&Value, u8),
    zone: Option<&SessionZone>,
    out: &mut Vec<u8>,
) -> Result<Filled, Refusal> {
    if *value == Value::Null {
        return Ok(Filled::Null);
    }
    if let (Extent::Many, Value::List(parts)) = (kind.plain().1, value) {
        let array = Array::of(parts)?;
        for entry in array.entries() {
            fits(kind, entry)?;
        }
        if format == Format::Text && array.lengths().is_empty() {
            out.extend_from_slice(b"{}");
            return Ok(Filled::Value);
        }
    } else {
        fits(kind, value)?;
    }
    let is_written = match (format, decimal(kind, (value, scale))) {
        (Format::Binary, Some(shown)) => numeric::write(&shown, out),
        // A column of no type that is known is told of as text, whatever
        // is in it.
        (Format::Binary, None) if kind != Kind::TEXT => binary::write(kind, value, out),
        (Format::Text | Format::Binary, shown) => {
            let styled = zone.filter(|_| kind.plain().0 == Scalar::Interval);
            let styled = styled.and_then(|session| session.written(value.clone()).ok());
            let value = styled.as_ref().unwrap_or(value);
            let shown = shown.unwrap_or_else(|| text::write(kind, value));
            out.extend_from_slice(shown.as_bytes());
            Some(())
        }
    };
    is_written.map(|()| Filled::Value).ok_or_else(|| {
        let said = format!("a value is not of the type {} of its column", kind.oid());
        Refusal::new(State::Mistyped, said)
    })
}

/// The type of what is declared as `declared`.
fn of(declared: &ValueType) -> Type {
    if let ValueType::List { element_type, .. } = declared {
        return Type::TypedList(Box::new(of(element_type)));
    }
    Type::Scalar(declared.clone())
}

/// `value` in words, as `column` has it, if it is of one.
pub(crate) fn told(column: Option<&Column>, value: &Value) -> String {
    let declared = column.map(Column::kind);
    let kind = declared.and_then(|kind| Kind::of_type(&of(kind)));
    let kind = kind.unwrap_or_else(|| Kind::of_values([value].into_iter()));
    let scale = declared.and_then(exact_scale);
    let scale = scale.and_then(|scale| u8::try_from(scale).ok());
    decimal(kind, (value, scale.unwrap_or(0))).unwrap_or_else(|| text::write(kind, value))
}

/// That `kind` has room for `value`, if that is an integer: GQL computes with
/// as many bits as it takes, and SQL with those of the type.
fn fits(kind: Kind, value: &Value) -> Result<(), Refusal> {
    let (scalar, _) = kind.plain();
    let Some(number) = value.as_i128() else {
        return Ok(());
    };
    let (is_within, name) = if scalar == Scalar::Int2 {
        (i16::try_from(number).is_ok(), "smallint")
    } else if scalar == Scalar::Int4 {
        (i32::try_from(number).is_ok(), "integer")
    } else {
        let is_within = scalar != Scalar::Int8 || i64::try_from(number).is_ok();
        (is_within, "bigint")
    };
    if is_within {
        return Ok(());
    }
    Err(Refusal::new(
        State::OutOfRange,
        format!("{name} out of range"),
    ))
}

/// `value` with `scale` digits after the point at least, if it is a decimal
/// in a column of those.
fn decimal(kind: Kind, (value, scale): (&Value, u8)) -> Option<String> {
    let Value::Decimal(number) = value else {
        return None;
    };
    let is_so = kind == Kind::One(Scalar::Numeric);
    is_so.then(|| number.shown(scale.into()).to_string())
}

/// `value` as JSON.
fn to_json(value: &Value) -> String {
    if let Value::Json(whole) = value {
        return whole.to_string();
    }
    json::written(value).to_string()
}

/// The document that `spelt` is.
fn from_json(spelt: &str) -> Option<Value> {
    spelt.parse().ok().map(Value::Json)
}

#[cfg(test)]
mod tests;
