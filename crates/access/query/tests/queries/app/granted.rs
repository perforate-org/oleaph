//! An app that answers for whoever made the call.

use std::collections::BTreeMap;

use oleaph_client::Direct;
use oleaph_crypto::Principal;
use oleaph_query::{Queries, Text, frame};
use oleaph_sim::Cluster;
use oleaph_storage::{Access, Call, Caller, Interpreted};
use openraft_rt_sim::SimRuntime;

use oleaph_raft::rt::AsyncRuntime as _;

use super::{app, asked, call, cluster, market, refused};
use crate::graph::HERE;

/// What asks each engine for whoever made the call.
const FOR_CALLER: [&str; 2] = ["linked for the caller", "carried for the caller"];

/// Asserts that the app tells `caller` what the namespace tells them.
async fn agree(cluster: &Cluster, queries: &Queries<'_, Cluster>, caller: Caller) {
    let none = BTreeMap::new();
    let principal = match &caller {
        Caller::Principal(principal) => Some(principal),
        Caller::Anonymous | Caller::Shard | _ => None,
    };
    for text in [
        "MATCH (n) RETURN COUNT(*) AS n",
        "MATCH (a:Person) RETURN a.name AS name, a.age AS age ORDER BY name",
        "MATCH (a:Person)-[e]->(b) RETURN COUNT(*) AS n, COUNT(b.price) AS priced",
    ] {
        let wanted = queries.read_as(HERE, principal, Text::gql(text), &none);
        let wanted = Interpreted::Replied(frame::answer(&wanted.await.unwrap()).unwrap());
        for procedure in FOR_CALLER {
            let asked = vec![asked(text, &none)];
            let call = Call::app(app(), procedure.into(), Vec::new(), asked);
            let call = call.with_access(Access::Read).by(caller);
            let told = Direct::new(cluster).run_call(HERE, &call).await;
            assert_eq!(
                told.as_ref(),
                Ok(&wanted),
                "{procedure}: {text} of {caller:?}"
            );
        }
    }
}

#[test]
fn an_app_tells_its_caller_what_they_may_see() {
    SimRuntime::with_seed(84).block_on(async {
        let cluster = cluster(84, "read-graph").await;
        let queries = Queries::new(&cluster);
        market(&cluster).await;
        let ann = Principal::from_bytes(&[1]).unwrap();
        let other = Principal::from_bytes(&[2]).unwrap();
        let none = BTreeMap::new();
        let own = format!("GRANT MATCH ON GRAPH CURRENT_GRAPH NODES * TO PRINCIPAL '{ann}'");
        let who = format!("MATCH (a:Person {{name: 'bob'}}) SET a.who = '{other}'");
        let _set = queries.gql(HERE, &who, &none).await.unwrap();
        let named = "GRANT READ ON GRAPH CURRENT_GRAPH NODES Person FOR (p:Person) \
                     WHERE p.who = MSG_CALLER() TO PUBLIC";
        for grant in [
            None,
            Some("GRANT MATCH ON GRAPH CURRENT_GRAPH NODES Person TO PUBLIC"),
            Some("GRANT TRAVERSE ON GRAPH CURRENT_GRAPH EDGES LIKES TO PUBLIC"),
            Some(
                "GRANT MATCH ON GRAPH CURRENT_GRAPH NODES Item FOR (i:Item) \
                 WHERE i.price > 20 TO PUBLIC",
            ),
            Some(named),
            Some(&own),
        ] {
            if let Some(grant) = grant {
                let _granted = queries.gql(HERE, grant, &none).await.unwrap();
            }
            for caller in [
                Caller::Anonymous,
                Caller::Shard,
                Caller::Principal(ann),
                Caller::Principal(other),
            ] {
                agree(&cluster, &queries, caller).await;
            }
        }
        // The app itself sees what the namespace grants it.
        let text = "MATCH (n:Item) RETURN COUNT(*) AS n";
        let whole = queries.read(HERE, Text::gql(text), &none).await.unwrap();
        let whole = Interpreted::Replied(frame::answer(&whole).unwrap());
        for engine in super::ENGINES {
            let told = call(&cluster, engine, vec![asked(text, &none)]).await;
            assert_eq!(told.as_ref(), Ok(&whole), "{engine}");
        }
    });
}

#[test]
fn what_an_app_asks_for_its_caller_changes_nothing() {
    SimRuntime::with_seed(85).block_on(async {
        let cluster = cluster(85, "write-graph").await;
        market(&cluster).await;
        let insert = "INSERT (:Person)";
        for procedure in FOR_CALLER {
            let asked = vec![asked(insert, &BTreeMap::new())];
            let call = Call::app(app(), procedure.into(), Vec::new(), asked);
            let said = refused(Direct::new(&cluster).run_call(HERE, &call).await);
            assert!(!said.is_empty(), "{procedure}");
        }
    });
}
