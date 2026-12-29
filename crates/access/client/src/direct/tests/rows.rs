//! Queries whose rows the shards take on.

use std::collections::BTreeMap;
use std::convert::Infallible;
use std::sync::atomic::{AtomicU64, Ordering};

use futures_util::FutureExt as _;
use lara_graph::{EdgeLabel, NodeLabel};
use oleaph_consensus::Replicated as _;
use oleaph_consensus::Route;
use oleaph_data::{Record, Value as _};
use oleaph_gql::{
    Broken, Carried, Catalog, Fragment, Graph, Listing, Mark, Name, Named, Page, Paged, Parsed,
    Parted, Query, RecordOf, Stretch, Value,
};
use oleaph_graph::{Answer, Applied, Ask, Change, Ends, GlobalVertexId, Refusal, Vgp};
use oleaph_meta::Assurance;
use oleaph_shard::{Epoch, Shard, ShardId, SpaceId};
use oleaph_storage::group::beside;
use oleaph_storage::{Command, Deadline, End, Outcome, Span, TxnId, WriteBatch};
use parking_lot::Mutex;

use crate::direct::{Direct, Moment};
use crate::remote::tests::Fake;
use crate::remote::{AsOf, Call, Look, Reply, Sight, answer};
use crate::shards::{Error, Shards};

/// The partition that the second shard starts at.
const MIDDLE: u32 = 8;

/// The first key of the second shard.
fn middle() -> Vec<u8> {
    beside(Vgp::new(MIDDLE)).to_vec()
}

fn name(text: &str) -> Name {
    Name::new(text).unwrap()
}

/// Two shards of a graph, each with a replica that leads it.
pub(super) struct Halves {
    replicas: [Fake; 2],
    /// The first key of the second.
    middle: Vec<u8>,
    catalog: Catalog,
    /// Whether the client knows of the second yet.
    known: Mutex<bool>,
    /// The shard of each call that had it go on by itself.
    trips: Mutex<Vec<ShardId>>,
    /// How many transactions began.
    txns: AtomicU64,
}

impl Halves {
    pub(super) fn new() -> Self {
        Self::cut(middle())
    }

    /// Those of which the second starts at `middle`.
    pub(super) fn cut(middle: Vec<u8>) -> Self {
        let replica = |id, start: Vec<u8>, end| {
            let span = Span::new(start, end).unwrap();
            let shard = Shard::new(SpaceId::DEFAULT, ShardId::new(id), span, Epoch::new(1));
            Fake::of(shard, Route::Here)
        };
        let replicas = [
            replica(1, Vec::new(), End::Before(middle.clone())),
            replica(2, middle.clone(), End::Unbounded),
        ];
        let names = [
            Named::NodeLabel(name("N")),
            Named::EdgeLabel(name("R")),
            Named::Property(name("x")),
        ];
        Self {
            replicas,
            middle,
            catalog: Catalog::default().learn(&names).unwrap(),
            known: Mutex::new(true),
            trips: Mutex::default(),
            txns: AtomicU64::new(0),
        }
    }

    /// They, of replicas that make no copies of their state.
    pub(super) fn without_copies(self) -> Self {
        let replicas = self.replicas.map(Fake::without_copies);
        Self { replicas, ..self }
    }

    fn replica(&self, vgp: Vgp) -> &Fake {
        self.holder(&beside(vgp))
    }

    /// The replica that holds `key`.
    fn holder(&self, key: &[u8]) -> &Fake {
        &self.replicas[usize::from(key >= &self.middle[..])]
    }

    /// Has `key` hold `value`.
    pub(super) fn put(&self, key: Vec<u8>, value: Vec<u8>) {
        let replica = self.holder(&key);
        let _put = replica.apply(Command::Kv(WriteBatch::new().put(key, value)));
    }

    /// Whether `key` holds `value` now.
    pub(super) fn holds(&self, key: &[u8], value: &[u8]) -> bool {
        let got = Direct::new(self).get(SpaceId::DEFAULT, key);
        got.now_or_never().unwrap().unwrap().as_deref() == Some(value)
    }

    fn change(&self, vgp: Vgp, change: Change) -> Applied {
        let outcome = self.replica(vgp).apply(Command::Graph(change));
        let Outcome::Graphed {
            answer: Answer::Applied(applied),
            ..
        } = outcome
        else {
            panic!("{outcome:?}")
        };
        applied
    }

    /// Adds a node to partition `vgp`, whose `x` is `held`.
    pub(super) fn node(&self, vgp: u32, held: i64) -> GlobalVertexId {
        let vgp = Vgp::new(vgp);
        let label: NodeLabel = self.catalog.node_label(&name("N")).unwrap();
        let labels = vec![label];
        let Applied::Added(vertex) = self.change(vgp, Change::AddNode { vgp, labels }) else {
            panic!("a node is added")
        };
        let property = self.catalog.property(&name("x")).unwrap();
        let field = (property, Value::Int64(held).to_binary_bytes().unwrap());
        let record = Record::of([field]).unwrap().to_bytes();
        let batch = WriteBatch::new().put(RecordOf::vertex(vertex).key(), record);
        let _put = self.replica(vgp).apply(Command::Kv(batch));
        vertex
    }

