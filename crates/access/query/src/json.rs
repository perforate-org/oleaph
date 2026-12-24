//! Queries and their answers as JSON.
//!
//! Integers of up to 64 bits and floats are numbers, lists are arrays and
//! records objects. What JSON has no form for is a string: wider integers,
//! decimals, floats that are not finite, bytes (`0x` and their hexadecimal
//! digits), dates and times.

use std::collections::BTreeMap;

use leaph_gql::Value;
use serde::Deserialize;
use serde_json::Value as Json;

use crate::Answer;

/// A query as a client writes it: `{"query": "…", "parameters": {…}}`, the
/// parameters by their names without the `$`, or left out.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    query: String,
    #[serde(default)]
    parameters: BTreeMap<String, Json>,
}

impl Request {
    /// The request that `bytes` hold, if they do.
    #[must_use]
    pub fn read(bytes: &[u8]) -> Option<Self> {
        serde_json::from_slice(bytes).ok()
    }

    /// The query.
    #[must_use]
    pub fn query(&self) -> &str {
        &self.query
    }

    /// The values of its parameters.
    #[must_use]
    pub fn parameters(&self) -> BTreeMap<String, Value> {
        let parameters = self.parameters.iter();
        parameters
            .map(|(name, value)| (name.clone(), read(value)))
            .collect()
    }
}

/// The value that `json` stands for.
fn read(json: &Json) -> Value {
    match json {
        Json::Null => Value::Null,
        Json::Bool(is) => Value::Bool(*is),
        Json::Number(number) => number
            .as_i64()
            .map(Value::Int64)
            .or_else(|| number.as_u64().map(Value::Uint64))
            .or_else(|| number.as_f64().map(Value::Float64))
            .unwrap_or(Value::Null),
        Json::String(text) => Value::Text(text.clone()),
        Json::Array(entries) => Value::List(entries.iter().map(read).collect()),
        Json::Object(fields) => {
            let fields = fields.iter();
            Value::Record(
                fields
                    .map(|(name, value)| (name.clone(), read(value)))
                    .collect(),
            )
        }
    }
}

/// `answer` as `{"columns": […], "rows": [[…], …]}`.
#[must_use]
pub fn answer(answer: &Answer) -> Json {
    let rows = answer.rows().iter();
    let rows: Vec<Vec<_>> = rows.map(|row| row.iter().map(written).collect()).collect();
    serde_json::json!({ "columns": answer.columns(), "rows": rows })
}

/// `value` as JSON.
#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "what JSON has no form for is written as its text"
)]
fn written(value: &Value) -> Json {
    match value {
        Value::Null => Json::Null,
        Value::Bool(is) => Json::Bool(*is),
        Value::Int8(number) => (*number).into(),
        Value::Int16(number) => (*number).into(),
        Value::Int32(number) => (*number).into(),
        Value::Int64(number) => (*number).into(),
        Value::Uint8(number) => (*number).into(),
        Value::Uint16(number) => (*number).into(),
        Value::Uint32(number) => (*number).into(),
        Value::Uint64(number) => (*number).into(),
        Value::Float32(number) if number.is_finite() => (*number).into(),
        Value::Float64(number) if number.is_finite() => (*number).into(),
        Value::List(entries) => entries.iter().map(written).collect(),
        Value::Record(fields) => {
            let fields = fields.iter();
            fields
                .map(|(name, field)| (name.clone(), written(field)))
                .collect()
        }
        other => Json::String(other.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{Request, answer};
    use crate::{Answer, Value};

    #[test]
    fn a_request_holds_a_query_and_its_parameters() {
        let body = json!({
            "query": "RETURN $a",
            "parameters": {
                "a": 1, "b": u64::MAX, "c": 0.5, "d": "x", "e": [true, null], "f": { "g": -1 },
            },
        });
        let request = Request::read(body.to_string().as_bytes()).unwrap();
        assert_eq!(request.query(), "RETURN $a");
        let parameters: Vec<_> = request.parameters().into_values().collect();
        assert_eq!(
            parameters,
            [
                Value::Int64(1),
                Value::Uint64(u64::MAX),
                Value::Float64(0.5),
                Value::Text("x".to_owned()),
                Value::List(vec![Value::Bool(true), Value::Null]),
                Value::Record(vec![("g".to_owned(), Value::Int64(-1))]),
            ]
        );
        let bare = Request::read(br#"{"query": "RETURN 1"}"#).unwrap();
        assert!(bare.parameters().is_empty(), "they may be left out");
    }

    #[test]
    fn what_is_no_request_is_not_read() {
        for body in [
            "",
            "RETURN 1",
            r#"{"parameters": {}}"#,
            r#"{"query": 1}"#,
            r#"{"query": "RETURN 1", "limit": 3}"#,
        ] {
            assert_eq!(Request::read(body.as_bytes()), None, "{body}");
        }
    }

    #[test]
    fn an_answer_is_written_as_columns_and_rows() {
        let row = vec![
            Value::Null,
            Value::Bool(true),
            Value::Int8(-8),
            Value::Int16(-16),
            Value::Int32(-32),
            Value::Int64(i64::MIN),
            Value::Uint8(8),
            Value::Uint16(16),
            Value::Uint32(32),
            Value::Uint64(u64::MAX),
            Value::Float32(0.25),
            Value::Float64(0.5),
            Value::Float32(f32::NAN),
            Value::Float64(f64::INFINITY),
            Value::Int128(1 << 100),
            Value::Bytes(vec![1, 255]),
            Value::List(vec![Value::Int64(1)]),
            Value::Record(vec![("a".to_owned(), Value::Text("b".to_owned()))]),
        ];
        let columns = (0..row.len())
            .map(|at| format!("c{at}"))
            .collect::<Vec<_>>();
        let written = answer(&Answer::new(columns.clone(), vec![row]));
        assert_eq!(written["columns"], json!(columns));
        assert_eq!(
            written["rows"],
            json!([[
                null, true, -8, -16, -32, i64::MIN, 8, 16, 32, u64::MAX, 0.25, 0.5, "NaN", "inf",
                "1267650600228229401496703205376", "0x01ff", [1], { "a": "b" },
            ]])
        );
    }
}
