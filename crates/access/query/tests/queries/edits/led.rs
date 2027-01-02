//! Changes that a leader's node runs for whoever asks for them.

use std::collections::BTreeMap;
use std::future::{pending, ready};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::future::join_all;
use oleaph_client::{Call, Error, Reply, Shards, Snapshot};
use oleaph_logs::{Limits, Logs};
use oleaph_meta::Assurance;
use oleaph_query::{
    Answer, Broken, Bulletin, Denial, Known, Notice, Queries, Statement, Text, Unanswered, Value,
    Voice,
};
use oleaph_raft::rt::AsyncRuntime as _;
use oleaph_shard::{Shard, ShardId, SpaceId};
use oleaph_sim::Cluster;
use oleaph_statements::Statements;
use oleaph_storage::{Command, Deadline, Delivery, Outcome, TxnId};
use openraft_rt_sim::SimRuntime;

use crate::counted::{Noting, counted};
use crate::granted::written;
use crate::graph::{HERE, cluster};
use crate::statements::crowd;

#[test]
fn what_a_statement_read_elsewhere_is_told_where_it_was_asked() {
    SimRuntime::with_seed(93).block_on(async {
        let cluster = cluster(93).await;
        let noting = Noting::new();
        for (way, set) in [(Way::Clear, "1 row"), (Way::Closed, "2 rows")] {
            let led = Led::new(&cluster, way);
            let queries = Queries::knowing(&led, noting.known());
            let none = BTreeMap::new();
            for (text, read) in [
                ("INSERT (:Person {name: 'a'})", "0 rows"),
                ("MATCH (n:Person) SET n.age = 7", set),
                ("MATCH (n:Person) RETURN n.age", set),
            ] {
                let _done = queries.gql(HERE, text, &none).await.unwrap();
                let told = noting.last();
                assert_eq!(told, format!("{read} without an index"), "{way:?}");
            }
        }
    });
}

/// What becomes of a query on its way to a leader's node and back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Way {
    /// It is run, and the answer comes back.
    Clear,
    /// It is run, and the answer is lost.
    Lost,
    /// It is run, and the node cannot tell what it did.
    Dropped,
    /// It is run, and something else comes back.
    Garbled,
    /// It is run, and fewer answers come back than there are.
    Short,
    /// It is on its way for longer than anyone waits.
    Long,
    /// Nobody runs queries there.
    Closed,
}

impl Way {
    /// Whether a query is run, and its answer does not come back.
    const fn is_run_unheard(self) -> bool {
        matches!(
            self,
            Self::Lost | Self::Dropped | Self::Garbled | Self::Short
        )
    }
}

/// A cluster whose nodes run the queries sent to them, as its clients reach
/// it.
struct Led<'cluster> {
    cluster: &'cluster Cluster,
    way: Way,
    assurance: Option<Assurance>,
    /// How many calls the clients made.
    calls: AtomicUsize,
    /// What the nodes that run queries know, and count.
    known: Arc<Known>,
    /// The queries that were on their way for too long.
    late: Mutex<Vec<Vec<u8>>>,
    /// What was told by the transactions that came to pass.
    told: Mutex<Vec<Vec<u8>>>,
    /// What those are to tell that are prepared, and not decided yet.
    to_tell: Mutex<BTreeMap<TxnId, Vec<u8>>>,
}

impl<'cluster> Led<'cluster> {
    fn new(cluster: &'cluster Cluster, way: Way) -> Self {
        Self {
            cluster,
            way,
            assurance: cluster.assurance(HERE),
            calls: AtomicUsize::new(0),
            known: Arc::new(Known::nothing()),
            late: Mutex::new(Vec::new()),
            told: Mutex::new(Vec::new()),
            to_tell: Mutex::new(BTreeMap::new()),
        }
    }

    /// One whose graph a committee keeps: nobody takes one node's word for
    /// what is read there, so whoever asks runs the queries.
    fn kept_by_a_committee(cluster: &'cluster Cluster) -> Self {
        Self {
            assurance: Some(Assurance::Bft),
            ..Self::new(cluster, Way::Clear)
        }
    }

    async fn gql(&self, text: &str) -> Result<Answer, Unanswered> {
        Queries::new(self).gql(HERE, text, &BTreeMap::new()).await
    }

    /// How many calls it takes to ask `text`, by one who knows its names.
    async fn calls_of(&self, text: &str) -> usize {
        let queries = Queries::new(self);
        let none = BTreeMap::new();
        let _answer = queries.gql(HERE, text, &none).await.unwrap();
        let before = self.calls.load(Ordering::Relaxed);
        drop(queries.gql(HERE, text, &none).await.unwrap());
        self.calls.load(Ordering::Relaxed) - before
    }

