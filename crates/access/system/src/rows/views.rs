//! What the views of `pg_catalog` show of what is declared, and of the
//! connection.

use oleaph_gql::{Openness, Sheet, Value};

use super::DATABASE;
use super::system::{company, views};
use crate::cell::Cell as _;
use crate::said::Naming;
use crate::schema::Schema;
use crate::schema::index::Index;
use crate::schema::relation::{Relation, Shape};
use crate::schema::roles::{OWNER, Roles};
use crate::session::Session;

/// The row of `pg_matviews` for `relation`, if it has one.
fn kept(relation: &Relation, schema: &Schema, roles: &Roles) -> Option<[(&'static str, Value); 6]> {
    let Shape::Kept(_, _, view, openness) = relation.shape() else {
        return None;
    };
    let (indexes, _) = company(relation, schema);
    Some([
        ("schemaname", relation.home().name().cell()),
        ("matviewname", relation.name().cell()),
        ("matviewowner", roles.owner().cell()),
        ("hasindexes", indexes.cell()),
        ("ispopulated", (*openness != Openness::Blank).cell()),
        ("definition", view.definition().cell()),
    ])
}

/// The rows of `view`, if it is one of these.
pub(super) fn rows(
    view: &str,
    schema: &Schema,
    (roles, session): (&Roles, &Session),
) -> Option<Sheet> {
    Some(match view {
        "pg_tables" => {
            let tables = schema.relations();
            let tables = tables.filter(|table| matches!(table.shape(), Shape::Table(..)));
            tables.map(|table| tabled(table, schema, roles)).collect()
        }
        "pg_indexes" => {
            let indexes = indexes(schema);
            let rows = indexes.map(|(relation, index, table)| {
                [
                    ("schemaname", relation.home().name().cell()),
                    ("tablename", table.cell()),
                    ("indexname", relation.name().cell()),
                    (
                        "indexdef",
                        index
                            .definition(relation.name(), Naming::Whole, schema.searched())
                            .cell(),
                    ),
                ]
            });
            rows.collect()
        }
        "pg_stat_user_indexes" => {
            let indexes = indexes(schema);
            let rows = indexes.map(|(relation, index, table)| {
                [
                    ("relid", index.table().cell()),
                    ("indexrelid", relation.id().cell()),
                    ("schemaname", relation.home().name().cell()),
                    ("relname", table.cell()),
                    ("indexrelname", relation.name().cell()),
                ]
            });
            rows.collect()
        }
        "pg_statio_all_tables" => counted(schema.relations()),
        "pg_stat_user_tables" | "pg_statio_user_tables" => counted(schema.declared().iter()),
        "pg_sequences" => {
            let relations = schema.declared().iter();
            let rows = relations.filter_map(|relation| match relation.shape() {
                Shape::Sequence(sequence) => {
                    let names = [
                        ("schemaname", relation.home().name().cell()),
                        ("sequencename", relation.name().cell()),
                        ("sequenceowner", roles.owner().cell()),
                    ];
                    Some(names.into_iter().chain(sequence.told()))
                }
                Shape::Table(..) | Shape::View(_) | Shape::Kept(..) | Shape::Index(_) => None,
            });
            rows.collect()
        }
        "pg_views" => {
            let rows = views(schema.relations()).map(|(relation, shown)| {
                [
                    ("schemaname", relation.home().name().cell()),
                    ("viewname", relation.name().cell()),
                    ("viewowner", roles.owner().cell()),
                    ("definition", shown.definition().cell()),
                ]
            });
            rows.collect()
        }
        "pg_matviews" => {
            let relations = schema.declared().iter();
            let rows = relations.filter_map(|relation| kept(relation, schema, roles));
            rows.collect()
        }
        "pg_policies" => {
            let policies = schema.privileges().policies();
            let rows = policies.map(|(table, policy)| {
                let table = schema.relation(table);
                let home = table.map(|table| table.home().name());
                let place = [
                    ("schemaname", home.cell()),
                    ("tablename", table.map(Relation::name).cell()),
                ];
                place.into_iter().chain(policy.told())
            });
            rows.collect()
        }
        "pg_stat_activity" => {
            let user = roles.user();
            let row = session.active((roles.named(user), user));
            let row = row.map(|row| row.into_iter().chain([("datid", DATABASE.cell())]));
            row.into_iter().collect()
        }
        "pg_settings" => session.settings().map(set).collect(),
        _ => return None,
    })
}

/// Each index, with the name of its table.
fn indexes(schema: &Schema) -> impl Iterator<Item = (&Relation, &Index, &str)> {
    let relations = schema.declared().iter();
    relations.filter_map(|relation| match relation.shape() {
        Shape::Index(index) => {
            let table = schema.relation(index.table())?;
            Some((relation, index.as_ref(), table.name()))
        }
        Shape::Table(..) | Shape::View(_) | Shape::Kept(..) | Shape::Sequence(_) => None,
    })
}

/// The row of `pg_tables` for `table`.
fn tabled(table: &Relation, schema: &Schema, roles: &Roles) -> [(&'static str, Value); 7] {
    let (indexes, among) = company(table, schema);
    let row = table.row(OWNER, indexes, among);
    let of = |name: &str| {
        let mut row = row.iter();
        let found = row.find(|(column, _)| *column == name);
        found.map_or(Value::Null, |(_, value)| value.clone())
    };
    [
        ("schemaname", table.home().name().cell()),
        ("tablename", table.name().cell()),
        ("tableowner", roles.owner().cell()),
        ("hasindexes", of("relhasindex")),
        ("hasrules", of("relhasrules")),
        ("hastriggers", of("relhastriggers")),
        (
            "rowsecurity",
            schema.privileges().is_secured(table.id()).cell(),
        ),
    ]
}

/// The tables among `relations`, as what counts how they are used has them.
/// Nobody counts, so that is all.
fn counted<'s>(relations: impl Iterator<Item = &'s Relation>) -> Sheet {
    let tables = relations.filter(|relation| relation.types().is_some());
    let rows = tables.map(|table| -> [(&'static str, Value); 3] {
        let id = table.id();
        [
            ("relid", id.cell()),
            ("schemaname", table.home().name().cell()),
            ("relname", table.name().cell()),
        ]
    });
    rows.collect()
}

/// The row of `pg_settings` for what `name` is set to.
fn set((name, value): (&str, &str)) -> [(&'static str, Value); 8] {
    [
        ("name", name.cell()),
        ("setting", value.cell()),
        ("context", "user".cell()),
        ("vartype", "string".cell()),
        ("source", "default".cell()),
        ("boot_val", value.cell()),
        ("reset_val", value.cell()),
        ("pending_restart", false.cell()),
    ]
}
