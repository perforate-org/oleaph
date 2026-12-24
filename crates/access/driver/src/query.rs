//! The bytes an answer to a query crosses as: its columns, then its rows. A
//! value lies as `leaph_gql` lays it out, which says what it is.
//! `data/js/src/query/value.ts` and `python/oleaph/_value.py` are the other
//! side. What asks for one is `oleaph_gql`'s [`Statement::decode`] to read.
//!
//! [`Statement::decode`]: oleaph_query::Statement::decode

use std::io;

use oleaph_codec::put_bytes;
use oleaph_query::Answer;

use crate::failure::{Code, Failure};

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

#[cfg(test)]
mod tests {
    use oleaph_query::{Answer, Value};

    use super::answer;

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