    async fn ran(&self, queries: &[u8]) -> Vec<u8> {
        let known = Arc::clone(&self.known);
        Queries::knowing(self.cluster, known)
            .run_sent(queries, pending())
            .await
    }
}

#[test]
fn what_is_sent_is_counted_where_it_is_asked_if_that_is_a_node() {
    SimRuntime::with_seed(97).block_on(async {
        let cluster = cluster(97).await;
        let [near, far] = [(); 2].map(|()| tempfile::tempdir().unwrap());
        let [near, far] = [near, far].map(|dir| {
            let logs = Arc::new(Logs::open(dir.path().join("logs"), Limits::default()).unwrap());
            (Arc::new(Statements::open(dir.path(), &logs).unwrap()), dir)
        });
        let led = Led {
            known: Arc::new(Known::counting(Arc::clone(&far.0))),
            ..Led::new(&cluster, Way::Clear)
        };
        let counts =
            || [&near.0, &far.0].map(|of| counted(of).values().map(|(n, _)| n).sum::<u64>());
        assert_eq!(counts(), [0, 0]);
        let known = Arc::new(Known::counting(Arc::clone(&near.0)));
        let asker = Queries::knowing(&led, known);
        let none = BTreeMap::new();
        let texts = ["INSERT (:Person)", "MATCH (n) RETURN count(*) AS n"];
        for (before, text) in (0..).zip(texts) {
            let _done = led.gql(text).await.unwrap();
            assert_eq!(counts(), [before, before + 1], "a program asked {text}");
            let _also = asker.gql(HERE, text, &none).await.unwrap();
            assert_eq!(counts(), [before + 1, before + 1], "a node asked {text}");
        }
    });
}

impl Led<'_> {
    /// What is told once `command` applied, if the transaction that it is of
    /// commits by that: what one across shards tells is known from before.
    fn tells(&self, command: &Command) -> Option<Vec<u8>> {
        if let Command::Decide(decide) = command {
            return self.to_tell.lock().unwrap().remove(&decide.id());
        }
        if let Command::Prepare(prepare) = command {
            let told = prepare.transaction().tells();
            let told = told.map(|told| (prepare.id(), told.message().to_vec()));
            self.to_tell.lock().unwrap().extend(told);
        }
        // A step of one across shards tells nothing itself.
        command.tells().map(|told| told.message().to_vec())
    }
}

impl Shards for Led<'_> {
    fn locate(&self, space: SpaceId, key: &[u8]) -> Option<ShardId> {
        self.cluster.locate(space, key)
    }

    fn located(&self, space: SpaceId, key: &[u8]) -> Option<Shard> {
        self.cluster.located(space, key)
    }

    fn assurance(&self, _: SpaceId) -> Option<Assurance> {
        self.assurance
    }

    async fn refresh(&self) -> Vec<Shard> {
        self.cluster.refresh().await
    }

    async fn call(&self, shard: ShardId, call: Call) -> Option<Reply> {
        let _before = self.calls.fetch_add(1, Ordering::Relaxed);
        let Call::Run(queries) = call else {
            let told = if let Call::Propose(command) = &call {
                self.tells(command)
            } else {
                None
            };
            let reply = self.cluster.call(shard, call).await;
            if let Some(Reply::Applied(Outcome::Committed(_) | Outcome::Decided(_))) = reply {
                self.told.lock().unwrap().extend(told);
            }
            return reply;
        };
        match self.way {
            Way::Clear => Some(Reply::Ran(self.ran(&queries).await)),
            Way::Lost => {
                let _lost = self.ran(&queries).await;
                None
            }
            Way::Dropped => {
                let _lost = self.ran(&queries).await;
                Some(Reply::Discarded(None))
            }
            Way::Garbled => {
                let _lost = self.ran(&queries).await;
                Some(Reply::Ran(vec![1, 0, 0]))
            }
            Way::Short => {
                let _lost = self.ran(&queries).await;
                Some(Reply::Ran(vec![1, 0, 0, 0, 0, 0, 0, 0, 0]))
            }
            Way::Long => {
                self.late.lock().unwrap().push(queries);
                None
            }
            Way::Closed => self.cluster.call(shard, Call::Run(queries)).await,
        }
    }

    fn now(&self) -> Deadline {
        self.cluster.now()
    }

    async fn pause(&self, length: Duration) {
        self.cluster.pause(length).await;
    }

    fn next_txn(&self) -> TxnId {
        self.cluster.next_txn()
    }
}

