//! What `information_schema` shows of what is declared.

use oleaph_gql::{Need, Sheet, Value};

use super::system::views;
use crate::cell::{Cell as _, NO, YES};
use crate::schema::column::Column;
use crate::schema::constraint::Constraint;
use crate::schema::relation::{Relation, Shape};
use crate::schema::{Home, Schema};
use crate::session::Session;

/// What an owner may do with a table.
const PRIVILEGES: [&str; 4] = ["SELECT", "INSERT", "UPDATE", "DELETE"];

/// The rows of `view`, if anything is known of it.
pub(super) fn rows(view: &str, schema: &Schema, session: &Session) -> Option<Sheet> {
    let database = session.database();
    let constraints = schema.constraints().iter();
    Some(match view {
        "schemata" => Home::ALL
            .map(|home| {
                [
                    ("catalog_name", database.cell()),
                    ("schema_name", home.name().cell()),
                    ("schema_owner", session.user().cell()),
                ]
            })
            .into_iter()
            .collect(),
        "tables" => {
            let relations = schema.relations();
            let rows = relations.filter_map(|relation| relation.information(database));
            rows.collect()
        }
        "columns" => {
            let columns = schema.relations().flat_map(columns);
            let rows = columns.map(|(relation, column)| {
                let place = relation.place(database).into_iter();
                let is_view = matches!(relation.shape(), Shape::View(_));
                let updatable = if is_view { NO } else { YES };
                let own = column.information(database).into_iter();
                place.chain(own).chain([("is_updatable", updatable.cell())])
            });
            rows.collect()
        }
        "table_constraints" => {
            let own = constraints.map(|constraint| constraint.information(database).collect());
            let needs = needed(schema).map(|needed| needed.constraint(database));
            own.chain(needs).collect::<Sheet>()
        }
        "check_constraints" => {
            let needs = needed(schema).map(|needed| needed.check(database));
            let own = constraints.filter_map(|one| one.check(database));
            let own = own.map(Iterator::collect::<Vec<_>>);
            own.chain(needs.map(Iterator::collect)).collect()
        }
        "key_column_usage" => constraints.flat_map(|one| one.key(database)).collect(),
        "constraint_column_usage" => constraints.flat_map(|one| one.usage(database)).collect(),
        "constraint_table_usage" => {
            let uses = constraints.filter_map(|one| one.uses(database));
            uses.collect()
        }
        "referential_constraints" => {
            let references = constraints.filter_map(|one: &Constraint| one.reference(database));
            references.collect()
        }
        "sequences" => {
            let relations = schema.declared().iter();
            let rows = relations.filter_map(|relation| match relation.shape() {
                Shape::Sequence(sequence) => {
                    let names = [
                        ("sequence_catalog", database.cell()),
                        ("sequence_schema", Home::Public.name().cell()),
                        ("sequence_name", relation.name().cell()),
                    ];
                    Some(names.into_iter().chain(sequence.information()))
                }
                Shape::Table(..) | Shape::View(_) | Shape::Index(_) => None,
            });
            rows.collect()
        }
        "views" => {
            let relations = schema.relations();
            let rows = views(relations).map(|(relation, shown)| {
                let place = relation.place(database).into_iter();
                place.chain([
                    ("view_definition", shown.definition().cell()),
                    ("check_option", "NONE".cell()),
                    ("is_updatable", NO.cell()),
                    ("is_insertable_into", NO.cell()),
                    ("is_trigger_updatable", NO.cell()),
                    ("is_trigger_deletable", NO.cell()),
                    ("is_trigger_insertable_into", NO.cell()),
                ])
            });
            rows.collect()
        }
        "table_privileges" => privileges(schema, session),
        "enabled_roles" => Sheet::from_iter([[("role_name", session.user().cell())]]),
        "character_sets" => Sheet::from_iter([[
            ("character_set_name", "UTF8".cell()),
            ("character_repertoire", "UCS".cell()),
            ("form_of_use", "UTF8".cell()),
            ("default_collate_catalog", database.cell()),
        ]]),
        _ => return None,
    })
}

/// The columns of `relation`, if it is a table.
fn columns(relation: &Relation) -> impl Iterator<Item = (&Relation, &Column)> {
    let columns = relation.table().map(|_| relation.columns());
    let columns = columns.into_iter().flatten();
    columns.map(move |column| (relation, column))
}

/// A column that has a value in each row, which is told as a constraint too.
#[derive(Debug)]
struct Needed<'s> {
    table: &'s Relation,
    column: &'s Column,
}

/// All of them.
fn needed(schema: &Schema) -> impl Iterator<Item = Needed<'_>> {
    let columns = schema.declared().iter().flat_map(columns);
    let needed = columns.filter(|(_, column)| column.need() == Need::Required);
    needed.map(|(table, column)| Needed { table, column })
}

impl Needed<'_> {
    fn place(&self, database: &str) -> [(&'static str, Value); 3] {
        let (home, table) = (self.table.home().oid().get(), self.table.id().get());
        let name = format!("{home}_{table}_{}_not_null", self.column.number());
        [
            ("constraint_catalog", database.cell()),
            ("constraint_schema", self.table.home().name().cell()),
            ("constraint_name", name.cell()),
        ]
    }

    /// Its row of `table_constraints`.
    fn constraint(&self, database: &str) -> Vec<(&'static str, Value)> {
        let place = self.place(database).into_iter();
        let place = place.chain(self.table.place(database));
        let row = place.chain([
            ("constraint_type", "CHECK".cell()),
            ("is_deferrable", NO.cell()),
            ("initially_deferred", NO.cell()),
            ("enforced", YES.cell()),
        ]);
        row.collect()
    }

    /// Its row of `check_constraints`.
    fn check(&self, database: &str) -> impl Iterator<Item = (&'static str, Value)> + use<> {
        let says = format!("{} IS NOT NULL", self.column.name());
        let place = self.place(database).into_iter();
        place.chain([("check_clause", says.cell())])
    }
}

/// The rows of `table_privileges`: whoever asks may do all.
fn privileges(schema: &Schema, session: &Session) -> Sheet {
    let tables = schema.declared().iter();
    let tables = tables.filter(|relation| relation.table().is_some());
    let rows = tables.flat_map(|table| {
        PRIVILEGES.map(|privilege| {
            let place = table.place(session.database()).into_iter();
            place.chain([
                ("grantor", session.user().cell()),
                ("grantee", session.user().cell()),
                ("privilege_type", privilege.cell()),
                ("is_grantable", YES.cell()),
                (
                    "with_hierarchy",
                    if privilege == "SELECT" { YES } else { NO }.cell(),
                ),
            ])
        })
    });
    rows.collect()
}
