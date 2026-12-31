//! Queries by names that are given numbers as they are asked, and queries
//! that have no answer.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};

use oleaph_client::{Call, Error, Reply, Shards, Snapshot};
use oleaph_meta::Assurance;
use oleaph_query::{Named, Queries, Text, Unanswered, Unfit, Ungranted, Value};
use oleaph_raft::rt::AsyncRuntime as _;
use oleaph_shard::{Shard, ShardId, SpaceId};
use oleaph_sim::Cluster;
use oleaph_storage::{Deadline, TxnId, Unsettled};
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
fn a_moment_is_shown_by_names_learned_since_someone_looked() {
    SimRuntime::with_seed(17).block_on(async {
        let cluster = cluster(17).await;
        let queries = Queries::new(&cluster);
        let given = BTreeMap::new();
        let late = || async {
            let then = Snapshot::now(&cluster, HERE).moment();
            let text = Text::gql("MATCH (n:Late) RETURN COUNT(*) AS count");
            let answer = queries.read_at((HERE, then), text, &given).await;
            answer.unwrap().rows().to_vec()
        };
        assert_eq!(late().await, [[Value::Int64(0)]]);
        // Someone else gives the label its number.
        let other = Queries::new(&cluster);
        let insert = other.gql(HERE, "INSERT (:Late)", &given).await;
        assert!(insert.is_ok(), "{insert:?}");
        assert_eq!(late().await, [[Value::Int64(1)]]);
    });
}

/// A cluster as it is reached by one who takes so long to ask about the first
/// moment that the shards forgot it.
struct Slow<'cluster> {
    cluster: &'cluster Cluster,
    /// How many moments it asked about.
    moments: AtomicUsize,
}

impl Shards for Slow<'_> {
    fn locate(&self, space: SpaceId, key: &[u8]) -> Option<ShardId> {
        self.cluster.locate(space, key)
    }

    fn located(&self, space: SpaceId, key: &[u8]) -> Option<Shard> {
        self.cluster.located(space, key)
    }

    fn assurance(&self, _: SpaceId) -> Option<Assurance> {
        // Of what a committee keeps, whoever asks runs the queries.
        Some(Assurance::Bft)
    }

    async fn refresh(&self) -> Vec<Shard> {
        self.cluster.refresh().await
    }

    async fn call(&self, shard: ShardId, call: Call) -> Option<Reply> {
        if self.moments.load(Ordering::Relaxed) < 2 {
            return Some(Reply::Unsettled(Unsettled::Forgotten));
        }
        self.cluster.call(shard, call).await
    }

    fn now(&self) -> Deadline {
        let _before = self.moments.fetch_add(1, Ordering::Relaxed);
        self.cluster.now()
    }

    fn next_txn(&self) -> TxnId {
        self.cluster.next_txn()
    }
}

#[test]
fn a_query_of_now_is_asked_again_once_its_moment_is_forgotten() {
    SimRuntime::with_seed(18).block_on(async {
        let cluster = cluster(18).await;
        let none = BTreeMap::new();
        let people = "INSERT (:Person)";
        let _made = Queries::new(&cluster).gql(HERE, people, &none).await;
        let slow = Slow {
            cluster: &cluster,
            moments: AtomicUsize::new(0),
        };
        let count = Text::gql("MATCH (n) RETURN count(*) AS n");
        let told = Queries::new(&slow).read(HERE, count.clone(), &none).await;
        assert_eq!(told.unwrap().rows(), [[Value::Int64(1)]]);
        assert_eq!(slow.moments.swap(0, Ordering::Relaxed), 2, "asked again");
        let public = Queries::new(&slow).by(None);
        let shown = public.read(HERE, count, &none).await;
        assert_eq!(shown.unwrap().rows(), [[Value::Int64(1)]]);
        assert_eq!(slow.moments.swap(0, Ordering::Relaxed), 2, "asked again");

        // One that is given is not traded for another.
        let then = (HERE, cluster.now());
        let nodes = Text::gql("MATCH (n) RETURN n");
        let lost = public.read_at(then, nodes, &none).await;
        assert!(
            matches!(
                lost,
                Err(Unanswered::Ungranted(Ungranted::Client(Error::Unsettled(
                    _
                ))))
            ),
            "{lost:?}"
        );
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