/// How many nodes the graph has.
async fn count(cluster: &Cluster) -> i64 {
    let text = "MATCH (n) RETURN count(*) AS n";
    let queries = Queries::new(cluster);
    let answer = queries.gql(HERE, text, &BTreeMap::new()).await.unwrap();
    let Value::Int64(count) = answer.rows()[0][0] else {
        panic!("{answer:?}")
    };
    count
}

const ALL: [Way; 7] = [
    Way::Clear,
    Way::Lost,
    Way::Dropped,
    Way::Garbled,
    Way::Short,
    Way::Long,
    Way::Closed,
];

#[test]
fn a_change_is_made_once_whatever_becomes_of_the_answer() {
    SimRuntime::with_seed(71).block_on(async {
        let cluster = cluster(71).await;
        for (made, way) in (0..).step_by(2).zip(ALL) {
            let led = Led::new(&cluster, way);
            let answer = led.gql("INSERT (:Person {name: 'Ann'})").await.unwrap();
            assert_eq!(answer, Answer::default(), "{way:?}");
            assert_eq!(count(&cluster).await, made + 1, "{way:?}");

            let returned = led.gql("INSERT (n:Person) RETURN n").await;
            assert_eq!(count(&cluster).await, made + 2, "{way:?}");
            if way.is_run_unheard() {
                assert!(matches!(returned, Err(Unanswered::Unheard)), "{way:?}");
            } else {
                let new = "MATCH (n:Person) RETURN n";
                let all = led.gql(new).await.unwrap();
                assert!(all.rows().contains(&returned.unwrap().rows()[0]));
            }
            // They come after all, and find that they were given up on.
            for queries in led.late.into_inner().unwrap() {
                let _report = Queries::new(&cluster).run_sent(&queries, pending()).await;
            }
            assert_eq!(count(&cluster).await, made + 2, "{way:?}");
        }
    });
}

#[test]
fn what_is_signed_is_done_once_and_told_whatever_becomes_of_the_answer() {
    SimRuntime::with_seed(88).block_on(async {
        let cluster = cluster(88).await;
        written::grant(&cluster).await;
        let ada = written::someone(1);
        let made = format!("INSERT (n:Note {{text: 'a', owner: '{ada}'}}) RETURN n");
        let until = cluster.now().after(Duration::from_secs(600));
        for (made_before, way) in (0..).zip(ALL) {
            let led = Led::new(&cluster, way);
            let delivery = Delivery::of(&[u8::try_from(made_before).unwrap()], until);
            let theirs = Queries::new(&led).signed(ada, delivery);
            let told = written::ask(&theirs, &made).await.unwrap();
            assert_eq!(count(&cluster).await, made_before + 1, "{way:?}");
            assert_eq!(written::ask(&theirs, &made).await.unwrap(), told, "{way:?}");
            assert_eq!(count(&cluster).await, made_before + 1, "{way:?}");
            let nobody = Queries::new(&led).by(None);
            let refused = written::ask(&nobody, &made).await;
            assert!(matches!(refused, Err(Unanswered::Broken(_))), "{refused:?}");
            for queries in led.late.into_inner().unwrap() {
                let _report = Queries::new(&cluster).run_sent(&queries, pending()).await;
            }
            assert_eq!(count(&cluster).await, made_before + 1, "{way:?}");
        }
    });
}

//= docs/queries.md#changing-the-graph
//# In a `bft` space callers change the graph through an app only
#[test]
fn only_an_app_changes_what_a_committee_keeps_for_someone() {
    SimRuntime::with_seed(89).block_on(async {
        let cluster = cluster(89).await;
        written::grant(&cluster).await;
        let ada = written::someone(1);
        let made = format!("INSERT (:Note {{text: 'a', owner: '{ada}'}})");
        let mut led = Led::new(&cluster, Way::Clear);
        for assurance in [Some(Assurance::Bft), None] {
            led.assurance = assurance;
            let refused = written::ask(&Queries::new(&led).by(Some(ada)), &made).await;
            let is_denied = matches!(refused, Err(Unanswered::Denied(Denial::Unproved)));
            assert!(is_denied, "{refused:?}");
        }
        assert_eq!(count(&cluster).await, 0);
    });
}

