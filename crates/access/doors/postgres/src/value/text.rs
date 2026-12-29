//! Values as the texts that `PostgreSQL` writes for them.

use leaph_gql::ast::ValueType;
use leaph_gql::spelling;
use leaph_gql_eval::postgres::SessionZone;
use oleaph_gql::{Value, store};

use super::{from_json, to_json};
use crate::kind::{Extent, Kind, Scalar, declared, listed};

/// `value` as `kind` has it.
///
/// One of another type is written as that type would have it: it is what
/// there is, and a client can tell.
pub(super) fn write(kind: Kind, value: &Value) -> String {
    match (kind, value) {
        (Kind::Many(_) | Kind::Labels(_), value) => array(value),
        (Kind::One(Scalar::Int2Vector | Scalar::ObjectVector), Value::List(entries)) => {
            entries.iter().map(scalar).collect::<Vec<_>>().join(" ")
        }
        (Kind::One(Scalar::Json | Scalar::Jsonb), value) => to_json(value),
        (_, value) => scalar(value),
    }
}

/// `value` by itself, as its own type has it. A list that is of no type of an array is a
/// document.
fn scalar(value: &Value) -> String {
    if matches!(value, Value::List(_)) {
        return to_json(value);
    }
    array(value)
}

/// `value`, whose list is an array.
fn array(value: &Value) -> String {
    spelling::write_on_clock(value).unwrap_or_else(|| to_json(value))
}

/// What `spelt` says as `kind`, by clocks that are set to `zone`.
pub(super) fn read(kind: Kind, spelt: &str, zone: Option<&SessionZone>) -> Option<Value> {
    match kind.plain() {
        (Scalar::Json, Extent::One) => from_json(spelt),
        (Scalar::Json, Extent::Many) => {
            let texts = spelling::read(spelt, &listed(Scalar::Text))?;
            let Value::List(texts) = texts else {
                return None;
            };
            let entries = texts.into_iter().map(|entry| {
                if let Value::Text(entry) = &entry {
                    from_json(entry)
                } else {
                    Some(entry)
                }
            });
            entries.collect::<Option<_>>().map(Value::List)
        }
        (scalar, Extent::One) => stored(spelt, &declared(scalar), zone),
        (scalar, Extent::Many) => stored(spelt, &listed(scalar), zone),
    }
}

/// The value that `spelt` is of `declared`, by clocks that are set to `zone`.
fn stored(spelt: &str, declared: &ValueType, zone: Option<&SessionZone>) -> Option<Value> {
    if let (ValueType::Duration, Some(zone)) = (declared, zone) {
        return zone.cast(Value::Text(spelt.to_owned()), declared).ok();
    }
    let said = spelling::read(spelt, declared);
    let said = said.unwrap_or_else(|| Value::Text(spelt.to_owned()));
    kept(said.clone(), &spelling::as_deep(declared, &said), zone)
}

/// `value` as one of `declared`, by clocks that are set to `zone`.
pub(super) fn kept(
    value: Value,
    declared: &ValueType,
    zone: Option<&SessionZone>,
) -> Option<Value> {
    let one = if let ValueType::List { element_type, .. } = declared {
        element_type
    } else {
        declared
    };
    match zone.filter(|_| matches!(one, ValueType::ZonedDateTime { .. })) {
        Some(zone) => zone.cast(value, declared).ok(),
        None => store(value, declared).ok(),
    }
}
