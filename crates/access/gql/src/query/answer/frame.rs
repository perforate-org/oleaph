//! An answer as the bytes that cross to a program in another language, a
//! driver's or an app's. What asks for one is [`Statement::decode`]'s to read.
//!
//! It goes as its columns and its rows. A value lies as `leaph_gql` lays it
//! out, which says what it is. `crates/access/data/js/src/query/value.ts` and
//! `crates/access/python/oleaph/_value.py` are the other side.
//!
//! [`Statement::decode`]: crate::Statement::decode

use std::io;

use leaph_gql::Value;

use crate::query::answer::Answer;
use oleaph_codec::put_count;

/// How many columns `answer` has, what each is called and, in a byte, how many
/// digits after the point its decimals are shown with at least; how many rows,
/// then each value of each row.
///
/// # Errors
///
/// When there are more than a frame can count, or a value has no bytes.
pub fn answer(answer: &Answer) -> io::Result<Vec<u8>> {
    let mut out = columns(answer)?;
    put_count(&mut out, answer.rows().len())?;
    rows(answer).try_for_each(|row| row.put(&mut out))?;
    Ok(out)
}

/// What [`fn@answer`] says of the columns of `answer`.
///
/// # Errors
///
/// As [`fn@answer`].
pub fn columns(answer: &Answer) -> io::Result<Vec<u8>> {
    let mut out = Vec::new();
    put_count(&mut out, answer.columns().len())?;
    for column in answer.columns() {
        column.encode(&mut out)?;
    }
    Ok(out)
}

/// The rows of `answer`.
pub fn rows(answer: &Answer) -> impl Iterator<Item = Row<'_>> {
    answer.rows().iter().map(|row| Row(row))
}

/// A row of an answer.
#[derive(Debug, Clone, Copy)]
pub struct Row<'answer>(&'answer [Value]);

impl Row<'_> {
    /// Appends its values to `out`, as [`fn@answer`] lays them.
    ///
    /// # Errors
    ///
    /// When a value has no bytes.
    pub fn put(&self, out: &mut Vec<u8>) -> io::Result<()> {
        self.0.iter().try_for_each(|value| {
            out.extend(value.to_binary_bytes().map_err(io::Error::other)?);
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use leaph_gql::Value;

    use super::answer;
    use crate::plan::column::ResultColumn;
    use crate::query::answer::Answer;

    #[test]
    fn an_answer_lies_as_its_columns_then_its_rows() {
        let column = |name: &str| ResultColumn::new(name.to_owned());
        let rows = vec![
            vec![Value::Null, Value::Bool(true)],
            vec![Value::Int8(7); 2],
        ];
        let laid = answer(&Answer::new(vec![column("a"), column("b").scaled(2)], rows));
        let columns = [2, 0, 0, 0, 1, 0, 0, 0, b'a', 0, 1, 0, 0, 0, b'b', 2];
        let values = [2, 0, 0, 0, 0, 1, 1, 2, 7, 2, 7];
        assert_eq!(laid.unwrap(), [&columns[..], &values].concat());
    }
}