/// What a node with too many edges loses first is lost, whether anyone hears
/// of it or not.
#[test]
fn a_node_with_too_many_edges_goes_unheard_too() {
    SimRuntime::with_seed(86).block_on(async {
        let cluster = cluster(86).await;
        let [hub, _other] = crowd(&cluster).await;
        let led = Led::new(&cluster, Way::Lost);
        let queries = Queries::new(&led);
        let removed = queries.answer(HERE, &Statement::remove_node(hub)).await;
        assert!(
            matches!(removed, Err(Unanswered::Unheard)),
            "how many nodes went: {removed:?}"
        );
        assert_eq!(count(&cluster).await, 1, "the other one");
    });
}

#[test]
fn a_change_takes_one_call() {
    SimRuntime::with_seed(72).block_on(async {
        let cluster = cluster(72).await;
        let led = Led::new(&cluster, Way::Clear);
        for text in [
            "INSERT (:Person {name: 'Ann'})-[:KNOWS]->(:Person {name: 'Bob'})",
            "MATCH (a:Person)-[:KNOWS]->(b) SET b.name = a.name || '!' RETURN b.name",
            "MATCH (a) WHERE a.name = 'Nobody' DELETE a",
        ] {
            assert_eq!(led.calls_of(text).await, 1, "{text}");
        }
    });
}

const FRIENDS: &str = "MATCH (:Person {name: 'Ann'})-[:KNOWS]->{1,2}(b) \
                       RETURN b.name AS name ORDER BY name";

/// Has `cluster` hold a few people on either of its shards.
async fn befriended(cluster: &Cluster) {
    let queries = Queries::new(cluster);
    let none = BTreeMap::new();
    for text in [
        "INSERT (:Person {name: 'Ann'})",
        "INSERT (:Person {name: 'Bob'}), (:Person {name: 'Cat'}), (:Person {name: 'Dan'})",
        "MATCH (a:Person {name: 'Ann'}) MATCH (b:Person) WHERE b.name <> 'Ann' \
         INSERT (a)-[:KNOWS]->(b)",
        "MATCH (a:Person {name: 'Bob'}) MATCH (b:Person {name: 'Dan'}) \
         INSERT (a)-[:KNOWS]->(b)",
    ] {
        let _done = queries.gql(HERE, text, &none).await.unwrap();
    }
}

#[test]
fn a_read_that_goes_from_shard_to_shard_takes_one_call() {
    SimRuntime::with_seed(72).block_on(async {
        let cluster = cluster(72).await;
        befriended(&cluster).await;
        let led = Led::new(&cluster, Way::Clear);
        for text in [FRIENDS, "MATCH (n) RETURN count(*) AS n"] {
            assert_eq!(led.calls_of(text).await, 1, "{text}");
        }
        let kept = Led::kept_by_a_committee(&cluster);
        let calls = kept.calls_of(FRIENDS).await;
        assert!(calls > 1, "each shard is asked: {calls}");
    });
}

#[test]
fn a_read_has_its_answer_whatever_becomes_of_it_on_the_way() {
    SimRuntime::with_seed(98).block_on(async {
        let cluster = cluster(98).await;
        befriended(&cluster).await;
        let names = ["Bob", "Cat", "Dan", "Dan"].map(|name| vec![Value::Text(name.into())]);
        for way in ALL {
            let led = Led::new(&cluster, way);
            let answer = led.gql(FRIENDS).await.unwrap();
            assert_eq!(answer.rows(), names, "{way:?}");
            let refused = led.gql("MATCH (n:Person) RETURN n.name + 1 AS n").await;
            assert!(refused.is_err(), "{way:?}: {refused:?}");
        }
    });
}

#[test]
fn a_read_that_no_node_answers_is_not_sent_again_for_a_while() {
    SimRuntime::with_seed(98).block_on(async {
        let cluster = cluster(98).await;
        befriended(&cluster).await;
        let direct = Led::kept_by_a_committee(&cluster).calls_of(FRIENDS).await;
        let led = Led::new(&cluster, Way::Closed);
        assert_eq!(led.calls_of(FRIENDS).await, direct);
        let queries = Queries::new(&led);
        let none = BTreeMap::new();
        for sent in [1, 0] {
            let before = led.calls.load(Ordering::Relaxed);
            let answer = queries.gql(HERE, FRIENDS, &none).await.unwrap();
            assert_eq!(answer.rows().len(), 4);
            let calls = led.calls.load(Ordering::Relaxed) - before;
            // The first one also learns what the names mean.
            assert!(calls >= direct + sent, "{calls}");
        }
        cluster.pause(Duration::from_secs(61)).await;
        let before = led.calls.load(Ordering::Relaxed);
        drop(queries.gql(HERE, FRIENDS, &none).await.unwrap());
        assert_eq!(led.calls.load(Ordering::Relaxed) - before, direct + 1);
    });
}

