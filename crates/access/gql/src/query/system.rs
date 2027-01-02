//! A query of the system's tables, whose rows are made while it runs.

mod held;

use std::convert::Infallible;
use std::sync::Arc;

use self::held::Held;
use super::Found;
use super::answer::{Answer, Answered};
use crate::catalog::system::{Lore, names};
use crate::plan::SystemQuery;
use crate::run::{Broken, Run};

/// The answer to `query`, by what `lore` knows.
///
/// # Errors
///
/// [`Broken`], though never because something was not read.
pub async fn tell(query: &SystemQuery, lore: Arc<dyn Lore>) -> Result<Answer, Broken<Infallible>> {
    let graph = Held::new(Arc::clone(&lore));
    let run = Run::of_system(&graph, lore).given(query.given().clone());
    let mut found = Found::of(query.plan(), query.columns(), run).await?;
    match found.answer(names()).await? {
        Answered::Named(answer) | Answered::Numbered(answer) => Ok(answer),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::Arc;

    use futures_util::FutureExt as _;
    use lara_graph::{NodeId, NodeLabel};
    use leaph_gql::Value;
    use leaph_gql::postgres::CatalogFunction;
    use leaph_sql::catalog::SystemTable;
    use oleaph_codec::Order;
    use oleaph_graph::{GlobalVertexId, NodeLabels, Vgp};

    use super::held::Held;
    use super::tell;
    use crate::catalog::Catalog;
    use crate::catalog::name::Name;
    use crate::catalog::system::{Lore, Missed, Sheet, System, Untold, names};
    use crate::parsed::text::Text;
    use crate::run::graph::{Graph as _, Page};
    use crate::{Answer, Parsed, Query, ResultColumn, Unfit};

    /// Two schemas, and three tables that are in them or in none.
    #[derive(Debug)]
    struct Shop;

    const SCHEMAS: [(i32, &str); 2] = [(1, "public"), (2, "other")];
    const TABLES: [(i32, Option<&str>, i32); 3] =
        [(7, Some("person"), 1), (8, Some("city"), 2), (9, None, 5)];

    fn text(text: &str) -> Value {
        Value::Text(text.to_owned())
    }

    impl Lore for Shop {
        fn rows(&self, table: &SystemTable) -> Sheet {
            match table.label().as_str() {
                "pg_catalog.pg_namespace" => SCHEMAS
                    .map(|(oid, name)| [("oid", Value::Int32(oid)), ("nspname", text(name))])
                    .into_iter()
                    .collect(),
                "pg_catalog.pg_class" => TABLES
                    .map(|(oid, name, schema)| {
                        [
                            ("oid", Value::Int32(oid)),
                            ("relname", name.map_or(Value::Null, text)),
                            ("relnamespace", Value::Int32(schema)),
                        ]
                    })
                    .into_iter()
                    .collect(),
                _ => Sheet::default(),
            }
        }

        fn tell(&self, _: CatalogFunction, arguments: &[Value]) -> Result<Value, Untold> {
            Ok(arguments
                .first()
                .map_or(Value::Null, |first| Value::Bool(*first == Value::Int32(7))))
        }
    }

    /// The answer to `asked`, in SQL.
    fn told(asked: &str) -> Answer {
        let parsed = Parsed::of(&Text::sql(asked)).unwrap();
        let query = Query::new(&parsed, &Catalog::default(), &BTreeMap::new());
        let Err(Unfit::System(query)) = query else {
            panic!("{asked}: {query:?} is not for the system");
        };
        let told = tell(&query, Arc::new(Shop)).now_or_never().unwrap();
        told.unwrap()
    }

    /// The rows of the answer to `asked`, in SQL.
    fn rows(asked: &str) -> Vec<Vec<Value>> {
        told(asked).rows().to_vec()
    }

    #[test]
    fn an_answer_says_what_its_columns_are_called() {
        let answer = told("SELECT oid, relname AS called FROM pg_class");
        let names = answer.columns().iter().map(ResultColumn::name);
        assert!(names.eq(["oid", "called"]), "{answer:?}");
    }

    #[test]
    fn the_rows_are_those_that_the_lore_has() {
        let named = "SELECT oid, relname FROM pg_class ORDER BY oid DESC";
        assert_eq!(
            rows(named),
            [
                [Value::Int32(9), Value::Null],
                [Value::Int32(8), text("city")],
                [Value::Int32(7), text("person")],
            ]
        );
        // One of the tables alone is read.
        let schemas = "SELECT nspname FROM pg_namespace ORDER BY nspname";
        assert_eq!(rows(schemas), [[text("other")], [text("public")]]);
        let none = "SELECT count(*) FROM pg_index";
        assert_eq!(rows(none), [[Value::Int64(0)]]);
    }

    #[test]
    fn one_is_found_by_what_it_is_sought_by() {
        for (condition, found) in [
            ("oid = 8", vec![8]),
            ("relname = 'person'", vec![7]),
            ("relname IS NULL", vec![9]),
            ("oid > 7", vec![8, 9]),
            ("oid = 1", vec![]),
        ] {
            let query = format!("SELECT oid FROM pg_class WHERE {condition} ORDER BY oid");
            let found: Vec<_> = found.into_iter().map(|oid| [Value::Int32(oid)]).collect();
            assert_eq!(rows(&query), found, "{condition}");
        }
        let joined = "SELECT c.relname, n.nspname FROM pg_class c \
                      LEFT JOIN pg_namespace n ON n.oid = c.relnamespace ORDER BY c.oid";
        assert_eq!(
            rows(joined),
            [
                [text("person"), text("public")],
                [text("city"), text("other")],
                [Value::Null, Value::Null],
            ]
        );
    }

    #[test]
    fn the_first_and_last_ones_are_found_in_order() {
        for (order, first) in [("", 7), (" DESC", 9)] {
            let query = format!("SELECT oid FROM pg_class ORDER BY oid{order} LIMIT 1");
            assert_eq!(rows(&query), [[Value::Int32(first)]], "{order}");
        }
    }

    #[test]
    fn many_become_one_in_the_order_that_was_asked_for() {
        for (order, all) in [("oid", "person,city"), ("relname", "city,person")] {
            let query = format!("SELECT string_agg(relname, ',' ORDER BY {order}) FROM pg_class");
            assert_eq!(rows(&query), [[text(all)]], "{order}");
        }
    }

    #[test]
    fn a_function_is_what_the_lore_says() {
        let visible = "SELECT pg_table_is_visible(oid) FROM pg_class ORDER BY oid";
        assert_eq!(
            rows(visible),
            [true, false, false].map(|is_seven| [Value::Bool(is_seven)])
        );
    }

    /// The label of the rows of `pg_class`.
    fn classes() -> NodeLabel {
        let name = Name::new("pg_catalog.pg_class").unwrap();
        names().node_label(&name).unwrap()
    }

    #[test]
    fn a_row_carries_the_label_of_its_table() {
        let held = Held::new(Arc::new(Shop));
        let label = classes();
        let rows = held.vertices(Some(label)).now_or_never().unwrap().unwrap();
        assert_eq!(rows.len(), TABLES.len());
        let none = GlobalVertexId::new(rows[0].vgp(), NodeId::new(3));
        let asks = [rows[2], none].map(NodeLabels::new);
        let labels = held.read(&asks).now_or_never().unwrap().unwrap();
        assert_eq!(labels, [Ok(vec![label]), Ok(vec![])]);
    }

    #[test]
    fn a_page_of_an_index_begins_at_either_end() {
        let held = Held::new(Arc::new(Shop));
        let is_of_oids = |stretch: &&crate::Stretch| {
            let entries = held.listing(std::slice::from_ref(*stretch));
            let entries = entries.now_or_never().unwrap().unwrap().entries;
            System::get().indexed_in(stretch) == Some(classes()) && entries[0].len() == 3
        };
        let indexes = names().each_index();
        let stretches: Vec<_> = indexes
            .flat_map(|(id, _)| names().stretches(id, &[]))
            .collect();
        let mut stretches = stretches.iter().map(|(_, stretch)| stretch);
        let stretch = stretches.find(is_of_oids).unwrap();
        let page = |order, most| Page {
            partition: Vgp::new(0),
            stretch: stretch.clone(),
            order,
            most,
        };
        let pages = [
            page(Order::Ascending, 9),
            page(Order::Ascending, 2),
            page(Order::Descending, 1),
        ];
        let read = held.paged(&pages).now_or_never().unwrap().unwrap();
        let [all, first, last] = &*read else {
            panic!("{read:?}");
        };
        assert_eq!(first.entries, all.entries[..2]);
        assert_eq!(last.entries, all.entries[2..]);
        assert_eq!([all.entries.len(), last.entries.len()], [3, 1]);
        assert!(read.iter().all(|found| found.mark == names().mark()));
    }

    #[test]
    fn what_is_missing_is_told_by_what_it_would_be() {
        for (missed, told) in [
            (Missed::Relation, "relation \"x\" does not exist"),
            (Missed::Type, "type \"x\" does not exist"),
            (Missed::Schema, "schema \"x\" does not exist"),
            (Missed::Function, "function \"x\" does not exist"),
            (Missed::Among, "more than one function named \"x\""),
            (Missed::Opening, "expected a left parenthesis"),
            (Missed::Closing, "expected a right parenthesis"),
            (
                Missed::Setting,
                "unrecognized configuration parameter \"x\"",
            ),
        ] {
            assert_eq!(Untold::Missing(missed, "x".to_owned()).to_string(), told);
        }
    }
}
