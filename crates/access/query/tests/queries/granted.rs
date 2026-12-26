//! Who sees what of the graph, as it is granted and revoked.

use std::collections::BTreeMap;
use std::pin::pin;
use std::time::Duration;

use futures_util::future::{join_all, select};
use oleaph_crypto::Principal;
use oleaph_query::{Mistaken, Queries, Text, Unanswered, Unfit, Ungranted, Value};
use oleaph_raft::rt::AsyncRuntime as _;
use oleaph_sim::Cluster;
use oleaph_storage::group::Slot;
use openraft_rt_sim::SimRuntime;

use crate::graph::{HERE, cluster};
use crate::moved::hand_over;

/// Two people who know each other, one of whom is a doctor to the other.
const PEOPLE: &str = "INSERT (:Person {name: 'Ada', ill: 'yes'})-[:KNOWS {since: 1}]->\
    (b:Person {name: 'Bob', ill: 'no'}), (b)<-[:TREATS]-(:Doctor {name: 'Eve'})";

fn someone(byte: u8) -> Principal {
    Principal::from_bytes(&[byte]).unwrap()
}

/// Asks `text` as one who may write.
async fn say(cluster: &Cluster, text: &str) -> Result<(), Unanswered> {
    let queries = Queries::new(cluster);
    queries.gql(HERE, text, &BTreeMap::new()).await.map(|_| ())
}

/// What `reader` counts by `text`.
async fn counted(queries: &Queries<'_, Cluster>, reader: Option<u8>, text: Text) -> Vec<Value> {
    let reader = reader.map(someone);
    let parameters = BTreeMap::new();
    let answer = queries.read_as(HERE, reader.as_ref(), text.clone(), &parameters);
    let answer = answer.await;
    let answer = answer.unwrap_or_else(|error| panic!("{text:?}: {error}"));
    answer.rows()[0].clone()
}

#[test]
fn one_is_answered_as_if_there_were_what_they_may_see() {
    SimRuntime::with_seed(61).block_on(async {
        let cluster = cluster(61).await;
        say(&cluster, PEOPLE).await.unwrap();
        // They know the names, and who saw what, from query to query.
        let queries = Queries::new(&cluster);
        let nodes = || Text::gql("MATCH (n) RETURN count(*) AS n, count(n.ill) AS ill");
        let edges = || Text::gql("MATCH ()-[e]->() RETURN count(*) AS n, count(e.since) AS s");
        let table = || Text::sql("SELECT count(*), count(ill) FROM person");
        let counts = |some: [i64; 2]| some.map(Value::Int64).to_vec();
        let all = counts([3, 2]);
        assert_eq!(counted(&queries, None, nodes()).await, all, "nobody said");

        for (text, everyone, own) in [
            (
                "GRANT MATCH ON GRAPH CURRENT_GRAPH NODES Person TO PUBLIC",
                [[2, 0], [0, 0], [2, 0]],
                [[2, 0], [0, 0], [2, 0]],
            ),
            (
                "GRANT READ ON GRAPH CURRENT_GRAPH NODES Person {ill} TO PRINCIPAL '$me'",
                [[2, 0], [0, 0], [2, 0]],
                [[2, 2], [0, 0], [2, 2]],
            ),
            (
                "GRANT TRAVERSE ON GRAPH CURRENT_GRAPH EDGES * TO PRINCIPAL '$me'",
                [[2, 0], [0, 0], [2, 0]],
                [[2, 2], [1, 0], [2, 2]],
            ),
            (
                "GRANT MATCH ON GRAPH CURRENT_GRAPH NODES * TO PRINCIPAL '$me'",
                [[2, 0], [0, 0], [2, 0]],
                [[3, 2], [2, 0], [2, 2]],
            ),
            (
                "GRANT READ ON GRAPH CURRENT_GRAPH EDGES KNOWS {since} TO PUBLIC",
                [[2, 0], [0, 0], [2, 0]],
                [[3, 2], [2, 1], [2, 2]],
            ),
            (
                "REVOKE READ ON GRAPH CURRENT_GRAPH NODES Person {ill} FROM PRINCIPAL '$me'",
                [[2, 0], [0, 0], [2, 0]],
                [[3, 0], [2, 1], [2, 0]],
            ),
        ] {
            let text = text.replace("$me", &someone(1).to_string());
            say(&cluster, &text).await.unwrap();
            for (reader, sees) in [(None, everyone), (Some(2), everyone), (Some(1), own)] {
                let told =
                    [nodes(), edges(), table()].map(|asked| counted(&queries, reader, asked));
                assert_eq!(
                    join_all(told).await,
                    sees.map(counts),
                    "{reader:?} after {text}"
                );
            }
        }
        let trusted = queries.read(HERE, nodes(), &BTreeMap::new()).await;
        assert_eq!(trusted.unwrap().rows(), [all], "whom the graph is open to");
    });
}

