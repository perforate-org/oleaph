//! What of a table a refusal is about, as `PostgreSQL` says it: programs read
//! the names in the fields of an error, and some of them its words.

use oleaph_gql::{About, Blamed, Name, PUBLIC, Shown, Value, Why};

use crate::value;

/// How many bytes of a value are told of a whole row.
const MOST: usize = 64;

/// Why something does not go with a table, in words and in fields.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Blame {
    /// In words; `None` where `PostgreSQL` has none of its own for that.
    pub said: Option<String>,
    /// More of it in words, and the names, each by the letter of its field.
    pub fields: Vec<(u8, String)>,
}

impl Blame {
    /// That another has a value that only one may have, which is `about` a key.
    pub(super) fn taken(about: &About) -> Self {
        let said = named(about)
            .map(|(_, name)| format!("duplicate key value violates unique constraint \"{name}\""));
        let detail = key(about.values()).map(|key| format!("Key {key} already exists."));
        Self::new(said, detail, about)
    }

    /// That `why` something does not keep to a table, which is `about` that.
    pub(super) fn breach(why: Why, about: &About) -> Self {
        let detail = match (why, about.part()) {
            (Why::Unmatched(_), Some(Blamed::Reference(_, to))) => key(about.values())
                .map(|key| format!("Key {key} is not present in table \"{to}\".")),
            (Why::Named(_), _) => key(about.values()).zip(about.table()).map(|(key, table)| {
                format!("Key {key} is still referenced from table \"{table}\".")
            }),
            (Why::Null(_) | Why::Unmet(_), _) => {
                row(about.values()).map(|row| format!("Failing row contains {row}."))
            }
            _ => None,
        };
        let is_of_one = !about.values().is_empty();
        let said = named(about).and_then(|(table, name)| {
            Some(match (why, about.part()) {
                (Why::Null(_), _) if !is_of_one => {
                    format!("column \"{name}\" of relation \"{table}\" contains null values")
                }
                (Why::Unmet(_), _) if !is_of_one => format!(
                    "check constraint \"{name}\" of relation \"{table}\" is violated by some row"
                ),
                (Why::Null(_), _) => format!(
                    "null value in column \"{name}\" of relation \"{table}\" violates not-null \
                     constraint"
                ),
                (Why::Unmet(_), _) => {
                    format!("new row for relation \"{table}\" violates check constraint \"{name}\"")
                }
                (Why::Unmatched(_), _) => format!(
                    "insert or update on table \"{table}\" violates foreign key constraint \
                     \"{name}\""
                ),
                (Why::Named(_), Some(Blamed::Reference(_, to))) => format!(
                    "update or delete on table \"{to}\" violates foreign key constraint \
                     \"{name}\" on table \"{table}\""
                ),
                _ => return None,
            })
        });
        Self::new(said, detail, about)
    }

    /// That a value is none of the `domain` of that name, for the `rule` of that name if
    /// it is one.
    pub(super) fn outside(domain: &str, rule: Option<&str>) -> Self {
        let (schema, own) = domain.split_once('.').unwrap_or((PUBLIC, domain));
        let names = [(b's', schema), (b'd', own)];
        let names = names.into_iter().chain(rule.map(|rule| (b'n', rule)));
        Self {
            said: None,
            fields: names
                .map(|(letter, name)| (letter, name.to_owned()))
                .collect(),
        }
    }

    fn new(said: Option<String>, detail: Option<String>, about: &About) -> Self {
        let part = about.part().map(|part| match part {
            Blamed::Column(name) => (b'c', name.to_string()),
            Blamed::Constraint(name) | Blamed::Reference(name, _) => (b'n', name.to_string()),
        });
        let table = about.table().map(|table| {
            let schema = (b's', about.schema().to_owned());
            [schema, (b't', table.to_string())]
        });
        let detail = detail.map(|detail| (b'D', detail));
        let names = table.into_iter().flatten().chain(part);
        Self {
            said,
            fields: detail.into_iter().chain(names).collect(),
        }
    }
}

/// The table and the part of it that something is `about`, if both are known.
fn named(about: &About) -> Option<(&Name, &Name)> {
    let (Blamed::Column(name) | Blamed::Constraint(name) | Blamed::Reference(name, _)) =
        about.part()?;
    Some((about.table()?, name))
}

/// `values` as `PostgreSQL` writes those of a key; `None` when there are none.
fn key(values: &[Shown]) -> Option<String> {
    let names: Vec<_> = values.iter().map(Shown::name).collect();
    let texts: Vec<_> = values.iter().map(text).collect();
    let is_any = !names.is_empty();
    is_any.then(|| format!("({})=({})", names.join(", "), texts.join(", ")))
}

/// `values` as `PostgreSQL` writes those of a whole row; `None` when there are
/// none.
fn row(values: &[Shown]) -> Option<String> {
    let texts = values.iter().map(|value| {
        let text = text(value);
        // Whole letters within so many bytes.
        let starts = text.char_indices().map(|(at, _)| at);
        let end = starts.take_while(|at| *at <= MOST).last().unwrap_or(0);
        match text.get(..end) {
            Some(start) if text.len() > MOST => format!("{start}..."),
            _ => text,
        }
    });
    let texts: Vec<_> = texts.collect();
    let is_any = !texts.is_empty();
    is_any.then(|| format!("({})", texts.join(", ")))
}

/// What a row has, in words.
fn text(told: &Shown) -> String {
    if *told.value() == Value::Null {
        return "null".to_owned();
    }
    value::told(told.column(), told.value())
}

#[cfg(test)]
mod tests {
    use oleaph_query::Unanswered;

    use super::super::{Refusal, State};

    #[test]
    fn what_is_known_of_nothing_is_said_in_our_words() {
        let refusal = Refusal::from(Unanswered::Taken(Box::default()));
        let said = "another has this value, and only one may";
        assert_eq!(refusal, Refusal::new(State::Unique, said));
    }
}