#[test]
fn a_read_finds_what_whoever_asks_has_changed() {
    SimRuntime::with_seed(99).block_on(async {
        let cluster = cluster(99).await;
        let led = Led::new(&cluster, Way::Clear);
        for made in 1..=20 {
            let _added = led.gql("INSERT (:Person)").await.unwrap();
            let count = led.gql("MATCH (n:Person) RETURN count(*) AS n").await;
            assert_eq!(count.unwrap().rows(), [vec![Value::Int64(made)]]);
        }
    });
}

#[test]
fn an_edge_like_one_that_is_there_takes_one_call_more() {
    SimRuntime::with_seed(80).block_on(async {
        let cluster = cluster(80).await;
        let led = Led::new(&cluster, Way::Clear);
        let queries = Queries::new(&led);
        let none = BTreeMap::new();
        for text in [
            "CREATE TABLE person (no INTEGER PRIMARY KEY)",
            "CREATE EDGE TABLE rated (FROM person TO person, stars SMALLINT STORAGE INLINE)",
        ] {
            let _done = queries.ask(HERE, Text::sql(text), &none).await.unwrap();
        }
        let rated = "INSERT (a:person {no: 1})-[:rated {stars: 1}]->(a)";
        let _first = queries.gql(HERE, rated, &none).await.unwrap();
        for (stars, calls) in [(2, 1), (2, 2), (3, 1)] {
            let text = format!("MATCH (a:person) INSERT (a)-[:rated {{stars: {stars}}}]->(a)");
            let before = led.calls.load(Ordering::Relaxed);
            let _done = queries.gql(HERE, &text, &none).await.unwrap();
            let made = led.calls.load(Ordering::Relaxed) - before;
            assert_eq!(made, calls, "{stars}");
        }
        let all = "MATCH ()-[r:rated]->() RETURN sum(r.stars) AS n";
        let all = queries.gql(HERE, all, &none).await.unwrap();
        assert_eq!(all.rows(), [vec![Value::Int16(8)]]);
    });
}

#[test]
fn who_knows_the_indexes_does_not_read_of_them_again() {
    SimRuntime::with_seed(78).block_on(async {
        let cluster = cluster(78).await;
        let led = Led::new(&cluster, Way::Clear);
        let _made = led.gql("INSERT (:Person {name: 'Ann'})").await.unwrap();
        let index = "CREATE INDEX i FOR (a:Person) ON (a.age)";
        drop(led.gql(index).await.unwrap());
        // One call finds out that nobody is, with the mark of the indexes.
        let nobody = "MATCH (a:Person {age: 5}) RETURN a.name";
        assert_eq!(led.calls_of(nobody).await, 1);
    });
}

#[test]
fn who_made_a_table_in_a_transaction_does_not_read_of_it_again() {
    SimRuntime::with_seed(79).block_on(async {
        let cluster = cluster(79).await;
        let led = Led::new(&cluster, Way::Clear);
        let queries = Queries::new(&led);
        let none = BTreeMap::new();
        let mut making = queries.begin(HERE);
        let make = Text::sql("CREATE TABLE note (no INTEGER)");
        drop(making.ask(make, &none).await.unwrap());
        making.commit().await.unwrap();
        let mut calls = Vec::new();
        for _ in 0..2 {
            let before = led.calls.load(Ordering::Relaxed);
            let insert = "INSERT INTO note VALUES (1)";
            drop(queries.sql(HERE, insert, &[]).await.unwrap());
            calls.push(led.calls.load(Ordering::Relaxed) - before);
        }
        assert_eq!(calls[0], calls[1]);
    });
}

#[test]
fn what_only_the_system_tells_reads_the_names_and_the_grants_once() {
    SimRuntime::with_seed(82).block_on(async {
        let cluster = cluster(82).await;
        let led = Led::kept_by_a_committee(&cluster);
        let queries = Queries::new(&led);
        let then = Snapshot::now(&cluster, HERE).moment();
        let text = Text::sql("SELECT nspname FROM pg_namespace WHERE nspname = 'public'");
        let answer = queries.read_at((HERE, then), text, &BTreeMap::new()).await;
        assert_eq!(answer.unwrap().rows(), [[Value::Text("public".to_owned())]]);
        // At the same time, so it takes one round trip.
        assert_eq!(led.calls.load(Ordering::Relaxed), 2);
    });
}

