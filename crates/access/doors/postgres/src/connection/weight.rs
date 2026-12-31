//! How much memory that takes which a connection keeps.

use oleaph_doors::Load;
use oleaph_gql::Answer;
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
    let values = values.into_iter().map(of_value);
    values.fold(0, usize::saturating_add)
}

/// The same of `value`.
fn of_value(value: &Value) -> usize {
    #[expect(
        clippy::wildcard_enum_match_arm,
        reason = "the others hold nothing beside themselves"
    )]
    let held = match value {
        Value::Text(text) => text.len(),
        Value::Bytes(bytes) => bytes.len(),
        Value::Json(json) => json.as_bytes().len(),
        Value::List(values) => of_values(values),
        Value::Path(elements) => size_of_val(elements.as_slice()),
        Value::Record(fields) => {
            let names = fields.iter().map(|(name, _)| name.len());
            let names = names.map(|name| name.saturating_add(size_of::<String>()));
            names.fold(
                of_values(fields.iter().map(|(_, held)| held)),
                usize::saturating_add,
            )
        }
        Value::Extension(value) => size_of_val(&**value),
        _ => 0,
    };
    held.saturating_add(size_of::<Value>())
}

#[cfg(test)]
mod tests {
    use std::any::Any;
    use std::fmt;

    use leaph_gql::ExtensionValue;
    use leaph_gql::types::PathElement;
    use oleaph_gql::Answer;
    use oleaph_query::Value;

    use super::{of_answer, of_value};

    /// A value of a kind that the language does not know.
    #[derive(Debug, Clone, PartialEq)]
    struct Odd([u8; 40]);

    impl fmt::Display for Odd {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("odd")
        }
    }

    impl ExtensionValue for Odd {
        fn type_name(&self) -> &'static str {
            "ODD"
        }

        fn clone_box(&self) -> Box<dyn ExtensionValue> {
            Box::new(self.clone())
        }

        fn eq_ext(&self, other: &dyn ExtensionValue) -> bool {
            other.as_any().downcast_ref() == Some(self)
        }

        fn as_any(&self) -> &dyn Any {
            self
        }
    }

    #[test]
    fn a_value_weighs_what_it_holds_and_itself() {
        let bare = size_of::<Value>();
        let text = |length| Value::Text("x".repeat(length));
        let record = Value::Record(vec![("name".to_owned(), text(5))]);
        for (value, weight) in [
            (Value::Null, 0),
            (Value::Int64(1), 0),
            (text(100), 100),
            (Value::Bytes(vec![0; 7]), 7),
            (Value::List(vec![text(3), Value::Null]), 3 + 2 * bare),
            (Value::Json("[1,2]".parse().unwrap()), 5),
            (
                Value::Path(vec![PathElement::Vertex(Vec::new().into()); 3]),
                3 * size_of::<PathElement>(),
            ),
            (Value::Extension(Box::new(Odd([0; 40]))), 40),
            (record, 4 + size_of::<String>() + 5 + bare),
        ] {
            assert_eq!(of_value(&value), weight + bare, "{value}");
        }
    }

    #[test]
    fn an_answer_weighs_what_its_rows_do() {
        let row = vec![Value::Text("four".to_owned()), Value::Null];
        let answer = Answer::new(Vec::new(), vec![row; 3]);
        let each = 4 + 2 * size_of::<Value>() + size_of::<Vec<Value>>();
        assert_eq!(of_answer(&answer), 3 * each);
    }
}
