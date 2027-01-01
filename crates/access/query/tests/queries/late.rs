//! Queries by names that are given numbers as they are asked, queries that
//! have no answer, and answers that come a page at a time.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};

use oleaph_client::{Call, Error, Reply, Shards, Snapshot};
use oleaph_meta::Assurance;
use oleaph_query::{Broken, Named, Paging, Queries, Text, Unanswered, Unfit, Ungranted, Value};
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
fn pages_are_of_a_moment_that_is_known_and_end_once_it_is_forgotten() {
    SimRuntime::with_seed(19).block_on(async {
        let cluster = cluster(19).await;
        let all = Value::List((0..600).map(Value::Int64).collect());
        let given = BTreeMap::from([("all".to_owned(), all)]);
        let people = "FOR n IN $all INSERT (:Person {n: n})";
        let _made = Queries::new(&cluster).gql(HERE, people, &given).await;
        let slow = Slow {
            cluster: &cluster,
            moments: AtomicUsize::new(0),
        };
        for queries in [Queries::new(&slow), Queries::new(&slow).by(None)] {
            let text = Text::gql("MATCH (a:Person) RETURN a.n AS n");
            let mut paging = queries.paged(HERE, text, &given).await.unwrap();
            assert!(slow.moments.load(Ordering::Relaxed) >= 2, "asked again");
            assert!(paging.next().await.unwrap().is_some());
            slow.moments.store(0, Ordering::Relaxed);
            let lost = paging.next().await;
            assert!(
                matches!(
                    lost,
                    Err(Unanswered::Broken(Broken::Unread(Error::Unsettled(_)))
                        | Unanswered::Ungranted(Ungranted::Client(Error::Unsettled(_))))
                ),
                "{lost:?}"
            );
            assert!(paging.next().await.unwrap().is_none(), "nothing follows");
        }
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

/// More nodes than the first page holds.
const MANY: i64 = 700;

/// The numbers that `paging` tells, page by page.
async fn pages(mut paging: Paging<'_, Cluster>) -> Result<Vec<Vec<i64>>, Unanswered> {
    let mut pages = Vec::new();
    while let Some(page) = paging.next().await? {
        assert_eq!(page.columns().len(), 1, "the number");
        let number = |row: &Vec<Value>| match row[..] {
            [Value::Int64(number)] => number,
            _ => panic!("{row:?}"),
        };
        pages.push(page.rows().iter().map(number).collect());
    }
    assert!(paging.next().await?.is_none(), "it stays over");
    Ok(pages)
}

/// Runs `does` where there are nodes with the numbers up to [`MANY`].
fn numbered(seed: u64, does: impl AsyncFnOnce(&Cluster)) {
    SimRuntime::with_seed(seed).block_on(async {
        let cluster = cluster(seed).await;
        let given = BTreeMap::from([(
            "all".to_owned(),
            Value::List((1..=MANY).map(Value::Int64).collect()),
        )]);
        let queries = Queries::new(&cluster);
        let text = "FOR n IN $all INSERT (:Number {n: n})";
        let _none = queries.gql(HERE, text, &given).await.unwrap();
        does(&cluster).await;
    });
}

#[test]
fn an_answer_comes_page_by_page_as_of_one_moment() {
    numbered(41, async |cluster| {
        let queries = Queries::new(cluster);
        let given = BTreeMap::new();
        let ask = |text| queries.paged(HERE, Text::gql(text), &given);
        let all = "MATCH (a:Number) RETURN a.n AS n";
        let paging = ask(all).await.unwrap();
        // Nobody sees what goes or comes after they asked.
        let change = "MATCH (a:Number) WHERE a.n > 5 DETACH DELETE a";
        let _none = queries.gql(HERE, change, &given).await.unwrap();
        let told = pages(paging).await.unwrap();
        assert!(told.len() > 1, "{}", told.len());
        let mut told = told.concat();
        told.sort_unstable();
        assert!(told.into_iter().eq(1..=MANY));

        let few = pages(ask(all).await.unwrap()).await.unwrap();
        assert_eq!(few.concat().len(), 5);
        let none = ask("MATCH (a:Number) WHERE a.n > 5 RETURN a.n AS n").await;
        assert_eq!(
            pages(none.unwrap()).await.unwrap(),
            [[0_i64; 0]],
            "its columns"
        );
    });
}

#[test]
fn pages_keep_the_order_and_the_limits_of_a_query() {
    numbered(42, async |cluster| {
        let queries = Queries::new(cluster);
        let given = BTreeMap::new();
        let told = async |text: &str| {
            let paging = queries.paged(HERE, Text::gql(text), &given).await;
            pages(paging.unwrap()).await.unwrap().concat()
        };
        let sorted = told("MATCH (a:Number) RETURN a.n AS n ORDER BY n DESC").await;
        assert!(sorted.into_iter().eq((1..=MANY).rev()));
        let some = told("MATCH (a:Number) RETURN a.n AS n ORDER BY n OFFSET 3 LIMIT 600").await;
        assert!(some.into_iter().eq(4..=603));
        let any = told("MATCH (a:Number) RETURN a.n AS n OFFSET 150 LIMIT 400").await;
        assert_eq!(any.len(), 400);
        let last = told("MATCH (a:Number) RETURN a.n AS n OFFSET 650 LIMIT 400").await;
        assert_eq!(last.len(), 50);
        assert_eq!(told("MATCH (a:Number) RETURN COUNT(*) AS n").await, [MANY]);
        assert_eq!(
            told("MATCH (a:Number) RETURN a.n AS n LIMIT 0").await,
            [0_i64; 0]
        );
    });
}

#[test]
fn a_user_is_told_nothing_more_once_it_was_taken_back() {
    numbered(43, async |cluster| {
        let queries = Queries::new(cluster);
        let given = BTreeMap::new();
        let ask = async |text: &str| queries.gql(HERE, text, &given).await.unwrap();
        for right in [
            "MATCH ON GRAPH CURRENT_GRAPH NODES Number",
            "READ ON GRAPH CURRENT_GRAPH NODES Number {n}",
        ] {
            let _none = ask(&format!("GRANT {right} TO PUBLIC")).await;
        }
        let theirs = queries.by(None);
        let all = || Text::gql("MATCH (a:Number) RETURN a.n AS n");
        let whole = theirs.paged(HERE, all(), &given).await.unwrap();
        assert_eq!(pages(whole).await.unwrap().concat().len(), 700);

        let mut paging = theirs.paged(HERE, all(), &given).await.unwrap();
        assert!(paging.next().await.unwrap().is_some());
        let _none = ask("REVOKE READ ON GRAPH CURRENT_GRAPH NODES Number {n} FROM PUBLIC").await;
        let taken = paging.next().await;
        assert!(
            matches!(
                taken,
                Err(Unanswered::Ungranted(Ungranted::Client(Error::Contended)))
            ),
            "{taken:?}"
        );
        assert!(
            paging.next().await.unwrap().is_none(),
            "nothing comes after"
        );
    });
}

#[test]
fn only_what_reads_comes_in_pages() {
    numbered(44, async |cluster| {
        let queries = Queries::new(cluster);
        let given = BTreeMap::new();
        let refused = queries
            .paged(HERE, Text::gql("INSERT (:Number)"), &given)
            .await;
        assert!(matches!(refused, Err(Unanswered::Unfit(Unfit::Refused(_)))));
        // What the system tells is one page.
        let text = Text::sql("SELECT count(*) AS n FROM pg_catalog.pg_tables");
        let paging = queries.paged(HERE, text, &given).await.unwrap();
        assert_eq!(pages(paging).await.unwrap().len(), 1);
    });
}
