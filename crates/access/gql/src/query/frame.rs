//! A query and its answer as the bytes that cross to a program in another
//! language, a driver's or an app's.
//!
//! A query comes as its text and a record of its parameters, and its answer
//! goes as its columns and its rows. A value lies as `leaph_gql` lays it
//! out, which says what it is.

use std::collections::BTreeMap;
use std::io;

use leaph_gql::Value;
use oleaph_codec::{DecodeError, Reader, put_bytes};

use crate::query::answer::Answer;
use crate::row::put_count;

/// A query asked.
#[derive(Debug, Clone, PartialEq)]
pub struct Query {
    text: String,
    parameters: BTreeMap<String, Value>,
}

impl Query {
    /// The query `frame` holds.
    ///
    /// # Errors
    ///
    /// When it does not read.
    pub fn read(frame: &[u8]) -> Result<Self, DecodeError> {
        let mut reader = Reader::new(frame);
        let text = str::from_utf8(reader.bytes()?).map_err(|_| DecodeError::Invalid)?;
        let Ok(Value::Record(parameters)) = Value::from_binary_bytes(reader.rest()) else {
            return Err(DecodeError::Invalid);
        };
        Ok(Self {
            text: text.to_owned(),
            parameters: parameters.into_iter().collect(),
        })
    }

    /// What it asks, in GQL.
    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Its parameters, by their names.
    #[must_use]
    pub const fn parameters(&self) -> &BTreeMap<String, Value> {
        &self.parameters
    }
}

/// How many columns `answer` has and what they are called, how many rows,
/// then each value of each row.
///
/// # Errors
///
/// When there are more than a frame can count, or a value has no bytes.
pub fn answer(answer: &Answer) -> io::Result<Vec<u8>> {
    let mut out = Vec::new();
    put_count(&mut out, answer.columns().len())?;
    for column in answer.columns() {
        put_bytes(&mut out, column.as_bytes())?;
    }
    put_count(&mut out, answer.rows().len())?;
    for value in answer.rows().iter().flatten() {
        out.extend(value.to_binary_bytes().map_err(io::Error::other)?);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use leaph_gql::Value;
    use oleaph_codec::put_bytes;

    use super::{Query, answer};
    use crate::query::answer::Answer;

    fn query(text: &[u8], parameters: &Value) -> Vec<u8> {
        let mut frame = Vec::new();
        put_bytes(&mut frame, text).unwrap();
        frame.extend(parameters.to_binary_bytes().unwrap());
        frame
    }

    #[test]
    fn a_query_reads_as_its_text_and_parameters() {
        let parameters = Value::Record(vec![("a".to_owned(), Value::Int64(1))]);
        let read = Query::read(&query(b"RETURN $a", &parameters)).unwrap();
        assert_eq!(read.text(), "RETURN $a");
        assert_eq!(read.parameters().get("a"), Some(&Value::Int64(1)));
        assert_eq!(read.parameters().len(), 1);
    }

    #[test]
    fn what_is_no_query_does_not_read() {
        let none = Value::Record(Vec::new());
        let mut long = query(b"RETURN 1", &none);
        long.push(0);
        for frame in [
            Vec::new(),
            query(b"\xff", &none),
            query(b"RETURN 1", &Value::Null),
            long,
        ] {
            assert!(Query::read(&frame).is_err(), "{frame:?}");
        }
    }

    #[test]
    fn an_answer_lies_as_its_columns_then_its_rows() {
        let rows = vec![
            vec![Value::Null, Value::Bool(true)],
            vec![Value::Int8(7); 2],
        ];
        let laid = answer(&Answer::new(vec!["a".to_owned(), "b".to_owned()], rows));
        let columns = [2, 0, 0, 0, 1, 0, 0, 0, b'a', 1, 0, 0, 0, b'b'];
        let values = [2, 0, 0, 0, 0, 1, 1, 2, 7, 2, 7];
        assert_eq!(laid.unwrap(), [&columns[..], &values].concat());
    }
}
