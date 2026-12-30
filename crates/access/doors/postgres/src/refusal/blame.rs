//! What of a table a refusal is about, as `PostgreSQL` says it: programs read
//! the names in the fields of an error, and some of them its words.

use leaph_gql::spelling;
use oleaph_gql::{About, Blamed, Name, Value, Why};

/// The schema that every table is in.
const SCHEMA: &str = "public";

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
        let said = named(about).and_then(|(table, name)| {
            Some(match (why, about.part()) {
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
        Self::new(said, None, about)
    }

    fn new(said: Option<String>, detail: Option<String>, about: &About) -> Self {
        let part = about.part().map(|part| match part {
            Blamed::Column(name) => (b'c', name.to_string()),
            Blamed::Constraint(name) | Blamed::Reference(name, _) => (b'n', name.to_string()),
        });
        let table = about.table().map(|table| {
            let schema = (b's', SCHEMA.to_owned());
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

/// `values` as `PostgreSQL` writes those of a key; `None` when there are none,
/// or one has no text.
fn key(values: &[(String, Value)]) -> Option<String> {
    let names: Vec<_> = values.iter().map(|(name, _)| name.as_str()).collect();
    let texts = values
        .iter()
        .map(|(_, value)| spelling::write_on_clock(value));
    let texts = texts.collect::<Option<Vec<_>>>()?;
    let is_any = !names.is_empty();
    is_any.then(|| format!("({})=({})", names.join(", "), texts.join(", ")))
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
