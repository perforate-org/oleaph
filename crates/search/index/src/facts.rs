//! What a document states of itself that a search can be narrowed by: the
//! numbers, booleans and short strings of its named fields.
//!
//! Each fact is one string of bytes, a *term*, that sorts by field, then by
//! kind and value as GQL compares values:
//!
//! ```text
//! term = field's length u16, big-endian | field | value
//! ```
//!
//! A field inside another is named by its path, `size.width`; each entry of an
//! array is a value of the array's field.

use std::collections::BTreeSet;
use std::ops::Range;

use leaph_gql::ast::CmpOp;
use leaph_gql::{
    Value, index_key_bytes_to_number, index_key_bytes_to_value, range_bounds,
    value_to_index_key_bytes,
};
use serde_json::{Number, Value as Json};

/// The longest string that is a value to compare, in bytes. A longer one is a
/// text to search: its field is there, and compares with nothing.
pub const MAX_FACT_BYTES: usize = 256;

/// The value of a string too long to compare: past every kind's.
const TEXT: [u8; 1] = [0xFF];

/// The facts of one document, each a length u16, little-endian, and a term.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Facts(Vec<u8>);

impl Facts {
    /// The facts in the fields of `json`; none unless it is an object.
    pub(crate) fn of(json: &Json) -> Self {
        let Json::Object(fields) = json else {
            return Self::default();
        };
        let mut terms = BTreeSet::new();
        let mut stack: Vec<(String, &Json)> = fields
            .iter()
            .map(|(name, value)| (name.clone(), value))
            .collect();
        while let Some((field, value)) = stack.pop() {
            match value {
                Json::Object(inner) => stack.extend(
                    inner
                        .iter()
                        .map(|(name, inner)| (format!("{field}.{name}"), inner)),
                ),
                Json::Array(entries) => {
                    stack.extend(entries.iter().map(|entry| (field.clone(), entry)));
                }
                Json::Null | Json::Bool(_) | Json::Number(_) | Json::String(_) => {
                    let value = key_of(value);
                    terms.extend(
                        value.and_then(|value| Some([Field::new(&field)?.0, value].concat())),
                    );
                }
            }
        }
        Self::of_terms(&terms)
    }

    /// Those that each of `stated` is, a value under the name of its field.
    pub(crate) fn stated<'a>(stated: impl Iterator<Item = &'a (String, Value)>) -> Self {
        let term = |(field, value): &(String, Value)| {
            let is_long = matches!(value, Value::Text(text) if text.len() > MAX_FACT_BYTES);
            let key = if is_long {
                TEXT.to_vec()
            } else {
                value_to_index_key_bytes(value).ok()??
            };
            Some([Field::new(field)?.0, key].concat())
        };
        Self::of_terms(&stated.filter_map(term).collect())
    }

    /// Those of `terms`.
    fn of_terms(terms: &BTreeSet<Vec<u8>>) -> Self {
        let mut facts = Vec::new();
        for term in terms {
            if let Ok(len) = u16::try_from(term.len()) {
                facts.extend_from_slice(&len.to_le_bytes());
                facts.extend_from_slice(term);
            }
        }
        Self(facts)
    }

    pub(crate) const fn from_bytes(bytes: Vec<u8>) -> Self {
        Self(bytes)
    }

    pub(crate) fn as_bytes(&self) -> &[u8] {
        &self.0
    }

    /// Their terms, in order.
    pub(crate) fn terms(&self) -> impl Iterator<Item = &[u8]> {
        let mut rest = self.0.as_slice();
        std::iter::from_fn(move || {
            let (len, after) = rest.split_first_chunk::<2>()?;
            let (term, after) = after.split_at_checked(u16::from_le_bytes(*len).into())?;
            rest = after;
            Some(term)
        })
    }
}

/// The value of a term for a JSON scalar; `None` for a null.
fn key_of(json: &Json) -> Option<Vec<u8>> {
    if matches!(json, Json::String(text) if text.len() > MAX_FACT_BYTES) {
        return Some(TEXT.to_vec());
    }
    value_to_index_key_bytes(&value_of(json)?).ok()?
}

/// The value of a JSON scalar; `None` for a null, an array or an object.
pub(crate) fn value_of(json: &Json) -> Option<Value> {
    match json {
        Json::Bool(is) => Some(Value::Bool(*is)),
        Json::Number(number) => number
            .as_i64()
            .map(Value::Int64)
            .or_else(|| number.as_u64().map(Value::Uint64))
            .or_else(|| number.as_f64().map(Value::Float64)),
        Json::String(text) => Some(Value::Text(text.clone())),
        Json::Null | Json::Array(_) | Json::Object(_) => None,
    }
}

/// The JSON scalar whose value is `value`; `None` where there is none.
#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "a fact has no value of another kind"
)]
fn json_of(value: Value) -> Option<Json> {
    match value {
        Value::Bool(is) => Some(is.into()),
        Value::Int64(number) => Some(number.into()),
        Value::Uint64(number) => Some(number.into()),
        Value::Float64(number) => Number::from_f64(number).map(Json::Number),
        Value::Text(text) => Some(text.into()),
        _ => None,
    }
}

/// Which way terms are gone through.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Way {
    /// The least first.
    Up,
    /// The greatest first.
    Down,
}

/// Terms that lie side by side.
pub(crate) type TermSpan = Range<Vec<u8>>;

