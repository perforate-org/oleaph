//! How much memory that takes which a connection keeps.

use oleaph_doors::Load;
use oleaph_gql::{Answer, weight};
use oleaph_query::Value;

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

#[cfg(test)]
mod tests {
    use oleaph_gql::Answer;
    use oleaph_query::Value;

    use super::of_answer;

    #[test]
    fn an_answer_weighs_what_its_rows_do() {
        let row = vec![Value::Text("four".to_owned()), Value::Null];
        let answer = Answer::new(Vec::new(), vec![row; 3]);
        let each = 4 + 2 * size_of::<Value>() + size_of::<Vec<Value>>();
        assert_eq!(of_answer(&answer), 3 * each);
    }
}
