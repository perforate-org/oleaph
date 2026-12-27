//! Whether someone may do something with a table.

use oleaph_gql::{Untold, Value};

use super::named::Asked;
use super::{integer, object};
use crate::roles::Roles;
use crate::schema::column::Column;
use crate::schema::privilege::{Part, Privilege};
use crate::schema::relation::{Relation, Shape};
use crate::schema::{Home, Schema};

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
    let table = Some(table)
        .filter(|table| table.home() == Home::Public && matches!(table.shape(), Shape::Table(..)));
    let Some(table) = table.filter(|_| who != roles.owner()) else {
        return Ok(true);
    };
    let part = match column {
        [] => Some(Part::Whole),
        [column, ..] => named(table, column)?.map(Part::Column),
    };
    let holders = schema.privileges().holders(table.id()).iter();
    let holders = holders.filter(|holder| holder.name().is_none_or(|name| name == who));
    let holders: Vec<_> = holders.collect();
    Ok(privileges.any(|privilege| {
        let asked = Privilege::named(privilege).zip(part);
        let may = |which: (_, _)| holders.iter().any(|holder| holder.may(which.0, which.1));
        asked.is_some_and(may)
    }))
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
