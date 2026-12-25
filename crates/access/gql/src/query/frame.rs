//! An answer as the bytes that cross to a program in another language, a
//! driver's or an app's. What asks for one is [`Statement::decode`]'s to read.
//!
//! It goes as its columns and its rows. A value lies as `leaph_gql` lays it
//! out, which says what it is. `crates/access/data/js/src/query/value.ts` and
//! `crates/access/python/oleaph/_value.py` are the other side.
//!
//! [`Statement::decode`]: crate::Statement::decode

use std::io;

use oleaph_codec::put_bytes;

use crate::query::answer::Answer;
use crate::row::put_count;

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

    use super::answer;
    use crate::query::answer::Answer;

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
