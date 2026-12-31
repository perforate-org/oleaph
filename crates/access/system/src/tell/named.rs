//! Objects that a text names, and the names that they have.

use leaph_sql::catalog::name_parts;
use oleaph_gql::{Missed, Untold, Value};

use super::object;

use crate::home::Home;
use crate::kind::Kind;
use crate::object::Oid;
use crate::rows::functions;
use crate::schema::Schema;
use crate::schema::typed::Typed;

/// What kind of object is asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Asked {
    Relation,
    Type,
    Schema,
    Function,
}

/// The type of the system called `name`, which `text` names in whole, in the
/// schema `place` if that is said. One without a schema may have spaces.
fn own(place: Option<&Home>, name: &str, text: &str) -> Option<Kind> {
    match place {
        None => Kind::named(text).or_else(|| Kind::named(name)),
        Some(Home::System) => Kind::named(name),
        Some(Home::Public | Home::Information | Home::Toast | Home::Made(..)) => None,
    }
}

/// The type that `schema` declares called `name`, which `text` names in whole,
/// or the type of its arrays, in the schema `place` if that is said.
fn declared(place: Option<&Home>, (name, text): (&str, &str), schema: &Schema) -> Option<Oid> {
    if let Some(of) = text.trim().strip_suffix("[]") {
        let parts = name_parts(of)?;
        let (within, called) = match parts.as_slice() {
            [one] => (None, one),
            [home, one] => (Some(schema.home(home)?), one),
            _ => return None,
        };
        let (_, many) = found(within, schema, |(one, _)| one.name() == called)?;
        return many.map(|many| many.oid());
    }
    let own = |(one, many): &Declared| {
        let mut each = std::iter::once(one).chain(many);
        each.find(|typed| typed.name() == name).map(Typed::oid)
    };
    found(place, schema, |each| own(each).is_some()).and_then(|each| own(&each))
}

/// A type that is declared, and that of its arrays.
type Declared = (Typed, Option<Typed>);

/// The first of them for which `is_it`, and that of its arrays, in `place`
/// or where names are looked for that do not say.
fn found(
    place: Option<&Home>,
    schema: &Schema,
    is_it: impl Fn(&Declared) -> bool,
) -> Option<Declared> {
    let find = |home: &Home| {
        let mut types = schema.types();
        types.find(|each| each.0.home() == home && is_it(each))
    };
    place.map_or_else(|| schema.searched().homes().find_map(find), find)
}

/// What `value` names, without the quotes about it.
pub(super) fn bare(value: &Value) -> String {
    let parts = if let Value::Text(text) = value {
        name_parts(text)
    } else {
        None
    };
    parts.map_or_else(|| value.to_string(), |parts| parts.join("."))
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

    /// The one that `value` names or is the number of; `None` when there is
    /// none.
    pub(super) fn find(
        self,
        value: &Value,
        schema: &Schema,
        database: &str,
    ) -> Result<Option<Oid>, Untold> {
        if let Value::Text(text) = value {
            Ok(self.named(text, schema, database))
        } else {
            object(value).map(Some)
        }
    }

    /// The one that `text` names, or the number that it is, for a connection
    /// to `database`: a name may begin with that of the database, if it is
    /// this one.
    fn named(self, text: &str, schema: &Schema, database: &str) -> Option<Oid> {
        if text == "-" {
            return Some(Oid::NONE);
        }
        if let Ok(number) = text.trim().parse() {
            return Some(Oid::new(number));
        }
        let parts = name_parts(text);
        let (place, name) = match parts.as_deref() {
            Some([name]) => (None, name.as_str()),
            Some([place, name]) => (Some(schema.home(place)?), name.as_str()),
            Some([whole, place, name]) if whole == database => {
                (Some(schema.home(place)?), name.as_str())
            }
            // The name of a type may have spaces.
            _ if self == Self::Type => (None, text),
            _ => return None,
        };
        match self {
            Self::Relation => schema.named(place, name).map(super::Relation::id),
            Self::Schema => schema.home(name).map(Home::oid),
            Self::Type => own(place, name, text).map(Kind::oid).or_else(|| {
                if let Some(id) = declared(place, (name, text), schema) {
                    return Some(id);
                }
                let (row, _) = schema.named(place, name)?.types()?;
                Some(row)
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
            Self::Relation => schema
                .relation(id)
                .map(|relation| super::spoken(relation, schema)),
            Self::Type => typed(id, None, schema),
            Self::Schema => {
                let home = schema.homes().iter().find(|home| home.oid() == id);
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
    let declared = || {
        let types = schema.types();
        let mut each = types.flat_map(|(one, many)| std::iter::once(one).chain(many));
        let found = each.find(|one| one.oid() == id);
        found.map(|one| one.spoken().to_owned())
    };
    own.or_else(declared).or_else(|| {
        schema
            .declared()
            .iter()
            .find_map(|table| match table.types()? {
                (row, _) if row == id => Some(super::spoken(table, schema)),
                (_, rows) if rows == id => Some(format!("{}[]", super::spoken(table, schema))),
                _ => None,
            })
    })
}