#[test]
fn a_query_that_fails_for_good_is_asked_once() {
    SimRuntime::with_seed(81).block_on(async {
        let cluster = cluster(81).await;
        let led = Led::kept_by_a_committee(&cluster);
        let queries = Queries::new(&led);
        let none = BTreeMap::new();
        let made = "INSERT (:Person {name: 'Ann', age: 0})";
        let _made = queries.gql(HERE, made, &none).await.unwrap();
        let read = async |text: &str| {
            let before = led.calls.load(Ordering::Relaxed);
            let answered = queries.read(HERE, Text::gql(text), &none).await;
            let calls = led.calls.load(Ordering::Relaxed) - before;
            (answered.is_ok(), calls)
        };
        let _known = read("MATCH (p:Person) RETURN p.age").await;
        let (is_fine, calls) = read("MATCH (p:Person) RETURN 1 / (p.age + 1)").await;
        assert!(is_fine);
        // What a shard fails at is looked at once more here, where it says why:
        // at the record and, at the same time, whether columns came since. The
        // names, which are not what is wrong with it, are not read again.
        let failed = read("MATCH (p:Person) RETURN 1 / p.age").await;
        assert_eq!(failed, (false, calls + 2));
    });
}

#[test]
fn a_node_is_found_and_shown_in_one_call() {
    SimRuntime::with_seed(79).block_on(async {
        let cluster = cluster(79).await;
        let led = Led::kept_by_a_committee(&cluster);
        let added = led.gql("INSERT (n:Person {name: 'Ann'}) RETURN ELEMENT_ID(n)");
        let Value::Uint64(id) = added.await.unwrap().rows()[0][0] else {
            panic!("a node has an id")
        };
        let found = format!("MATCH (n) WHERE ELEMENT_ID(n) = {id}");
        for (rest, calls) in [
            ("RETURN n", 1),
            // Whether a name is new is asked besides.
            ("RETURN {one: n} AS pair NEXT RETURN pair.one AS n", 2),
        ] {
            let text = format!("{found} {rest}");
            assert_eq!(led.calls_of(&text).await, calls, "{text}");
        }
    });
}

#[test]
fn a_query_that_cannot_be_carried_out_says_why() {
    SimRuntime::with_seed(73).block_on(async {
        let cluster = cluster(73).await;
        let led = Led::new(&cluster, Way::Clear);
        let _made = led.gql("INSERT (:Person)-[:KNOWS]->(:Person)").await;
        for text in ["INSERT (:Person {age: 1 / 0})", "MATCH (a:Person) DELETE a"] {
            let failed = led.gql(text).await;
            assert!(
                matches!(failed, Err(Unanswered::Broken(Broken::Fault(_)))),
                "{text}: {failed:?}"
            );
        }
        assert_eq!(count(&cluster).await, 2);
        let garbled = Queries::new(&cluster)
            .run_sent(b"no query", pending())
            .await;
        let read_nothing = [0; 4];
        assert_eq!(
            garbled.split_first(),
            Some((&3, &read_nothing[..])),
            "declined"
        );
    });
}

//= docs/protection.md#memory-for-requests
//# A query that only reads stops when the client that asked closes its connection, on every node that reads for it. One that changes something goes on.
#[test]
fn what_only_reads_is_run_no_further_once_nobody_waits_for_it() {
    SimRuntime::with_seed(94).block_on(async {
        let cluster = cluster(94).await;
        let led = Led::new(&cluster, Way::Long);
        let queries = Queries::new(&cluster);
        let declined = queries.run_sent(b"no query", pending()).await;
        for (text, is_read) in [
            ("MATCH (n:Person) RETURN count(*) AS n", true),
            ("INSERT (:Person)", false),
        ] {
            let _asked = led.gql(text).await;
            let sent = std::mem::take(&mut *led.late.lock().unwrap());
            let sent = sent.first().expect("one was sent");
            let waited_for = queries.run_sent(sent, pending()).await;
            let left = queries.run_sent(sent, ready(())).await;
            assert_ne!(waited_for, declined, "{text}");
            assert_eq!(left == declined, is_read, "{text}");
        }
    });
}

