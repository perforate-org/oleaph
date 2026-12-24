//! Values as the clients of `PostgreSQL` write and read them: each type as
//! [`text`] or in [`binary`].

mod binary;
mod numeric;
mod text;

use oleaph_gql::{Value, json, store};

use crate::frame::Format;
use crate::kind::Kind;
use crate::refusal::{Refusal, State};

/// Whether a value of a row was written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Filled {
    Value,
    Null,
}

/// The value that a client wrote as `bytes`, for a parameter that is
/// used as `wanted`.
///
/// # Errors
///
/// When it is none of the type.
pub(crate) fn read(
    kind: Kind,
    format: Format,
    bytes: &[u8],
    wanted: Option<Kind>,
) -> Result<Value, Refusal> {
    let value = match format {
        Format::Text => str::from_utf8(bytes)
            .ok()
            .and_then(|spelt| text::read(kind, spelt)),
        Format::Binary => binary::read(kind, bytes),
    };
    let value = value.ok_or_else(|| {
        let said = format!("invalid input for the type {}", kind.oid());
        Refusal::new(State::Unreadable, said)
    })?;
    // Many clients write a text for whatever the type is.
    Ok(match wanted {
        Some(Kind::One(wanted)) if kind != Kind::One(wanted) => {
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
    kind: Kind,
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
        Format::Binary if kind != Kind::TEXT => binary::write(kind, value, out),
        Format::Text | Format::Binary => {
            out.extend_from_slice(text::write(kind, value).as_bytes());
            Some(())
        }
    };
    is_written.map(|()| Filled::Value).ok_or_else(|| {
        let said = format!("a value is not of the type {} of its column", kind.oid());
        Refusal::new(State::Mistyped, said)
    })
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