    /// Adds an edge between two nodes.
    pub(super) fn edge(&self, from: GlobalVertexId, to: GlobalVertexId) {
        let edge = Change::AddEdge(Ends::new(from, self.related(), to));
        let added = Direct::new(self).change_graph(SpaceId::DEFAULT, edge);
        let added = added.now_or_never().unwrap().unwrap();
        assert_eq!(added, Answer::Applied(Applied::Linked));
    }

    /// The label of the edges.
    pub(super) fn related(&self) -> EdgeLabel {
        self.catalog.edge_label(&name("R")).unwrap()
    }

    /// What the first shard answers to `call`.
    pub(super) fn first(&self, call: Call) -> Reply {
        answer(&self.replicas[0], call).now_or_never().unwrap()
    }

    /// The shards that went on by themselves, since last asked.
    pub(super) fn trips(&self) -> Vec<u64> {
        let trips = std::mem::take(&mut *self.trips.lock());
        trips.into_iter().map(ShardId::get).collect()
    }

    /// Has the client know of the first shard only.
    pub(super) fn forget(&self) {
        *self.known.lock() = false;
    }

    /// Has the moment that queries read pass on both shards.
    pub(super) fn pass(&self) {
        for replica in &self.replicas {
            replica.tick(200);
        }
    }

    pub(super) fn query(&self, text: &str) -> Query {
        Query::new(&Parsed::gql(text).unwrap(), &self.catalog, &BTreeMap::new()).unwrap()
    }

    /// The one value that `text` comes to.
    pub(super) fn value(&self, text: &str) -> Value {
        let query = self.query(text);
        let graph = Moment::now(self, SpaceId::DEFAULT);
        let answered = async { query.spread(&graph).await?.answer(&self.catalog).await };
        let answered: Result<_, Broken<Error>> = answered.now_or_never().unwrap();
        let oleaph_gql::Answered::Named(answer) = answered.unwrap() else {
            panic!("a name is unknown")
        };
        answer.rows()[0][0].clone()
    }
}

impl Shards for Halves {
    fn locate(&self, _space: SpaceId, key: &[u8]) -> Option<ShardId> {
        let is_second = *self.known.lock() && key >= &self.middle[..];
        Some(ShardId::new(if is_second { 2 } else { 1 }))
    }

    fn located(&self, _space: SpaceId, key: &[u8]) -> Option<Shard> {
        self.known.lock().then(|| self.holder(key).shard())
    }

    fn assurance(&self, _space: SpaceId) -> Option<Assurance> {
        Some(Assurance::Cft)
    }

    async fn refresh(&self) -> Vec<Shard> {
        *self.known.lock() = true;
        Vec::new()
    }

    async fn call(&self, shard: ShardId, call: Call) -> Option<Reply> {
        if matches!(&call, Call::AsOf(asked) if matches!(asked.looks(), [Look::Rows(_) | Look::Walk(_) | Look::Common(_) | Look::Query(_)]))
        {
            self.trips.lock().push(shard);
        }
        let replica = &self.replicas[usize::from(shard == ShardId::new(2))];
        let reply = answer(replica, call).await;
        if matches!(reply, Reply::Misrouted(_)) {
            *self.known.lock() = true;
        }
        Some(reply)
    }

    fn now(&self) -> Deadline {
        Deadline::from_millis(100)
    }

    fn next_txn(&self) -> TxnId {
        TxnId::new(self.txns.fetch_add(1, Ordering::Relaxed).into())
    }
}

/// Four nodes, two on each shard, each pair with an edge between them.
fn pairs() -> Halves {
    let halves = Halves::new();
    let nodes = [(1, 1), (2, 10), (9, 100), (10, 1000)];
    let [a, b, c, d] = nodes.map(|(vgp, held)| halves.node(vgp, held));
    halves.edge(a, b);
    halves.edge(c, d);
    halves.pass();
    halves
}

const SUM: &str = "MATCH (a:N)-[:R]->(b) RETURN sum(a.x + 2 * b.x) AS all";

#[test]
fn each_shard_takes_on_the_rows_that_want_it() {
    let halves = pairs();
    assert_eq!(halves.value(SUM), Value::Int64(2121));
    let trips = [ShardId::new(1), ShardId::new(2)];
    assert_eq!(*halves.trips.lock(), trips, "a trip to each");
}

#[test]
fn a_shard_hands_rows_back_that_want_every_node() {
    let halves = pairs();
    let text = "MATCH (a:N) WHERE a.x > 0 CALL (a) { MATCH (b:N) RETURN b.x AS x } \
                RETURN sum(a.x * x) AS all";
    assert_eq!(halves.value(text), Value::Int64(1111 * 1111));
    assert!(!halves.trips.lock().is_empty(), "a shard was asked");
}

