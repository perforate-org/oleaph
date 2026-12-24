//! The queries' half of the bytes that cross: a query comes as its text, in
//! its language, and its parameters: a record of those of GQL, and a list of
//! those of SQL. And its answer goes as its columns and its
//! rows. A value lies as `leaph_gql` lays it out, which says what it is.
//! `napi/ts/query/value.ts` and `python/oleaph/_value.py` are the other side.

use std::collections::BTreeMap;
use std::io;

use leaph_gql::Value;
use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_query::{Answer, Name, Named, Text, numbered};

use crate::failure::{Code, Failure};

/// The kinds of label a name may be of.
const NODES: u8 = 0;
const EDGES: u8 = 1;

/// A query asked.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Query {
    text: Text,
    parameters: BTreeMap<String, Value>,
}

impl Query {
    /// The query `frame` holds.
    ///
    /// # Errors
    ///
    /// When it does not read.
    pub(crate) fn read(frame: &[u8]) -> Result<Self, Failure> {
        let mut reader = Reader::new(frame);
        let text = Text::decode(&mut reader)?;
        let parameters = Value::from_binary_bytes(reader.rest())?;
        let parameters = if let Value::Record(named) = parameters {
            named.into_iter().collect()
        } else if let Value::List(values) = parameters {
            numbered(values)
        } else {
            return Err(DecodeError::Invalid.into());
        };
        Ok(Self { text, parameters })
    }

    /// Its text and its parameters.
    pub(crate) fn into_parts(self) -> (Text, BTreeMap<String, Value>) {
        (self.text, self.parameters)
    }
}

/// The number of the label `frame` names, and its name.
///
/// # Errors
///
/// When it does not read, or the name is none.
pub(crate) fn naming(frame: &[u8]) -> Result<(u16, Named), Failure> {
    let mut reader = Reader::new(frame);
    let kind: u8 = reader.read()?;
    let number = reader.read()?;
    let name = Name::new(text(&mut reader)?)?;
    reader.finish()?;
    match kind {
        NODES => Ok((number, Named::NodeLabel(name))),
        EDGES => Ok((number, Named::EdgeLabel(name))),
        other => Err(DecodeError::Tag(other).into()),
    }
}

/// How many columns `answer` has and what they are called, how many rows,
/// then each value of each row.
///
/// # Errors
///
/// When there are more than a frame can count, or a value has no bytes.
pub(crate) fn answer(answer: &Answer) -> Result<Vec<u8>, Failure> {
    let mut out = Vec::new();
    count(&mut out, answer.columns().len())?;
    for column in answer.columns() {
        put_bytes(&mut out, column.as_bytes())?;
    }
    count(&mut out, answer.rows().len())?;
    for value in answer.rows().iter().flatten() {
        let bytes = value.to_binary_bytes();
        out.extend(bytes.map_err(|error| Failure::new(Code::Internal, &error))?);
    }
    Ok(out)
}

fn count(out: &mut Vec<u8>, many: usize) -> io::Result<()> {
    let many = u32::try_from(many).map_err(io::Error::other)?;
    out.extend_from_slice(&many.to_le_bytes());
    Ok(())
}

fn text<'frame>(reader: &mut Reader<'frame>) -> Result<&'frame str, Failure> {
    Ok(std::str::from_utf8(reader.bytes()?)?)
}

#[cfg(test)]
mod tests {
    use leaph_gql::Value;
    use oleaph_codec::put_bytes;
    use oleaph_query::{Answer, Named, Text};

    use super::{Query, answer, naming};

    /// A query whose text is `text` in the language `language`.
    fn query(language: u8, text: &[u8], parameters: &Value) -> Vec<u8> {
        let mut frame = vec![language];
        put_bytes(&mut frame, text).unwrap();
        frame.extend(parameters.to_binary_bytes().unwrap());
        frame
    }

    #[test]
    fn a_query_reads_as_its_text_and_parameters() {
        let named = Value::Record(vec![("a".to_owned(), Value::Int64(1))]);
        let numbered = Value::List(vec![Value::Int64(1)]);
        for (frame, text, name) in [
            (query(1, b"RETURN $a", &named), Text::gql("RETURN $a"), "a"),
            (
                query(2, b"SELECT $1", &numbered),
                Text::sql("SELECT $1"),
                "1",
            ),
        ] {
            let (read, parameters) = Query::read(&frame).unwrap().into_parts();
            assert_eq!(read, text);
            let only: Vec<_> = parameters.into_iter().collect();
            assert_eq!(only, [(name.to_owned(), Value::Int64(1))]);
        }
    }

    #[test]
    fn what_is_no_query_is_invalid() {
        let none = Value::Record(Vec::new());
        let mut long = query(1, b"RETURN 1", &none);
        long.push(0);
        for frame in [
            Vec::new(),
            query(1, b"\xff", &none),
            query(3, b"RETURN 1", &none),
            query(1, b"RETURN 1", &Value::Null),
            long,
        ] {
            assert_eq!(Query::read(&frame).unwrap_err().code(), "invalid-argument");
        }
    }

    #[test]
    fn a_name_is_of_a_label_of_nodes_or_of_edges() {
        let named = |kind| {
            let mut frame = vec![kind, 2, 1];
            put_bytes(&mut frame, b"Person").unwrap();
            frame
        };
        let name = || "Person".parse().unwrap();
        assert_eq!(naming(&named(0)), Ok((258, Named::NodeLabel(name()))));
        assert_eq!(naming(&named(1)), Ok((258, Named::EdgeLabel(name()))));
        let nameless = vec![0, 0, 0, 0, 0, 0, 0];
        let long = [named(0), vec![0]].concat();
        for frame in [named(2), nameless, long] {
            assert_eq!(naming(&frame).unwrap_err().code(), "invalid-argument");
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
        assert_eq!(laid, Ok([&columns[..], &values].concat()));
    }
}
