//! Queries that come to pass with reads and writes of keys, as one.

use std::collections::BTreeMap;

use futures_util::future::join;
use oleaph_client::Error::Contended;
use oleaph_client::{Across, Coordinator};
use oleaph_query::{Broken, Queries, Text, Transaction, Unanswered};
use oleaph_raft::rt::AsyncRuntime as _;
use oleaph_sim::Cluster;
use openraft_rt_sim::SimRuntime;

use crate::edits::{ask, change, numbers};
use crate::graph::{HERE, cluster};

const COUNT: &str = "MATCH (n:Person) RETURN count(*) AS n";
const ANOTHER: &str = "INSERT (:Person)";

/// Has `transaction` be asked `text`.
async fn asked(transaction: &mut Transaction<'_, Cluster>, text: &str) {
    let _answer = transaction
        .ask(Text::gql(text), &BTreeMap::new())
        .await
        .unwrap();
}

/// What `keys` and the `queries` come to as one.
async fn made<'a>(
    keys: Across<'a, Cluster>,
    queries: Transaction<'a, Cluster>,
) -> Result<(), Unanswered> {
    queries.commit_with(keys).await
}

/// Whether `came` says that something that was read is no longer so.
const fn is_outrun(came: &Result<(), Unanswered>) -> bool {
    matches!(came, Err(Unanswered::Broken(Broken::Unread(Contended))))
}

/// What the space holds under `key`.
async fn held(cluster: &Cluster, key: &[u8]) -> Option<Vec<u8>> {
    keys(cluster).get(key).await.unwrap()
}

const fn keys(cluster: &Cluster) -> Across<'_, Cluster> {
    Coordinator::new(cluster).begin(HERE)
}

async fn put(cluster: &Cluster, key: &[u8], value: &str) {
    let mut writer = keys(cluster);
    writer.put(key, value).await.unwrap();
    let _done = writer.try_commit().await.unwrap();
}

#[test]
fn keys_and_the_graph_change_together() {
    SimRuntime::with_seed(71).block_on(async {
        let cluster = cluster(71).await;
        for (key, text) in [(&b"a"[..], ANOTHER), (b"b", COUNT)] {
            let mut writer = keys(&cluster);
            writer.put(key, "1").await.unwrap();
            let mut queries = Queries::new(&cluster).begin(HERE);
            asked(&mut queries, text).await;
            assert_eq!(held(&cluster, key).await, None, "{text}");
            made(writer, queries).await.unwrap();
            assert_eq!(held(&cluster, key).await, Some(b"1".to_vec()), "{text}");
            assert_eq!(ask(&cluster, COUNT).await, numbers([1]), "{text}");
        }
        let mut alone = keys(&cluster);
        alone.put(b"c", "1").await.unwrap();
        let unasked = Queries::new(&cluster).begin(HERE);
        made(alone, unasked).await.unwrap();
        assert_eq!(held(&cluster, b"c").await, Some(b"1".to_vec()));
    });
}

#[test]
fn a_key_that_changed_since_it_was_read_keeps_the_graph_as_it_was() {
    SimRuntime::with_seed(72).block_on(async {
        let cluster = cluster(72).await;
        for text in [ANOTHER, COUNT] {
            let mut reader = keys(&cluster);
            let _before = reader.get(b"a").await.unwrap();
            put(&cluster, b"a", text).await;
            let mut queries = Queries::new(&cluster).begin(HERE);
            asked(&mut queries, text).await;
            let came = made(reader, queries).await;
            assert!(is_outrun(&came), "{text}: {came:?}");
        }
        assert_eq!(ask(&cluster, COUNT).await, numbers([0]));
    });
}

/// The shard that holds the key is first read once the graph has changed.
#[test]
fn a_graph_that_changed_since_it_was_read_keeps_keys_as_they_were() {
    SimRuntime::with_seed(73).block_on(async {
        let cluster = cluster(73).await;
        change(&cluster, "INSERT (:Person {name: 'Ann', age: 30})").await;
        for (text, meanwhile) in [
            (COUNT, ANOTHER),
            (
                "MATCH (n {name: 'Ann'}) RETURN n.age AS age",
                "MATCH (n {name: 'Ann'}) SET n.age = 31",
            ),
        ] {
            let mut queries = Queries::new(&cluster).begin(HERE);
            asked(&mut queries, text).await;
            change(&cluster, meanwhile).await;
            let mut writer = keys(&cluster);
            for key in [&b"a"[..], b"z"] {
                assert_eq!(writer.get(key).await.unwrap(), None);
                writer.put(key, "1").await.unwrap();
            }
            let came = made(writer, queries).await;
            assert!(is_outrun(&came), "{text}: {came:?}");
            assert_eq!(held(&cluster, b"a").await, None);
        }
    });
}

/// Each finds nothing by a name that the other is the first to use.
#[test]
fn a_name_that_somebody_uses_since_it_was_looked_for_is_a_change() {
    SimRuntime::with_seed(74).block_on(async {
        let cluster = cluster(74).await;
        let queries = Queries::new(&cluster);
        let mut taken = [queries.begin(HERE), queries.begin(HERE)];
        for transaction in &mut taken {
            let none = "MATCH (s:Seat) RETURN count(*) AS n";
            asked(transaction, none).await;
            asked(transaction, "INSERT (:Seat)").await;
        }
        let [one, other] = taken;
        let came = [one.commit().await, other.commit().await];
        assert!(came.iter().any(is_outrun), "{came:?}");

        let skewed = |sought: &str, added: &str| {
            format!(
                "OPTIONAL MATCH (s:{sought}) RETURN count(s) AS n NEXT INSERT (:{added} {{n: n}})"
            )
        };
        let (left, right) = (skewed("Left", "Right"), skewed("Right", "Left"));
        join(change(&cluster, &left), change(&cluster, &right)).await;
        let numbered = "MATCH (s:Left|Right) RETURN sum(s.n) AS n";
        assert_eq!(ask(&cluster, numbered).await, numbers([1]));
    });
}

/// It tells only whether what was read stood together.
#[test]
fn what_is_verified_changes_nothing() {
    SimRuntime::with_seed(75).block_on(async {
        let cluster = cluster(75).await;
        for (key, stood) in [(&b"a"[..], true), (b"b", false)] {
            let mut reader = keys(&cluster);
            let _before = reader.get(key).await.unwrap();
            reader.put(key, "1").await.unwrap();
            let mut queries = Queries::new(&cluster).begin(HERE);
            asked(&mut queries, ANOTHER).await;
            if !stood {
                put(&cluster, key, "2").await;
            }
            let came = queries.verify_with(reader).await;
            assert_eq!(came.is_ok(), stood, "{came:?}");
            assert_eq!(is_outrun(&came), !stood, "{came:?}");
            let other = (!stood).then(|| b"2".to_vec());
            assert_eq!(held(&cluster, key).await, other);
        }
        assert_eq!(ask(&cluster, COUNT).await, numbers([0]));
    });
}
