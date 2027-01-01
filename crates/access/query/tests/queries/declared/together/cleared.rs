//! At what pace what is left of a table goes.

use std::sync::Mutex;
use std::time::Duration;

use oleaph_client::{Call, Reply, Shards};
use oleaph_meta::Assurance;
use oleaph_query::Queries;
use oleaph_shard::{Shard, ShardId, SpaceId};
use oleaph_sim::Cluster;
use oleaph_storage::{Deadline, TxnId};

use super::super::{Asked, held, over};
use super::Within;
use crate::graph::HERE;

/// A cluster, and how long whoever asks it waits each time.
struct Waited<'c> {
    cluster: &'c Cluster,
    pauses: Mutex<Vec<Duration>>,
}

impl Shards for Waited<'_> {
    fn locate(&self, space: SpaceId, key: &[u8]) -> Option<ShardId> {
        self.cluster.locate(space, key)
    }

    fn located(&self, space: SpaceId, key: &[u8]) -> Option<Shard> {
        self.cluster.located(space, key)
    }

    fn assurance(&self, space: SpaceId) -> Option<Assurance> {
        self.cluster.assurance(space)
    }

    async fn refresh(&self) -> Vec<Shard> {
        self.cluster.refresh().await
    }

    async fn call(&self, shard: ShardId, call: Call) -> Option<Reply> {
        self.cluster.call(shard, call).await
    }

    fn now(&self) -> Deadline {
        self.cluster.now()
    }

    async fn pause(&self, length: Duration) {
        self.pauses.lock().unwrap().push(length);
        self.cluster.pause(length).await;
    }

    fn next_txn(&self) -> TxnId {
        self.cluster.next_txn()
    }
}

/// So that the shards keep what they held for long enough for those who read on
/// at a moment before, however many rows there were.
#[test]
fn a_shard_rests_after_what_it_clears_away() {
    over(802, async |cluster| {
        let asked = Asked::of(cluster);
        for statement in [
            "CREATE TABLE person (id INT PRIMARY KEY)",
            "INSERT INTO person SELECT n FROM generate_series(1, 5000) AS g(n)",
            "TRUNCATE person",
        ] {
            asked.does(statement).await;
        }
        // Whoever empties it clears away 4,096 itself.
        assert_eq!(held(cluster).await, 904);
        let waited = Waited {
            cluster,
            pauses: Mutex::new(Vec::new()),
        };
        Queries::new(&waited).clear_away(HERE).await.unwrap();
        assert_eq!(held(cluster).await, 0);
        let pauses = waited.pauses.into_inner().unwrap();
        // Of each row 0.1 ms.
        let rested: Duration = pauses.iter().sum();
        assert!(rested >= Duration::from_micros(90_400), "{pauses:?}");
    });
}

/// The edges of a vertex go before it does, and each of them is a row as well.
#[test]
fn a_shard_rests_after_the_edges_of_what_it_clears_away_too() {
    over(803, async |cluster| {
        let asked = Asked::of(cluster);
        for statement in [
            "CREATE TABLE person (id INT PRIMARY KEY)",
            "CREATE EDGE TABLE knows (FROM person TO person)",
            "INSERT INTO person SELECT n FROM generate_series(1, 5000) AS g(n)",
            "INSERT INTO knows (src, dst) SELECT n, n + 1 FROM generate_series(1, 4999) AS g(n)",
            "TRUNCATE person, knows",
        ] {
            asked.does(statement).await;
        }
        let left = held(cluster).await;
        assert!(left > 500, "{left}");
        let waited = Waited {
            cluster,
            pauses: Mutex::new(Vec::new()),
        };
        Queries::new(&waited).clear_away(HERE).await.unwrap();
        assert_eq!(held(cluster).await, 0);
        let pauses = waited.pauses.into_inner().unwrap();
        // No vertex has more than two, one of which may have gone with the other end.
        let rested: Duration = pauses.iter().sum();
        let rows = u32::try_from(left + left / 2).unwrap();
        assert!(rested >= Duration::from_micros(100) * rows, "{pauses:?}");
    });
}

#[test]
fn a_table_that_is_made_and_dropped_at_once_leaves_what_is_left_of_others() {
    over(804, async |cluster| {
        let asked = Asked::of(cluster);
        for statement in [
            "CREATE TABLE person (id INT PRIMARY KEY)",
            "INSERT INTO person SELECT n FROM generate_series(1, 5000) AS g(n)",
            "TRUNCATE person",
        ] {
            asked.does(statement).await;
        }
        assert_eq!(held(cluster).await, 904);
        let queries = Queries::new(cluster);
        let mut within = Within::new(&queries);
        let both = ["CREATE TABLE own (id INT PRIMARY KEY)", "DROP TABLE own"];
        within.does(&both).await;
        within.commit().await;
        queries.clear_away(HERE).await.unwrap();
        assert_eq!(held(cluster).await, 0);
    });
}