#[test]
fn the_system_tells_of_the_tables_that_one_may_see() {
    SimRuntime::with_seed(68).block_on(async {
        let cluster = cluster(68).await;
        let queries = Queries::new(&cluster);
        let none = BTreeMap::new();
        for table in [
            "CREATE TABLE person (name TEXT, ill TEXT)",
            "CREATE TABLE doctor (name TEXT)",
        ] {
            let _made = queries.sql(HERE, table, &[]).await.unwrap();
        }
        for grant in [
            "GRANT MATCH ON GRAPH CURRENT_GRAPH NODES person TO PUBLIC",
            "GRANT READ ON GRAPH CURRENT_GRAPH NODES person { name } TO PUBLIC",
        ] {
            say(&cluster, grant).await.unwrap();
        }
        let columns = "SELECT table_name, column_name FROM information_schema.columns \
                       WHERE table_schema = 'public' AND column_name IN ('name', 'ill') \
                       ORDER BY table_name, column_name";
        let told = |answer: Result<oleaph_query::Answer, Unanswered>| {
            let answer = answer.unwrap_or_else(|error| panic!("{error}"));
            format!("{:?}", answer.rows())
        };
        let seen = told(queries.read_as(HERE, None, Text::sql(columns), &none).await);
        let all = told(queries.read(HERE, Text::sql(columns), &none).await);
        for (name, there) in [("person", "is"), ("ill", "is not"), ("doctor", "is not")] {
            assert!(all.contains(name), "{all}");
            assert_eq!(seen.contains(name), there == "is", "{seen}");
        }
    });
}

#[test]
fn who_sees_what_is_for_one_who_may_write_to_say() {
    SimRuntime::with_seed(62).block_on(async {
        let cluster = cluster(62).await;
        let grant = "GRANT MATCH ON GRAPH CURRENT_GRAPH NODES * TO PUBLIC";
        let revoke = "REVOKE MATCH ON GRAPH CURRENT_GRAPH NODES * FROM PUBLIC";
        let queries = Queries::new(&cluster);
        let none = BTreeMap::new();
        let read = queries.read(HERE, Text::gql(grant), &none).await;
        let read_as = queries.read_as(HERE, None, Text::gql(grant), &none);
        for refused in [read, read_as.await] {
            let is_refused = matches!(refused, Err(Unanswered::Unfit(Unfit::Granting(_))));
            assert!(is_refused, "{refused:?}");
        }
        let unheld = |said| {
            matches!(
                said,
                Err(Unanswered::Ungranted(Ungranted::Mistaken(Mistaken::Unheld)))
            )
        };
        assert!(unheld(say(&cluster, revoke).await), "nobody said anything");
        for text in [grant, grant, revoke] {
            say(&cluster, text).await.unwrap();
        }
        assert!(unheld(say(&cluster, revoke).await), "it is taken back");
        let nobody = grant.replace("PUBLIC", "PRINCIPAL 'me'");
        let nobody = say(&cluster, &nobody).await;
        let is_nobody = matches!(
            nobody,
            Err(Unanswered::Ungranted(Ungranted::Mistaken(
                Mistaken::Nobody(..)
            )))
        );
        assert!(is_nobody, "{nobody:?}");
        let count = Text::gql("MATCH (n) RETURN count(*) AS n");
        assert_eq!(counted(&queries, None, count).await, [Value::Int64(0)]);
    });
}

/// How often what everyone sees becomes a secret.
const TURNS: usize = 12;

/// Shows everyone what a node says, takes that back before it says a secret,
/// and so on, as who sees what goes from shard to shard.
async fn keep_secrets(cluster: &Cluster) {
    let to = "READ ON GRAPH CURRENT_GRAPH NODES N {says}";
    for turn in 0..TURNS {
        for text in [
            "MATCH (n:N) SET n.says = 'hello'".to_owned(),
            format!("GRANT {to} TO PUBLIC"),
            format!("REVOKE {to} FROM PUBLIC"),
            "MATCH (n:N) SET n.says = 'secret'".to_owned(),
        ] {
            say(cluster, &text).await.unwrap();
            SimRuntime::sleep(Duration::from_millis(30)).await;
        }
        if turn % 3 == 0 {
            hand_over(cluster, Slot::of(b"grants").get()).await;
        }
    }
}

/// Counts in `told` what a node says to everyone, again and again.
async fn listen(queries: &Queries<'_, Cluster>, told: &mut BTreeMap<String, u32>) {
    loop {
        SimRuntime::sleep(Duration::from_millis(3)).await;
        let text = Text::gql("MATCH (n:N) RETURN n.says AS says");
        let answer = queries.read_as(HERE, None, text, &BTreeMap::new()).await;
        let says = match answer {
            Ok(answer) => format!("{:?}", answer.rows()),
            Err(Unanswered::Broken(_) | Unanswered::Ungranted(_)) => continue,
            Err(error) => panic!("{error}"),
        };
        assert!(!says.contains("secret"), "{says}");
        let count = told.entry(says).or_default();
        *count = count.saturating_add(1);
    }
}

#[test]
fn nobody_reads_a_secret_that_was_written_once_they_may_not() {
    for seed in 63..67 {
        SimRuntime::with_seed(seed).block_on(async {
            let cluster = cluster(seed).await;
            for text in [
                "GRANT MATCH ON GRAPH CURRENT_GRAPH NODES * TO PUBLIC",
                "INSERT (:N {says: 'secret'})",
            ] {
                say(&cluster, text).await.unwrap();
            }
            let queries = Queries::new(&cluster);
            let mut told = BTreeMap::new();
            let ask = async { listen(&queries, &mut told).await };
            let _done = select(pin!(keep_secrets(&cluster)), pin!(ask)).await;
            assert_eq!(told.len(), 2, "{seed}: hello, and nothing: {told:?}");
        });
    }
}
