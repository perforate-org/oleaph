//! Whether someone may do something with a table.

use oleaph_gql::{Untold, Value};

use super::named::Asked;
use super::{integer, object};
use crate::home::Home;
use crate::object::Oid;
use crate::schema::Schema;
use crate::schema::column::Column;
use crate::schema::privilege::{Part, Privilege};
use crate::schema::relation::{Relation, Shape};
use crate::schema::roles::Roles;

/// Whether someone may do something, as `arguments` say: who, unless it is
/// whoever asks, with what, with which of its columns if with one, and
/// what.
///
/// Everyone may do what is not done with the rows of a table.
pub(super) fn may(
    roles: &Roles,
    (schema, database): (&Schema, &str),
    arguments: &[Value],
) -> Result<bool, Untold> {
    let [of @ .., Value::Text(privileges)] = arguments else {
        return Ok(true);
    };
    let (who, of) = match of {
        [who, with @ ..] if !with.is_empty() => {
            let who = role(roles, who);
            who.map_or_else(|| (roles.user(), of), |who| (who, with))
        }
        _ => (roles.user(), of),
    };
    let [table, column @ ..] = of else {
        return Ok(true);
    };
    let mut privileges = privileges.split(',').map(str::trim);
    let table = Asked::Relation.find(table, schema, database)?;
    let Some(table) = table.and_then(|table| schema.relation(table)) else {
        // It is a schema or the like, or nobody has any there.
        return Ok(privileges.all(|privilege| Privilege::named(privilege).is_none()));
    };
    if who == roles.owner() || table.home() != Home::Public {
        return Ok(true);
    }
    let holders = |id| {
        let holders = schema.privileges().holders(id).iter();
        holders.filter(|holder| holder.name().is_none_or(|name| name == who))
    };
    match table.shape() {
        Shape::Table(..) => {}
        Shape::Sequence(sequence) => {
            // To take its numbers is all that anyone else may do with it.
            let counted = sequence.of().and_then(|at| numbered(schema, at));
            let is_open =
                counted.is_some_and(|(id, name)| holders(id).any(|holder| holder.may_count(name)));
            return Ok(is_open && privileges.any(|one| one.eq_ignore_ascii_case("USAGE")));
        }
        // It is read as its reader may, whoever made it, and never written.
        Shape::View(_) => return Ok(privileges.any(|one| one.eq_ignore_ascii_case("SELECT"))),
        Shape::Index(_) => return Ok(true),
    }
    let part = match column {
        [] => Some(Part::Whole),
        [column, ..] => named(table, column)?.map(Part::Column),
    };
    let holders: Vec<_> = holders(table.id()).collect();
    Ok(privileges.any(|privilege| {
        let asked = Privilege::named(privilege).zip(part);
        let may = |which: (_, _)| holders.iter().any(|holder| holder.may(which.0, which.1));
        asked.is_some_and(may)
    }))
}

/// The table and the name of the column which is the `nth` of it.
fn numbered(schema: &Schema, (table, nth): (Oid, i16)) -> Option<(Oid, &str)> {
    let mut columns = schema.relation(table)?.columns().iter();
    let column = columns.find(|column| column.number() == nth)?;
    Some((table, column.name()))
}

/// The name of the role that `value` names or is the number of.
fn role<'t>(roles: &'t Roles, value: &'t Value) -> Option<&'t str> {
    if let Value::Text(name) = value {
        return roles.named(name).map(|_| &**name);
    }
    roles.known(object(value).ok()?)
}

/// The name of the column of `table` that `value` names or is the number of.
fn named<'t>(table: &'t Relation, value: &Value) -> Result<Option<&'t str>, Untold> {
    let mut columns = table.columns().iter();
    let found = if let Value::Text(name) = value {
        columns.find(|column| column.name() == name)
    } else {
        let number = integer(value)?;
        columns.find(|column| i64::from(column.number()) == number)
    };
    Ok(found.map(Column::name))
}
