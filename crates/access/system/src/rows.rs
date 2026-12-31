//! Which rows each table of the system has.

mod fixed;
mod information;
mod searched;
mod system;
mod views;

pub(crate) use self::fixed::{UTF8, functions};

use leaph_sql::catalog::{Namespace, SystemTable};
use oleaph_gql::Sheet;

use crate::object::Oid;
use crate::schema::Schema;
use crate::schema::roles::Roles;
use crate::session::Session;

/// The database.
pub(crate) const DATABASE: Oid = Oid::new(16_384);

/// The rows of `table`, by what there is and who asks. One that this knows
/// nothing of has none, as if there were nothing of the kind.
pub(crate) fn rows(
    table: &SystemTable,
    schema: &Schema,
    (roles, session): (&Roles, &Session),
) -> Sheet {
    match table.namespace() {
        Namespace::System => {
            let own = system::rows(table.name(), schema, roles);
            let own = own.or_else(|| views::rows(table.name(), schema, (roles, session)));
            own.or_else(|| fixed::rows(table.name(), roles, session))
                .or_else(|| searched::rows(table.name()))
        }
        Namespace::Information => information::rows(table.name(), schema, (roles, session)),
    }
    .unwrap_or_default()
}