#[test]
fn rows_go_where_what_they_want_moved_to() {
    let halves = pairs();
    let fragment = sent(&halves.query(SUM), vec![1, 9]);
    halves.forget();
    let graph = Moment::now(&halves, SpaceId::DEFAULT);
    let carried = graph.carry(fragment.clone()).now_or_never().unwrap();
    let trips = [1, 1, 2].map(ShardId::new);
    assert_eq!(*halves.trips.lock(), trips, "once told");
    let again = graph.carry(fragment).now_or_never().unwrap();
    assert_eq!(carried.unwrap(), again.unwrap());
}

#[test]
fn a_shard_hands_rows_back_once_it_did_enough() {
    let halves = Halves::new();
    let hub = halves.node(1, 1);
    let spokes: Vec<_> = (0..200).map(|_| halves.node(2, 1)).collect();
    for spoke in spokes {
        halves.edge(hub, spoke);
        halves.edge(spoke, hub);
    }
    halves.pass();
    let found = halves.value(
        "MATCH (a:N)-[:R]->(b)-[:R]->(c)-[:R]->(d) \
         WHERE a.x = 1 RETURN count(ELEMENT_ID(b) = ELEMENT_ID(d)) AS all",
    );
    assert_eq!(found, Value::Int64(2 * 200 * 200));
    let trips = halves.trips.lock().len();
    // A turn a trip takes nine.
    assert!((2..7).contains(&trips), "{trips} trips of many turns each");
}

#[test]
fn a_shard_refuses_rows_it_cannot_read_and_too_many() {
    let halves = pairs();
    let ask = |replica: &Fake, bytes: Vec<u8>| {
        let call = Call::AsOf(AsOf::new(
            Deadline::from_millis(100),
            vec![Look::Rows(bytes)],
        ));
        answer(replica, call).now_or_never().unwrap()
    };
    let garbled = ask(&halves.replicas[0], vec![0xFF; 3]);
    assert!(matches!(garbled, Reply::Failed(_)), "{garbled:?}");
    let query = halves.query(SUM);
    let rows = |rows| sent(&query, vec![1; rows]).encode().unwrap();
    let most = ask(&halves.replicas[0], rows(1024));
    assert!(matches!(most, Reply::AsOf(_)), "{most:?}");
    let more = ask(&halves.replicas[0], rows(1025));
    assert!(matches!(more, Reply::Failed(_)), "{more:?}");
    assert!(
        matches!(ask(&halves.replicas[1], rows(1)), Reply::Misrouted(_)),
        "the other shard"
    );
}

#[test]
fn an_answer_that_is_no_rows_fails_the_query() {
    let fragment = sent(&pairs().query(SUM), vec![1]);
    for sight in [Sight::Value(None), Sight::Rows(vec![9])] {
        let shards = super::Scripted::new([Reply::AsOf(vec![sight])]);
        let graph = Moment::now(&shards, SpaceId::DEFAULT);
        let carried = graph.carry(fragment.clone()).now_or_never().unwrap();
        assert!(matches!(carried, Err(Error::Failed(_))), "{carried:?}");
    }
}

/// The rows that `query` first sends to the shards, over a graph of the
/// first node of each of `partitions`.
fn sent(query: &Query, partitions: Vec<u32>) -> Fragment {
    let caught = Caught {
        partitions,
        sent: Mutex::default(),
    };
    let _stopped = query.spread(&caught).now_or_never().unwrap();
    caught.sent.into_inner().unwrap()
}

/// A graph of a few nodes, that keeps the rows it is to carry.
struct Caught {
    partitions: Vec<u32>,
    sent: Mutex<Option<Fragment>>,
}

impl Graph for Caught {
    type Error = Infallible;

    async fn read<A: Ask + Send + Sync>(
        &self,
        asks: &[A],
    ) -> Result<Vec<Result<A::Found, Refusal>>, Infallible> {
        assert!(asks.is_empty(), "nothing is read here");
        Ok(Vec::new())
    }

    async fn records(&self, records: &[RecordOf]) -> Result<Vec<Option<Vec<u8>>>, Infallible> {
        panic!("{records:?}")
    }

    async fn vertices(&self, _: Option<NodeLabel>) -> Result<Vec<GlobalVertexId>, Infallible> {
        let first = lara_graph::NodeId::new(0);
        let vertex = |vgp| GlobalVertexId::new(Vgp::new(vgp), first);
        Ok(self.partitions.iter().copied().map(vertex).collect())
    }

    async fn listing(&self, stretches: &[Stretch]) -> Result<Listing, Infallible> {
        assert!(stretches.is_empty(), "there is no index");
        Ok(Listing {
            mark: Mark::default(),
            entries: Vec::new(),
        })
    }

    async fn paged(&self, pages: &[Page]) -> Result<Vec<Paged>, Infallible> {
        panic!("there is no index: {pages:?}")
    }
}

impl Parted for Caught {
    async fn carry(&self, fragment: Fragment) -> Result<Carried, Infallible> {
        *self.sent.lock() = Some(fragment);
        Ok(Carried::default())
    }
}
