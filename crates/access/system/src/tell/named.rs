//! Objects that a text names, and the names that they have.

use leaph_sql::catalog::{name_parts, own_name};
use oleaph_gql::{Missed, Untold, Value};

use super::object;

use crate::home::Home;
use crate::kind::Kind;
use crate::object::Oid;
use crate::rows::functions;
use crate::schema::Schema;
use crate::schema::enumerated::{Enumerated, Labels};
use crate::schema::relation::Shape;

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
fn own(place: Option<Home>, name: &str, text: &str) -> Option<Kind> {
    match place {
        None => Kind::named(text).or_else(|| Kind::named(name)),
        Some(Home::System) => Kind::named(name),
        Some(Home::Public | Home::Information | Home::Toast) => None,
    }
}

/// The enumerated type of `schema` called `name`, which `text` names in whole,
/// or the type of its arrays, in the schema `place` if that is said.
fn labels(place: Option<Home>, (name, text): (&str, &str), schema: &Schema) -> Option<Oid> {
    if place.is_some_and(|place| place != Labels::home()) {
        return None;
    }
    let mut types = schema.enumerated().iter().map(Enumerated::each);
    if let Some(of) = text.trim().strip_suffix("[]") {
        let of = own_name(of)?;
        return types.find_map(|[one, many]| (one.name() == of).then(|| many.oid()));
    }
    let found = types.flatten().find(|one| one.name() == name);
    found.map(|one| one.oid())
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
            Some([place, name]) => (Some(Home::called(place)?), name.as_str()),
            Some([whole, place, name]) if whole == database => {
                (Some(Home::called(place)?), name.as_str())
            }
            // The name of a type may have spaces.
            _ if self == Self::Type => (None, text),
            _ => return None,
        };
        match self {
            Self::Relation => schema.named(place, name).map(super::Relation::id),
            Self::Schema => Home::called(name).map(Home::oid),
            Self::Type => own(place, name, text).map(Kind::oid).or_else(|| {
                if let Some(id) = labels(place, (name, text), schema) {
                    return Some(id);
                }
                let table = schema.named(place, name)?;
                match *table.shape() {
                    Shape::Table(row, _) => Some(row),
                    Shape::View(_) | Shape::Index(_) | Shape::Sequence(_) => None,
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
            Self::Relation => schema
                .relation(id)
                .map(|relation| super::spoken(relation, schema)),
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
    let labels = || {
        let mut each = schema.enumerated().iter().flat_map(Enumerated::each);
        let found = each.find(|one| one.oid() == id);
        found.map(|one| one.spoken().to_owned())
    };
    own.or_else(labels).or_else(|| {
        schema
            .declared()
            .iter()
            .find_map(|table| match *table.shape() {
                Shape::Table(row, _) if row == id => Some(super::spoken(table, schema)),
                Shape::Table(_, rows) if rows == id => {
                    Some(format!("{}[]", super::spoken(table, schema)))
                }
                Shape::Table(..) | Shape::View(_) | Shape::Index(_) | Shape::Sequence(_) => None,
            })
    })
}
