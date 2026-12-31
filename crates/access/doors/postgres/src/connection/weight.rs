//! How much memory that takes which a connection keeps.

use std::vec;

use oleaph_doors::Load;
use oleaph_gql::Lease;
use oleaph_gql::{Answer, weight};
use oleaph_query::{Room, Value};

use crate::refusal::Refusal;

/// Has `load` count `what`, which takes so many `bytes`.
///
/// # Errors
///
/// When there is no room for it.
pub(super) fn keep(load: &mut Load, bytes: usize, what: &str) -> Result<(), Refusal> {
    load.hold(bytes).map_err(|_| Refusal::crowded(what))
}

/// About how many bytes the rows of `answer` take.
pub(super) fn of_answer(answer: &Answer) -> usize {
    let rows = answer.rows().iter().map(of_values);
    let rows = rows.map(|row| row.saturating_add(size_of::<Vec<Value>>()));
    rows.fold(0, usize::saturating_add)
}

/// The same of `values`.
pub(super) fn of_values<'v>(values: impl IntoIterator<Item = &'v Value>) -> usize {
    let values = values.into_iter().map(weight);
    values.fold(0, usize::saturating_add)
}

/// About how many bytes a statement takes beside its text, where many come in one.
const EACH: usize = 128;

/// The statements of one text that are still to be done, one after another.
#[derive(Debug)]
pub(super) struct Statements {
    texts: vec::IntoIter<String>,
    #[expect(dead_code, reason = "it counts for as long as it is there")]
    lease: Lease,
}

impl Statements {
    /// Those of `text`, which take their memory of `room`.
    ///
    /// # Errors
    ///
    /// When there is no room for them, or a quote does not end.
    pub(super) fn of(text: &str, room: &Room) -> Result<Self, Refusal> {
        let most = text.split(';').count();
        let bytes = most.saturating_mul(EACH).saturating_add(text.len());
        let lease = room.take(bytes);
        let lease = lease.map_err(|_| Refusal::crowded("so many statements"))?;
        let texts = leaph_sql::split(text)?.into_iter().map(str::to_owned);
        let texts = texts.collect::<Vec<_>>().into_iter();
        Ok(Self { texts, lease })
    }
}

impl Iterator for Statements {
    type Item = String;

    fn next(&mut self) -> Option<String> {
        self.texts.next()
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.texts.size_hint()
    }
}

impl ExactSizeIterator for Statements {}

#[cfg(test)]
mod tests {
    use oleaph_gql::Answer;
    use oleaph_query::{Room, Value};

    use super::{EACH, Statements, of_answer};
    use crate::refusal::State;

    #[test]
    fn statements_are_split_where_there_is_room_for_them() {
        let text = format!("SELECT 1; SELECT 2{}", ";".repeat(10_000));
        let split = Statements::of(&text, &Room::default()).unwrap();
        assert_eq!(
            split.collect::<Vec<_>>(),
            ["SELECT 1", " SELECT 2"].map(str::trim)
        );

        let room = Room::for_most(5_000 * EACH);
        let refused = Statements::of(&text, &room).unwrap_err();
        assert_eq!(refused.state(), State::OutOfMemory);
        assert_eq!(room.taken(), 0);
    }

    #[test]
    fn an_answer_weighs_what_its_rows_do() {
        let row = vec![Value::Text("four".to_owned()), Value::Null];
        let answer = Answer::new(Vec::new(), vec![row; 3]);
        let each = 4 + 2 * size_of::<Value>() + size_of::<Vec<Value>>();
        assert_eq!(of_answer(&answer), 3 * each);
    }
}
