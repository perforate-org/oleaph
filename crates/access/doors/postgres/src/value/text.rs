//! Values as the texts that `PostgreSQL` writes for them.

use leaph_gql::ast::ValueType;
use leaph_gql::spelling;
use oleaph_gql::{Value, store};

use super::{from_json, to_json};
use crate::kind::{Kind, Scalar, declared, listed};

/// `value` as `kind` has it.
///
/// One of another type is written as that type would have it: it is what
/// there is, and a client can tell.
pub(super) fn write(kind: Kind, value: &Value) -> String {
    match (kind, value) {
        (Kind::Many(_), value) => array(value),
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
    spelling::write(value).unwrap_or_else(|| to_json(value))
}

/// What `spelt` says as `kind`.
pub(super) fn read(kind: Kind, spelt: &str) -> Option<Value> {
    match kind {
        Kind::One(Scalar::Json) => from_json(spelt),
        Kind::Many(Scalar::Json) => {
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
        Kind::One(scalar) => stored(spelt, &declared(scalar)),
        Kind::Many(scalar) => stored(spelt, &listed(scalar)),
    }
}

/// The value that `spelt` is of `declared`.
fn stored(spelt: &str, declared: &ValueType) -> Option<Value> {
    let said = spelling::read(spelt, declared);
    let said = said.unwrap_or_else(|| Value::Text(spelt.to_owned()));
    store(said, declared).ok()
}