#[test]
fn changes_at_once_come_out_as_one_after_another() {
    for (seed, way) in [(74, Way::Clear), (75, Way::Lost), (76, Way::Long)] {
        SimRuntime::with_seed(seed).block_on(async {
            let cluster = cluster(seed).await;
            let led = Led::new(&cluster, way);
            let _made = led.gql("INSERT (:Count {n: 0})").await.unwrap();
            let up = "MATCH (c:Count) SET c.n = c.n + 1";
            let all = join_all((0..4).map(|_| led.gql(up))).await;
            let is_made = |ended: &Result<Answer, Unanswered>| match ended {
                Ok(_) => true,
                Err(Unanswered::Broken(Broken::Unread(Error::Contended))) => false,
                Err(error) => panic!("{way:?}: {error}"),
            };
            let made = all.iter().filter(|ended| is_made(ended)).count();
            let answer = led.gql("MATCH (c:Count) RETURN c.n").await.unwrap();
            let made = i64::try_from(made).unwrap();
            assert_eq!(answer.rows(), [vec![Value::Int64(made)]], "{way:?}");
        });
    }
}

#[test]
fn new_nodes_go_where_they_are_run() {
    SimRuntime::with_seed(77).block_on(async {
        let cluster = cluster(77).await;
        let led = Led::new(&cluster, Way::Clear);
        let id = |answer: &Answer| {
            let Value::Record(node) = &answer.rows()[0][0] else {
                panic!("a node: {answer:?}")
            };
            node[0].1.clone()
        };
        let vgp = |answer: &Answer| {
            let Value::Uint64(bits) = id(answer) else {
                panic!("an id: {answer:?}")
            };
            bits >> 32
        };
        let queries = Queries::new(&led);
        for _ in 0..4 {
            let first = led.gql("INSERT (a:Person) RETURN a").await.unwrap();
            let known = BTreeMap::from([("id".to_owned(), id(&first))]);
            let beside = "MATCH (a) WHERE ELEMENT_ID(a) = $id INSERT (b:Person) RETURN b";
            let second = queries.gql(HERE, beside, &known).await.unwrap();
            assert_eq!(vgp(&second), vgp(&first), "without an edge between them");
        }
    });
}

/// What the committee told of `led`, one transaction after another.
fn bulletins(led: &Led<'_>) -> Vec<(u32, Vec<String>)> {
    let told = std::mem::take(&mut *led.told.lock().unwrap());
    let read = told.iter().map(|message| {
        let (process, notices) = Bulletin::decode(message).unwrap().into_parts();
        let payloads = notices.iter().map(|notice| notice.payload().to_owned());
        (process, payloads.collect())
    });
    read.collect()
}

fn said(process: u32, payloads: &[&str]) -> (u32, Vec<String>) {
    let payloads = payloads.iter().map(|payload| (*payload).to_owned());
    (process, payloads.collect())
}

#[test]
fn whoever_keeps_a_space_tells_what_its_queries_say() {
    SimRuntime::with_seed(79).block_on(async {
        let cluster = cluster(79).await;
        let none = BTreeMap::new();
        let notify = || Text::sql("SELECT pg_notify('a', 'x'), pg_notify('a', 'x')");
        let mut led = Led::new(&cluster, Way::Clear);
        let voice = Queries::new(&led).heeded(7).voice(HERE).await.unwrap();
        assert_eq!(voice, Voice::Asker);
        let asking = Queries::new(&led).heeded(7);
        let answer = asking.ask(HERE, notify(), &none).await.unwrap();
        assert_eq!((answer.notices().count(), bulletins(&led)), (2, vec![]));

        led.assurance = Some(Assurance::Bft);
        let queries = Queries::new(&led).heeded(7);
        assert_eq!(queries.voice(HERE).await.unwrap(), Voice::Committee);
        let _answer = queries.ask(HERE, notify(), &none).await.unwrap();
        assert_eq!(bulletins(&led), [said(7, &["x"])], "the same once");
        let table = "CREATE TABLE t (k INT PRIMARY KEY)";
        let _made = queries.ask(HERE, Text::sql(table), &none).await.unwrap();
        let add = Text::sql("INSERT INTO t VALUES (1), (2) RETURNING pg_notify('a', k::text)");
        let _added = queries.ask(HERE, add, &none).await.unwrap();
        let more = "CREATE TABLE u AS SELECT k, pg_notify('b', 'u') AS n FROM t WHERE k = 1";
        let _filled = queries.ask(HERE, Text::sql(more), &none).await.unwrap();
        let expected = [said(7, &["1", "2"]), said(7, &["u"])];
        assert_eq!(bulletins(&led), expected);

        let unheard = Queries::new(&led).voice(HERE).await;
        let unheard = matches!(unheard, Err(Unanswered::Broken(Broken::Unheard)));
        assert!(unheard, "nobody sees to it");
    });
}

