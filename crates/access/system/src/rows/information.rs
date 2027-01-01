//! What `information_schema` shows of what is declared.

use oleaph_gql::{Need, Sheet, Value};

use super::system::views;
use crate::cell::{Cell as _, NO, YES};
use crate::schema::Schema;
use crate::schema::column::Column;
use crate::schema::constraint::Constraint;
use crate::schema::privilege::{Part, Privilege};
use crate::schema::relation::{Relation, Shape};
use crate::schema::roles::Roles;
use crate::session::Session;

/// The rows of `view`, if anything is known of it.
pub(super) fn rows(
    view: &str,
    schema: &Schema,
    (roles, session): (&Roles, &Session),
) -> Option<Sheet> {
    let database = session.database();
    let constraints = schema.constraints().iter();
    Some(match view {
        "schemata" => {
            let rows = schema.homes().iter().map(|home| {
                [
                    ("catalog_name", database.cell()),
                    ("schema_name", home.name().cell()),
                    ("schema_owner", roles.owner().cell()),
                ]
            });
            rows.collect()
        }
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
            let own = constraints.filter(|one| one.is_of_table());
            let own = own.map(|constraint| constraint.information(database).collect());
            let needs = needed(schema).map(|needed| needed.constraint(database));
            own.chain(needs).collect::<Sheet>()
        }
        "domains" => {
            let domains = schema.domains().iter();
            domains.map(|domain| domain.information(database)).collect()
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
        "sequences" => sequences(schema, database),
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
        "triggers" => {
            let triggers = schema.triggers().iter();
            let searched = schema.searched();
            let rows = triggers.flat_map(|one| one.information(database, searched));
            rows.collect()
        }
        "routines" => {
            let routines = schema.routines().iter();
            routines.map(|one| one.information(database)).collect()
        }
        "parameters" => {
            let routines = schema.routines().iter();
            routines.flat_map(|one| one.parameters(database)).collect()
        }
        "table_privileges" => tabled(schema, roles, database),
        "column_privileges" => columned(schema, roles, database),
        "enabled_roles" => Sheet::from_iter([[("role_name", roles.user().cell())]]),
        "character_sets" => Sheet::from_iter([[
            ("character_set_name", "UTF8".cell()),
            ("character_repertoire", "UCS".cell()),
            ("form_of_use", "UTF8".cell()),
            ("default_collate_catalog", database.cell()),
        ]]),
        _ => return None,
    })
}

fn sequences(schema: &Schema, database: &str) -> Sheet {
    let relations = schema.declared().iter();
    let rows = relations.filter_map(|relation| match relation.shape() {
        Shape::Sequence(sequence) => {
            let names = [
                ("sequence_catalog", database.cell()),
                ("sequence_schema", relation.home().name().cell()),
                ("sequence_name", relation.name().cell()),
            ];
            Some(names.into_iter().chain(sequence.information()))
        }
        Shape::Table(..) | Shape::View(_) | Shape::Kept(..) | Shape::Index(_) => None,
    });
    rows.collect()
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

/// Who may do as `privilege` says with `part` of `table`: whoever it belongs to,
/// if that is who asks, and whoever was granted that.
fn able<'s>(
    table: &Relation,
    (privilege, part): (Privilege, Part<'s>),
    (schema, roles): (&'s Schema, &'s Roles),
) -> impl Iterator<Item = [(&'static str, Value); 4]> {
    let own = (roles.user() == roles.owner()).then(|| (roles.owner(), YES));
    let holders = schema.privileges().holders(table.id()).iter();
    let holders = holders.filter(move |holder| holder.may(privilege, part));
    let holders = holders.map(|holder| (holder.name().unwrap_or("PUBLIC"), NO));
    own.into_iter()
        .chain(holders)
        .map(move |(name, may_grant)| {
            [
                ("grantor", roles.owner().cell()),
                ("grantee", name.cell()),
                ("privilege_type", privilege.word().cell()),
                ("is_grantable", may_grant.cell()),
            ]
        })
}

/// The tables that are declared.
fn declared(schema: &Schema) -> impl Iterator<Item = &Relation> {
    let declared = schema.declared().iter();
    declared.filter(|relation| relation.table().is_some())
}

/// The rows of `table_privileges`.
fn tabled(schema: &Schema, roles: &Roles, database: &str) -> Sheet {
    let each =
        declared(schema).flat_map(|table| Privilege::ALL.map(|privilege| (table, privilege)));
    let rows = each.flat_map(|(table, privilege)| {
        let able = able(table, (privilege, Part::Whole), (schema, roles));
        let hierarchy = match privilege {
            Privilege::Select => YES,
            Privilege::Insert | Privilege::Update | Privilege::Delete => NO,
        };
        able.map(move |able| {
            let place = table.place(database).into_iter();
            let whole = [("with_hierarchy", hierarchy.cell())];
            place.chain(able).chain(whole)
        })
    });
    rows.collect()
}

/// The rows of `column_privileges`: nobody deletes a column of a row.
fn columned(schema: &Schema, roles: &Roles, database: &str) -> Sheet {
    const OF_COLUMNS: [Privilege; 3] = [Privilege::Insert, Privilege::Select, Privilege::Update];
    let columns = declared(schema).flat_map(columns);
    let rows = columns.flat_map(|(table, column)| {
        OF_COLUMNS.into_iter().flat_map(move |privilege| {
            let part = Part::Column(column.name());
            let able = able(table, (privilege, part), (schema, roles));
            able.map(move |able| {
                let place = table.place(database).into_iter();
                place
                    .chain([("column_name", column.name().cell())])
                    .chain(able)
            })
        })
    });
    rows.collect()
}