/// What the terms of a field begin with.
#[derive(Debug, Clone)]
pub(crate) struct Field(Vec<u8>);

impl Field {
    /// The field `name`; `None` when no document has one of so long a name.
    pub(crate) fn new(name: &str) -> Option<Self> {
        let len = u16::try_from(name.len()).ok()?;
        Some(Self([&len.to_be_bytes(), name.as_bytes()].concat()))
    }

    fn span(&self, (low, high): (Vec<u8>, Vec<u8>)) -> TermSpan {
        let term = |value: Vec<u8>| [self.0.as_slice(), &value].concat();
        term(low)..term(high)
    }

    /// The terms of all its values.
    pub(crate) fn all(&self) -> TermSpan {
        self.span((Vec::new(), after(TEXT.to_vec())))
    }

    /// The terms of its values that are not texts too long to compare.
    pub(crate) fn compared(&self) -> TermSpan {
        self.span((Vec::new(), TEXT.to_vec()))
    }

    /// The value whose term is `term`; `None` where that is not one of its
    /// values, or is a text too long to compare.
    pub(crate) fn read(&self, term: &[u8]) -> Option<Json> {
        let value = term.strip_prefix(self.0.as_slice())?;
        let value = index_key_bytes_to_number(value).or_else(|| index_key_bytes_to_value(value));
        json_of(value?)
    }

    /// The terms of the values equal to `value`; none for a null, `None` when
    /// it is of a kind that has no order.
    pub(crate) fn equal(&self, value: &Value) -> Option<TermSpan> {
        let value = value_to_index_key_bytes(value).ok()?;
        Some(self.span(value.map_or_else(Default::default, |value| (value.clone(), after(value)))))
    }

    /// The terms of the values less or greater than `value`, as `op` has it.
    pub(crate) fn ordered(&self, op: CmpOp, value: &Value) -> Option<TermSpan> {
        if matches!(value, Value::Null) {
            return Some(self.span(Default::default()));
        }
        Some(self.span(range_bounds(value, op).ok()?))
    }

    /// The terms of the texts that begin with `prefix`.
    pub(crate) fn beginning(&self, prefix: &str) -> Option<TermSpan> {
        let prefix = Value::Text(prefix.to_owned());
        Some(self.span(leaph_gql::text_prefix_range_bounds(&prefix).ok()?))
    }

    /// The terms of the values that compare with `value`: those of its kind.
    pub(crate) fn comparable(&self, value: &Value) -> Option<TermSpan> {
        if let Value::Bool(_) = value {
            let [no, yes] = [false, true].map(|is| self.equal(&Value::Bool(is)));
            return Some(no?.start..yes?.end);
        }
        let below = self.ordered(CmpOp::Lt, value)?;
        let above = self.ordered(CmpOp::Ge, value)?;
        Some(below.start..above.end)
    }
}

/// The first string of bytes past `value`.
fn after(mut value: Vec<u8>) -> Vec<u8> {
    value.push(0);
    value
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{Facts, Field, MAX_FACT_BYTES, Value};

    #[test]
    fn numbers_booleans_and_short_strings_are_facts() {
        let long = "x".repeat(MAX_FACT_BYTES + 1);
        let json = json!({
            "price": 12, "on": true, "none": null, "tags": ["b", "a", "b"],
            "size": {"width": 1.5}, "body": long, "name": "y".repeat(MAX_FACT_BYTES),
        });
        let facts = Facts::of(&json);
        let terms: Vec<&[u8]> = facts.terms().collect();
        assert!(terms.is_sorted(), "{terms:?}");
        let has = |field: &str, value: Value| {
            let span = Field::new(field).unwrap().equal(&value).unwrap();
            terms
                .iter()
                .filter(|term| span.contains(&term.to_vec()))
                .count()
        };
        let text = |text: &str| Value::Text(text.to_owned());
        assert_eq!(
            has("price", Value::Float64(12.0)),
            1,
            "one number, however written"
        );
        assert_eq!(has("on", Value::Bool(true)), 1);
        assert_eq!(
            (has("tags", text("a")), has("tags", text("b"))),
            (1, 1),
            "each once"
        );
        assert_eq!(has("size.width", Value::Float64(1.5)), 1);
        assert_eq!(has("name", text(&"y".repeat(MAX_FACT_BYTES))), 1);
        assert_eq!(has("body", text(&long)), 0, "too long to compare");
        let body = Field::new("body").unwrap().all();
        assert_eq!(
            terms
                .iter()
                .filter(|term| body.contains(&term.to_vec()))
                .count(),
            1,
            "there"
        );
        assert_eq!(terms.len(), 7, "a null is nothing");
    }

    #[test]
    fn a_value_is_read_back_from_its_term() {
        let field = Field::new("a").unwrap();
        for value in [
            json!(true),
            json!(-7),
            json!(u64::MAX),
            json!(1.5),
            json!("b"),
        ] {
            let facts = Facts::of(&json!({ "a": value }));
            let read: Vec<_> = facts.terms().map(|term| field.read(term)).collect();
            assert_eq!(read, [Some(value)]);
        }
    }

    #[test]
    fn a_value_with_no_fields_states_nothing() {
        for json in [json!("text"), json!([{"a": 1}]), json!(3)] {
            assert_eq!(Facts::of(&json), Facts::default());
        }
    }
}