#[test]
fn a_transaction_tells_something_only_if_it_commits() {
    SimRuntime::with_seed(81).block_on(async {
        let cluster = cluster(81).await;
        let none = BTreeMap::new();
        let led = Led::kept_by_a_committee(&cluster);
        let queries = Queries::new(&led).heeded(8);
        let notice = |payload: &str| Notice::new("a".to_owned(), payload.to_owned()).unwrap();

        let alone = queries.begin(HERE);
        alone.tell(vec![notice("alone")]).unwrap();
        alone.commit().await.unwrap();
        assert_eq!(bulletins(&led), [said(8, &["alone"])]);

        let count = Text::gql("MATCH (a:Seen) RETURN count(*)");
        let mut late = queries.begin(HERE);
        let _seen = late.ask(count, &none).await.unwrap();
        late.tell(vec![notice("before")]).unwrap();
        late.tell(vec![notice("late")]).unwrap();
        let _made = led.gql("INSERT (a:Seen)").await.unwrap();
        let contended = late.commit().await;
        let is_contended = matches!(
            contended,
            Err(Unanswered::Broken(Broken::Unread(Error::Contended)))
        );
        assert!(is_contended, "{contended:?}");
        assert_eq!(bulletins(&led), []);

        let many = (0..200).map(|at| notice(&format!("{at:07000}"))).collect();
        let crowded = queries.begin(HERE);
        crowded.tell(many).unwrap();
        let refused = crowded.commit().await;
        let is_large = matches!(
            refused,
            Err(Unanswered::Broken(Broken::Unread(Error::TooLarge)))
        );
        assert!(is_large, "{refused:?}");
    });
}

#[test]
fn whoever_sets_a_sequence_gets_no_number_that_a_node_took_before() {
    SimRuntime::with_seed(790).block_on(async {
        let cluster = cluster(790).await;
        let led = Led::new(&cluster, Way::Clear);
        let queries = Queries::new(&led);
        let ask = async |text: &str| {
            let answer = queries.sql(HERE, text, &[]).await;
            answer.unwrap_or_else(|why| panic!("{text}: {why}"))
        };
        let next = "INSERT INTO t (a) VALUES (1) RETURNING id";
        let _made = ask("CREATE TABLE t (id SERIAL, a INT)").await;
        for (change, wanted) in [
            ("ALTER SEQUENCE t_id_seq RESTART WITH 40", 40),
            (
                "ALTER SEQUENCE t_id_seq INCREMENT BY 10 RESTART WITH 50",
                50,
            ),
            ("SELECT setval('t_id_seq', 60, false)", 60),
            ("SELECT setval('t_id_seq', 60)", 70),
            ("TRUNCATE t RESTART IDENTITY", 1),
        ] {
            // The nodes take some ahead of who asks, which are there to be used then.
            led.cluster.pause(Duration::from_millis(1100)).await;
            for _ in 0..5 {
                let _some = ask(next).await;
            }
            let _changed = ask(change).await;
            let answer = ask(next).await;
            assert_eq!(answer.rows(), [[Value::Int32(wanted)]], "{change}");
        }
    });
}

#[test]
fn whoever_sets_a_sequence_gets_no_number_that_it_took_itself() {
    SimRuntime::with_seed(794).block_on(async {
        let cluster = cluster(794).await;
        let led = Led::new(&cluster, Way::Clear);
        let queries = Queries::new(&led);
        let next = "INSERT INTO t (a) VALUES (1) RETURNING id";
        for text in ["CREATE TABLE t (id SERIAL, a INT)", next] {
            let _made = queries.sql(HERE, text, &[]).await.unwrap();
        }
        led.cluster.pause(Duration::from_millis(1100)).await;
        // In a transaction it is not a node that takes them, but whoever asks.
        let numbered = async || {
            let mut within = queries.begin(HERE);
            let mut rows = Vec::new();
            for _ in 0..5 {
                let answer = within.ask(Text::sql(next), &BTreeMap::new()).await;
                rows.extend_from_slice(answer.unwrap().rows());
            }
            within.commit().await.unwrap();
            rows
        };
        let _some = numbered().await;
        let set = "SELECT setval('t_id_seq', 900, false)";
        let _set = queries.sql(HERE, set, &[]).await.unwrap();
        let wanted: Vec<_> = (900..905).map(|id| [Value::Int32(id)]).collect();
        assert_eq!(numbered().await, wanted);
    });
}
