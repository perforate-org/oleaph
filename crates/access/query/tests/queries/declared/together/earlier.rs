//! Queries of a moment before a table held go by what was there, not by what
//! the table says since.

use std::collections::BTreeMap;

use oleaph_client::{Moment, Snapshot};
use oleaph_gql::{Parsed, Query};
use oleaph_query::{Catalogs, Queries, Text, Value};

use crate::declared::{Asked, over};
use crate::graph::HERE;

#[test]
fn a_table_says_nothing_of_the_moments_before_it() {
    over(405, async |cluster| {
        let asked = Asked(cluster);
        let queries = Queries::new(cluster);
        // An edge that no table would have, to one that nobody can add up, and
        // two with one key.
        let first = "INSERT (a:person {no: 1})-[:knows]->(:dog {no: 'two'}), \
                     (a)-[:knows]->(:person {no: 3}), (a)-[:knows]->(:person {no: 3})";
        asked.writes(first).await;
        let then = Snapshot::now(cluster, HERE).moment();
        for gone in ["(d:dog)", "(d:person {no: 3})"] {
            asked.writes(&format!("MATCH {gone} DETACH DELETE d")).await;
        }
        asked
            .writes("MATCH (a:person) INSERT (a)-[:knows]->(:person {no: 4})")
            .await;
        for table in [
            "CREATE TABLE person (no INTEGER PRIMARY KEY)",
            "CREATE EDGE TABLE knows (FROM person TO person)",
        ] {
            asked.does(table).await;
        }
        for (returned, was, is) in [
            ("count(*)", 2, 1),
            ("count(DISTINCT b.no)", 1, 1),
            ("sum(b.no)", 6, 4),
        ] {
            // From who is named on, so that the dog is met on the way.
            let hop = "(a:person)-[:knows]->(b:person)";
            let text = format!("MATCH {hop} WHERE a.no = 1 RETURN {returned}");
            let (given, query) = (BTreeMap::new(), || Text::gql(text.clone()));
            let earlier = queries.read_at((HERE, then), query(), &given).await;
            let now = queries.read(HERE, query(), &given).await;
            for (told, wanted) in [(earlier, was), (now, is)] {
                let told = told.unwrap();
                let number = told.rows()[0][0].as_i128();
                assert_eq!(number, Some(wanted), "{text}");
            }
        }
        let none = "MATCH (:person)-[:knows]->(b) WHERE NOT b IS LABELED person RETURN count(*)";
        assert_eq!(asked.gql(none).await, [[Value::Int64(0)]]);
    });
}

#[test]
fn a_query_goes_by_a_table_once_it_is_declared() {
    over(406, async |cluster| {
        let asked = Asked(cluster);
        asked
            .writes("INSERT (:person {no: 1})-[:knows]->(:person {no: 2})")
            .await;
        for table in [
            "CREATE TABLE person (no INTEGER PRIMARY KEY)",
            "CREATE EDGE TABLE knows (FROM person TO person)",
        ] {
            asked.does(table).await;
        }
        let catalog = Catalogs::new(cluster).read(HERE).await.unwrap();
        let text = Text::gql("MATCH (:person)-[:knows]->(b:person) RETURN count(*)".to_owned());
        let parsed = Parsed::of(&text).unwrap();
        let query = Query::new(&parsed, &catalog, &BTreeMap::new()).unwrap();
        assert!(query.heeds(), "every edge leads to a person");
        let graph = Moment::at(cluster, HERE, Snapshot::now(cluster, HERE).moment());
        let found = query.spread(&graph).await.unwrap();
        assert!(query.is_sure(found.mark()), "the graph says so");
    });
}
