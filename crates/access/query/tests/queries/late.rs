//! Queries by names that are given numbers as they are asked, and queries
//! that have no answer.

use std::collections::BTreeMap;

use oleaph_query::{Named, Queries, Unanswered, Unfit, Value};
use oleaph_raft::rt::AsyncRuntime as _;
use openraft_rt_sim::SimRuntime;

use crate::graph::{HERE, Node, add, cluster, learn, name};

#[test]
fn a_node_is_shown_with_what_it_keeps_by_names_learned_since() {
    SimRuntime::with_seed(15).block_on(async {
        let cluster = cluster(15).await;
        let queries = Queries::new(&cluster);
        let late = || async {
            let parameters = BTreeMap::new();
            let answer = queries.gql(HERE, "MATCH (n:Late) RETURN n", &parameters);
            answer.await.unwrap().rows().to_vec()
        };
        assert!(late().await.is_empty(), "nobody has the label yet");
        let names = [
            Named::NodeLabel(name("Late")),
            Named::Property(name("name")),
        ];
        let catalog = learn(&cluster, &names).await;
        let node = Node {
            labels: vec!["Late"],
            properties: BTreeMap::from([("name", Value::Text("Eve".to_owned()))]),
        };
        let added = add(&cluster, &catalog, &[node], &[]).await;
        let record = |fields: Vec<(&str, Value)>| {
            let fields = fields.into_iter();
            Value::Record(fields.map(|(name, held)| (name.to_owned(), held)).collect())
        };
        let shown = record(vec![
            ("id", Value::Uint64(added[0].to_bits())),
            ("labels", Value::List(vec![Value::Text("Late".to_owned())])),
            (
                "properties",
                record(vec![("name", Value::Text("Eve".to_owned()))]),
            ),
        ]);
        assert_eq!(late().await, [vec![shown]]);
    });
}

#[test]
fn a_query_that_cannot_be_asked_is_unfit() {
    SimRuntime::with_seed(16).block_on(async {
        let cluster = cluster(16).await;
        let queries = Queries::new(&cluster);
        for text in ["MATCH (n", "RETURN $x AS x"] {
            let answer = queries.gql(HERE, text, &BTreeMap::new()).await;
            assert!(
                matches!(
                    answer,
                    Err(Unanswered::Unfit(Unfit::Invalid(_) | Unfit::Refused(_)))
                ),
                "{text}: {answer:?}"
            );
        }
    });
}
