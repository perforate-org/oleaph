//! Objects that a text names, and the names that they have.

use oleaph_gql::Missed;

use crate::kind::Kind;
use crate::object::Oid;
use crate::rows::functions;
use crate::said::quoted;
use crate::schema::relation::Shape;
use crate::schema::{Home, Schema};

/// What kind of object is asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Asked {
    Relation,
    Type,
    Schema,
    Function,
}

/// The parts of a name with dots between, each as it is in a catalog: in lower
/// case unless it is quoted. `None` when it is no name.
fn parts(text: &str) -> Option<Vec<String>> {
    let mut parts = Vec::new();
    let mut rest = text.trim();
    loop {
        let (part, after) = part(rest)?;
        parts.push(part);
        match after.strip_prefix('.') {
            Some(next) => rest = next,
            None if after.is_empty() => return Some(parts),
            None => return None,
        }
    }
}

/// The first part of `text`, and what comes after it.
fn part(text: &str) -> Option<(String, &str)> {
    let Some(mut rest) = text.strip_prefix('"') else {
        let (part, _) = text.split_once('.').unwrap_or((text, ""));
        let after = text.strip_prefix(part)?;
        let is_one = !part.is_empty() && !part.contains(char::is_whitespace);
        return is_one.then(|| (part.to_lowercase(), after));
    };
    let mut part = String::new();
    loop {
        let (before, after) = rest.split_once('"')?;
        part.push_str(before);
        match after.strip_prefix('"') {
            Some(more) => {
                part.push('"');
                rest = more;
            }
            None => return Some((part, after)),
        }
    }
}

/// The schema called `name`.
pub(super) fn home(name: &str) -> Option<Home> {
    Home::ALL.into_iter().find(|home| home.name() == name)
}

/// The type of the system called `name`, which `text` names in whole, in the
/// schema `place` if that is said. One without a schema may have spaces.
fn own(place: Option<Home>, name: &str, text: &str) -> Option<Kind> {
    match place {
        None => Kind::named(text).or_else(|| Kind::named(name)),
        Some(Home::System) => Kind::named(name),
        Some(Home::Public | Home::Information | Home::Toast) => None,
    }
}

impl Asked {
    /// What there is none of, where nothing is found.
    pub(super) const fn missed(self) -> Missed {
        match self {
            Self::Relation => Missed::Relation,
            Self::Type => Missed::Type,
            Self::Schema => Missed::Schema,
            Self::Function => Missed::Function,
        }
    }

    /// The one that `text` names, or the number that it is, for a connection
    /// to `database`: a name may begin with that of the database, if it is
    /// this one.
    pub(super) fn named(self, text: &str, schema: &Schema, database: &str) -> Option<Oid> {
        if text == "-" {
            return Some(Oid::NONE);
        }
        if let Ok(number) = text.trim().parse() {
            return Some(Oid::new(number));
        }
        let parts = parts(text);
        let (place, name) = match parts.as_deref() {
            Some([name]) => (None, name.as_str()),
            Some([place, name]) => (Some(home(place)?), name.as_str()),
            Some([whole, place, name]) if whole == database => (Some(home(place)?), name.as_str()),
            // The name of a type may have spaces.
            _ if self == Self::Type => (None, text),
            _ => return None,
        };
        match self {
            Self::Relation => schema.named(place, name).map(super::Relation::id),
            Self::Schema => home(name).map(Home::oid),
            Self::Type => own(place, name, text).map(Kind::oid).or_else(|| {
                let table = schema.named(place, name)?;
                match *table.shape() {
                    Shape::Table(row, _) => Some(row),
                    Shape::View | Shape::Index(_) | Shape::Sequence(_) => None,
                }
            }),
            Self::Function => {
                let found = functions().find(|(known, _)| *known == name);
                found.map(|(_, id)| id)
            }
        }
    }

    /// The name of the one known by `id`: as a statement needs it, with the
    /// schema where names are not looked for. Without a name it is a number.
    pub(super) fn name(self, id: Oid, schema: &Schema) -> String {
        if id == Oid::NONE {
            return "-".to_owned();
        }
        let name = match self {
            Self::Relation => schema.relation(id).map(super::spoken),
            Self::Type => typed(id, None, schema),
            Self::Schema => {
                let home = Home::ALL.into_iter().find(|home| home.oid() == id);
                home.map(|home| home.name().to_owned())
            }
            Self::Function => {
                let found = functions().find(|(_, known)| *known == id);
                found.map(|(name, _)| name.to_owned())
            }
        };
        name.unwrap_or_else(|| id.get().to_string())
    }
}

/// The type known by `id`, whose values are as `modifier` says.
pub(super) fn typed(id: Oid, modifier: Option<i32>, schema: &Schema) -> Option<String> {
    let own = Kind::of_oid(id, modifier).map(Kind::full);
    own.or_else(|| {
        schema
            .declared()
            .iter()
            .find_map(|table| match *table.shape() {
                Shape::Table(row, _) if row == id => Some(quoted(table.name())),
                Shape::Table(_, rows) if rows == id => Some(format!("{}[]", quoted(table.name()))),
                Shape::Table(..) | Shape::View | Shape::Index(_) | Shape::Sequence(_) => None,
            })
    })
}

#[cfg(test)]
mod tests {
    use super::parts;

    #[test]
    fn a_name_has_parts() {
        for (text, wanted) in [
            ("person", vec!["person"]),
            ("Person", vec!["person"]),
            ("public.person", vec!["public", "person"]),
            ("\"Per.son\"", vec!["Per.son"]),
            ("public.\"a\"\"b\"", vec!["public", "a\"b"]),
        ] {
            assert_eq!(parts(text).unwrap(), wanted, "{text}");
        }
        for text in ["", "a.", ".a", "\"a", "\"a\"b"] {
            assert_eq!(parts(text), None, "{text}");
        }
    }
}
