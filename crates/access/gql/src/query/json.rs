//! Queries and their answers as JSON.
//!
//! Integers of up to 64 bits and floats are numbers, lists are arrays and
//! records objects. What JSON has no form for is a string: wider integers,
//! decimals, floats that are not finite, bytes (`0x` and their hexadecimal
//! digits), dates and times. A JSON document is itself.

use std::collections::BTreeMap;

use leaph_gql::Value;
use leaph_gql::value::json::{JsonRef, Node};
use serde::Deserialize;
use serde_json::Value as Json;

use crate::{Answer, ResultColumn, Text, numbered};

/// A query as a client writes it: `{"query": "…", "parameters": …}`, the
/// parameters or none.
///
/// Those of one in GQL are an object of them by their names without the
/// `$`, and those of one in SQL an array, of which `$1` is the first.
#[derive(Debug, Clone, PartialEq)]
pub struct Request {
    text: Text,
    parameters: BTreeMap<String, Value>,
}

/// The JSON of a request, whose parameters are a `P`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Form<P> {
    query: String,
    #[serde(default)]
    parameters: P,
}

impl Request {
    /// The request in GQL that `bytes` hold, if they do.
    #[must_use]
    pub fn gql(bytes: &[u8]) -> Option<Self> {
        let form: Form<BTreeMap<String, Json>> = serde_json::from_slice(bytes).ok()?;
        let parameters = form.parameters.iter();
        let parameters = parameters.map(|(name, value)| (name.clone(), read(value)));
        Some(Self {
            text: Text::gql(form.query),
            parameters: parameters.collect(),
        })
    }

    /// The request in SQL that `bytes` hold, if they do.
    #[must_use]
    pub fn sql(bytes: &[u8]) -> Option<Self> {
        let form: Form<Vec<Json>> = serde_json::from_slice(bytes).ok()?;
        Some(Self {
            text: Text::sql(form.query),
            parameters: numbered(form.parameters.iter().map(read)),
        })
    }

    /// The query.
    #[must_use]
    pub const fn text(&self) -> &Text {
        &self.text
    }

    /// The values of its parameters.
    #[must_use]
    pub const fn parameters(&self) -> &BTreeMap<String, Value> {
        &self.parameters
    }
}

/// The value that `json` stands for.
#[must_use]
pub fn read(json: &Json) -> Value {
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
    let columns = answer.columns();
    let row = |row: &Vec<Value>| -> Vec<_> {
        let values = columns.iter().zip(row);
        values.map(|(column, value)| told(column, value)).collect()
    };
    let rows: Vec<_> = answer.rows().iter().map(row).collect();
    let columns: Vec<_> = columns.iter().map(ResultColumn::name).collect();
    serde_json::json!({ "columns": columns, "rows": rows })
}

/// `value` as `column` shows it.
fn told(column: &ResultColumn, value: &Value) -> Json {
    if let Value::Decimal(number) = value {
        Json::String(number.shown(column.scale().into()).to_string())
    } else {
        written(value)
    }
}

/// `value` as JSON.
#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "what JSON has no form for is written as its text"
)]
#[must_use]
pub fn written(value: &Value) -> Json {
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
        Value::Json(whole) => document(whole.root()),
        other => Json::String(other.to_string()),
    }
}

/// `part` of a document. A number that JSON readers have no room for is a
/// string.
fn document(part: JsonRef<'_>) -> Json {
    match part.node() {
        Node::Null => Json::Null,
        Node::Bool(is) => Json::Bool(is),
        Node::Number(number) => {
            let shown = number.to_string();
            shown.parse().map_or(Json::String(shown), Json::Number)
        }
        Node::Text(text) => Json::String(text.to_owned()),
        Node::Array(items) => items.map(document).collect(),
        Node::Object(fields) => fields
            .map(|(key, value)| (key.to_owned(), document(value)))
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{Request, answer};
    use crate::{Answer, ResultColumn, Text, Value};

    #[test]
    fn a_request_holds_a_query_and_its_parameters() {
        let body = json!({
            "query": "RETURN $a",
            "parameters": {
                "a": 1, "b": u64::MAX, "c": 0.5, "d": "x", "e": [true, null], "f": { "g": -1 },
            },
        });
        let request = Request::gql(body.to_string().as_bytes()).unwrap();
        assert_eq!(request.text(), &Text::gql("RETURN $a"));
        let parameters: Vec<_> = request.parameters().values().cloned().collect();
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
        let bare = Request::gql(br#"{"query": "RETURN 1"}"#).unwrap();
        assert!(bare.parameters().is_empty(), "they may be left out");
    }

    #[test]
    fn the_parameters_of_sql_have_numbers() {
        let body = r#"{"query": "SELECT $1, $2", "parameters": ["a", 2]}"#;
        let request = Request::sql(body.as_bytes()).unwrap();
        assert_eq!(request.text(), &Text::sql("SELECT $1, $2"));
        let parameters = request.parameters();
        assert_eq!(parameters.len(), 2);
        assert_eq!(parameters.get("1"), Some(&Value::Text("a".to_owned())));
        assert_eq!(parameters.get("2"), Some(&Value::Int64(2)));
        assert_eq!(Request::gql(body.as_bytes()), None, "GQL's have names");
        let bare = Request::sql(br#"{"query": "SELECT 1"}"#).unwrap();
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
            assert_eq!(Request::gql(body.as_bytes()), None, "{body}");
            assert_eq!(Request::sql(body.as_bytes()), None, "{body}");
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
            Value::Json(r#"{"a": [1, null, "b", 0.5, true], "c": 1e999}"#.parse().unwrap()),
        ];
        let columns = (0..row.len())
            .map(|at| format!("c{at}"))
            .collect::<Vec<_>>();
        let called = columns.iter().cloned().map(ResultColumn::new).collect();
        let written = answer(&Answer::new(called, vec![row]));
        assert_eq!(written["columns"], json!(columns));
        assert_eq!(
            written["rows"],
            json!([[
                null, true, -8, -16, -32, i64::MIN, 8, 16, 32, u64::MAX, 0.25, 0.5, "NaN", "inf",
                "1267650600228229401496703205376", "0x01ff", [1], { "a": "b" },
                { "a": [1, null, "b", 0.5, true], "c": "1e+999" },
            ]])
        );
    }

    #[test]
    fn a_decimal_has_the_digits_of_its_column() {
        let column = |name: &str| ResultColumn::new(name.to_owned());
        let columns = vec![column("price").scaled(2), column("plain")];
        let number = Value::Decimal("2.5".parse().unwrap());
        let rows = vec![vec![number.clone(), number], vec![Value::Null, Value::Null]];
        let written = answer(&Answer::new(columns, rows));
        assert_eq!(written["rows"], json!([["2.50", "2.5"], [null, null]]));
    }
}
