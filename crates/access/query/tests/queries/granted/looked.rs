//! Someone who sees what they were granted alone, and which labels they see.

use oleaph_gql::Text;
use oleaph_query::{Glimpse, Queries};
use oleaph_raft::rt::AsyncRuntime as _;
use oleaph_sim::Cluster;
use openraft_rt_sim::SimRuntime;

use super::written::{ask, someone};
use crate::graph::{HERE, cluster};

const MADE: &str = "INSERT (:Person {name: 'Ada'})-[:KNOWS]->(:Person {name: 'Bob'}), \
                    (:Order)-[:LISTS]->(:Order)";

/// What `queries` sees: how many nodes, and the labels of nodes and of edges.
async fn sees(queries: &Queries<'_, Cluster>) -> (usize, Vec<String>, Vec<String>) {
    let all = ask(queries, "MATCH (n) RETURN n").await.unwrap();
    let labels = queries.labels(HERE).await.unwrap();
    (
        all.rows().len(),
        labels.nodes().to_vec(),
        labels.edges().to_vec(),
    )
}

/// The labels of `names`.
fn named<const N: usize>(names: [&str; N]) -> Vec<String> {
    names.map(str::to_owned).to_vec()
}

#[test]
fn what_nobody_granted_is_hidden_from_one_who_sees_what_is_granted() {
    SimRuntime::with_seed(171).block_on(async {
        let cluster = cluster(171).await;
        let trusted = Queries::new(&cluster);
        let _made = ask(&trusted, MADE).await.unwrap();
        let [ada, bob] = [1, 2].map(someone);
        let all = (4, named(["Order", "Person"]), named(["KNOWS", "LISTS"]));
        let nothing = (0, named([]), named([]));
        assert_eq!(sees(&trusted).await, all);
        assert_eq!(sees(&trusted.by(Some(ada))).await, all, "it is open");
        let strict = trusted.granted(ada);
        assert_eq!(
            strict.labels(HERE).await.unwrap().glimpse(),
            Glimpse::Nothing
        );
        assert_eq!(sees(&strict).await, nothing, "nobody said so");
        let tables = "SELECT table_name FROM information_schema.table_privileges";
        let privileges = strict.ask(HERE, Text::sql(tables), &[].into()).await;
        assert!(privileges.unwrap().rows().is_empty());

        // As the console tells an operator to.
        for of in ["NODES", "EDGES"] {
            for may in ["MATCH", "READ"] {
                let what = format!("{may} ON GRAPH CURRENT_GRAPH {of} *");
                let granted = format!("GRANT {what} TO PRINCIPAL '{ada}'");
                let _granted = ask(&trusted, &granted).await.unwrap();
            }
        }
        assert_eq!(sees(&strict).await, all);
        let persons = "MATCH (n:Person) RETURN n.name ORDER BY n.name";
        let told = ask(&strict, persons).await.unwrap();
        assert_eq!(told.rows(), ask(&trusted, persons).await.unwrap().rows());
        assert_eq!(sees(&trusted.granted(bob)).await, nothing);

        let some = "GRANT MATCH ON GRAPH CURRENT_GRAPH NODES Order TO PUBLIC";
        let _granted = ask(&trusted, some).await.unwrap();
        let order = (2, named(["Order"]), named([]));
        assert_eq!(sees(&trusted.granted(bob)).await, order);
        assert_eq!(sees(&trusted.by(None)).await, order);
        let labels = trusted.by(None).labels(HERE).await.unwrap();
        assert_eq!(labels.glimpse(), Glimpse::Something);

        let lists = "GRANT MATCH ON GRAPH CURRENT_GRAPH EDGES LISTS TO PUBLIC";
        let _listed = ask(&trusted, lists).await.unwrap();
        let after = trusted.by(None).labels(HERE).await.unwrap();
        assert_eq!(after.edges(), named(["LISTS"]));
    });
}
