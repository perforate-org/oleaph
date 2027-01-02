//! Replicas over real QUIC connections on the loopback interface.
#![expect(
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "test code: a failure should panic with context"
)]

use std::collections::BTreeMap;
use std::io::ErrorKind;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use oleaph_client::{
    Audited, Call as ClientCall, Chunk, ChunkName, Client, Collected, Collector, Coordinator,
    Direct, Error as ClientError, Hit, Part, Reach as _, Reply, Request as ClientRequest, Search,
    Shards as _, Share, Sharing, Transacted,
};
use oleaph_consensus::Replicated as _;
use oleaph_crypto::{NodeSecret, ResistantKey};
use oleaph_meta::{
    Answer, Ask as _, Call, Meta, MetaError, Placement, Registry, Reported, SpaceName,
};
use oleaph_net::{
    Endpoint, Holding as _, Leading, Offer, Quic, Replica, Server, Steer, Steered, Store, Telling,
    Unsearched, Wall,
};
use oleaph_raft::{
    Backup, Card, Compaction, Connection as _, Failure, Member, Message, NodeId, Peer, Progress,
    Refusal, Request, Response, Role, Settings, Transport as _,
};
use oleaph_shard::{ShardId, SpaceId};
use oleaph_storage::{Command, Outcome, Version, WriteBatch};

const LOOPBACK: &str = "127.0.0.1:0";

/// One node's store and its server.
struct Node {
    store: Store,
    quic: Quic,
    peer: Peer,
    server: Server,
    _dir: tempfile::TempDir,
}

fn secret(id: u64) -> NodeSecret {
    NodeSecret::from_seed([u8::try_from(id).unwrap(); 32])
}

fn key(id: u64) -> ResistantKey {
    secret(id).transport_key()
}

fn config() -> Settings {
    Settings::default().compacting(Compaction::every(20))
}

impl Node {
    /// The node's replica of the first shard, once it holds one.
    fn first(&self) -> Option<Arc<Replica>> {
        self.store
            .replicas()
            .into_iter()
            .find(|replica| replica.shard_id() == ShardId::FIRST)
    }

    fn replica(&self) -> Arc<Replica> {
        self.first().unwrap()
    }

    /// The node's replica of the meta shard, once it holds one.
    fn meta(&self) -> Option<Arc<Replica>> {
        self.store
            .replicas()
            .into_iter()
            .find(|replica| replica.shard_id() == ShardId::META)
    }
}

/// Starts node `id`, trusting `bootstrap` until it has a membership.
fn start(id: u64, bootstrap: &[u64]) -> Node {
    start_serving(id, bootstrap, &[])
}

/// Starts node `id` as [`start`] does, serving the clients `clients` too.
fn start_serving(id: u64, bootstrap: &[u64], clients: &[u64]) -> Node {
    let member = Member::new(NodeId::new(id), secret(id));
    let trusted = bootstrap
        .iter()
        .map(|other| (NodeId::new(*other), key(*other)))
        .collect();
    let endpoint = Endpoint::bind(LOOPBACK.parse().unwrap(), member.secret(), trusted)
        .unwrap()
        .with_clients(clients.iter().map(|client| key(*client)).collect());
    let peer = member.peer(endpoint.local_addr().unwrap());
    let dir = tempfile::tempdir().unwrap();
    let located = member.at(peer.addr());
    let store = Store::open(located, dir.path(), config(), endpoint.transport()).unwrap();
    let quic = endpoint.transport();
    let server = endpoint.serve(store.inbox()).unwrap();
    Node {
        store,
        quic,
        peer,
        server,
        _dir: dir,
    }
}

/// How many times a test asks again of a live cluster, each time once
/// something changed, before it gives up.
const ATTEMPTS: usize = 100;

/// Waits until `check` holds, looking again each time where `watched`
/// stands changes: what `check` looks at moves only as replicas do.
async fn until(watched: &Replica, mut check: impl FnMut() -> bool) {
    loop {
        let change = watched.changes();
        if check() {
            return;
        }
        change.await.unwrap();
    }
}

/// A replica of the first shard the nodes hold, to watch.
fn watched(nodes: &BTreeMap<u64, Node>) -> Arc<Replica> {
    nodes.values().find_map(Node::first).unwrap()
}

/// The leader of the first shard, once one leads: the leader seen, since
/// a replica may step down between two looks.
async fn elected(nodes: &BTreeMap<u64, Node>) -> Arc<Replica> {
    let watched = watched(nodes);
    loop {
        let change = watched.changes();
        if let Some(leader) = leader(nodes) {
            return leader;
        }
        change.await.unwrap();
    }
}

fn leader(nodes: &BTreeMap<u64, Node>) -> Option<Arc<Replica>> {
    nodes
        .values()
        .filter_map(Node::first)
        .filter(|replica| replica.status().role() == Role::Leader)
        .max_by_key(|replica| replica.status().term())
}

async fn three_nodes() -> BTreeMap<u64, Node> {
    let ids = [1, 2, 3];
    let mut nodes = BTreeMap::new();
    for id in ids {
        drop(nodes.insert(id, start(id, &ids)));
    }
    let voters: Vec<(NodeId, Peer)> = nodes
        .iter()
        .map(|(id, node)| (NodeId::new(*id), node.peer.clone()))
        .collect();
    nodes[&1].store.found(voters).unwrap();
    let _leader = elected(&nodes).await;
    nodes
}

async fn write(nodes: &BTreeMap<u64, Node>, key: &str) {
    for _ in 0..ATTEMPTS {
        let replica = elected(nodes).await;
        let change = replica.changes();
        if replica.write(WriteBatch::new().put(key, "v")).await.is_ok() {
            return;
        }
        // It no longer leads: it learns so as it stands otherwise.
        change.await.unwrap();
    }
    panic!("no leader took {key}");
}

/// Makes the membership change `change` on the leader until `done`
/// holds there: a leader change under load may discard it, and the leader
/// after may hold it or not.
async fn change_membership(
    nodes: &BTreeMap<u64, Node>,
    what: &str,
    done: impl Fn(&Replica) -> bool,
    change: impl AsyncFn(&Replica) -> oleaph_raft::Result<u64>,
) {
    for _ in 0..ATTEMPTS {
        let replica = elected(nodes).await;
        if done(&replica) {
            return;
        }
        let changed = replica.changes();
        let _tried = change(&replica).await;
        changed.await.unwrap();
    }
    panic!("no leader made the change: {what}");
}

/// How long a whole test may take: a broken replica hangs instead of
/// failing, and should fail.
/// A passing run takes well under a second.
const TEST_TIMEOUT: Duration = Duration::from_secs(15);

async fn within(test: impl Future<Output = ()>) {
    tokio::time::timeout(TEST_TIMEOUT, test)
        .await
        .unwrap_or_else(|_| panic!("the test did not finish within {TEST_TIMEOUT:?}"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn replicas_elect_replicate_and_change_membership_over_quic() {
    within(membership_changes()).await;
}

async fn membership_changes() {
    let mut nodes = three_nodes().await;
    for index in 0..40 {
        write(&nodes, &format!("key-{index}")).await;
    }
    let read = leader(&nodes)
        .unwrap()
        .read(|state| state.kv().get(b"key-39").unwrap().is_some())
        .await
        .unwrap();
    assert!(read, "a linearizable read sees the write");
    for node in nodes.values() {
        let replica = node.store.opened(ShardId::FIRST).await;
        until(&replica, || {
            replica.read_local(|state| state.kv().get(b"key-39").unwrap().is_some())
        })
        .await;
    }

    // Node 4 trusts the founders, and key 9, until it learns the
    // membership. A connection key 9 keeps to it, which it posts on too,
    // is closed once it learns.
    let newcomer = start(4, &[1, 2, 3, 9]);
    let (_nine, mut kept) = keep_connection(9, (4, &newcomer)).await;
    let peer = newcomer.peer.clone();
    drop(nodes.insert(4, newcomer));
    let four = NodeId::new(4);
    change_membership(
        &nodes,
        "add node 4",
        |replica| replica.progress(four) != Progress::Stranger,
        async |replica| replica.add_learner(four, peer.clone()).await,
    )
    .await;
    let caught_up = |replica: &Replica| replica.progress(four) == Progress::CaughtUp;
    for _ in 0..ATTEMPTS {
        let replica = elected(&nodes).await;
        let change = replica.changes();
        if caught_up(&replica) {
            break;
        }
        change.await.unwrap();
    }
    let fourth = nodes[&4].store.opened(ShardId::FIRST).await;
    until(&fourth, || fourth.members().peer(four).is_some()).await;
    assert!(
        closes(&mut kept, 9).await,
        "a key no longer trusted is cut off"
    );
    change_membership(
        &nodes,
        "promote node 4",
        |replica| replica.progress(four) == Progress::Voter,
        async |replica| replica.promote(four).await,
    )
    .await;
    let status = nodes[&4].replica().status();
    assert!(
        status.snapshot().is_some(),
        "node 4 received a snapshot over QUIC: {status:?}"
    );
    assert!(
        nodes[&4]
            .replica()
            .read_local(|state| state.kv().get(b"key-0").unwrap().is_some()),
        "node 4 holds the early writes"
    );

    // A follower leaves; the rest, node 4 among them, carry on.
    let leaving = nodes
        .iter()
        .find(|(id, node)| **id != 4 && node.replica().status().role() != Role::Leader)
        .map(|(id, _)| *id)
        .unwrap();
    let left = NodeId::new(leaving);
    change_membership(
        &nodes,
        "remove a follower",
        |replica| replica.progress(left) == Progress::Stranger,
        async |replica| replica.remove(left).await,
    )
    .await;
    let gone = nodes.remove(&leaving).unwrap();
    gone.store.shutdown().unwrap();

    until(&fourth, || fourth.members().peer(left).is_none()).await;
    shut_out(leaving, &nodes[&4]).await;
    write(&nodes, "after").await;
    until(&fourth, || {
        fourth.read_local(|state| state.kv().get(b"after").unwrap().is_some())
    })
    .await;
    let voters = voters(&leader(&nodes).unwrap());
    assert_eq!(voters.len(), 3, "three voters: {voters:?}");
    assert!(voters.contains(&four), "node 4 votes");
    for node in nodes.into_values() {
        node.store.shutdown().unwrap();
    }
}

/// A connection the key of node `from` opens to `to`, on which it posts
/// as well as calls; and its endpoint, which keeps it.
async fn keep_connection(from: u64, to: (u64, &Node)) -> (Endpoint, oleaph_net::QuicLink) {
    let (id, to) = to;
    let endpoint =
        Endpoint::bind(LOOPBACK.parse().unwrap(), &secret(from), BTreeMap::new()).unwrap();
    let mut kept = endpoint.transport().connect(NodeId::new(id), &to.peer);
    kept.post(mail_from(from), Duration::from_secs(2)).await;
    let answered = kept.call(mail_from(from), Duration::from_secs(2)).await;
    assert!(answered.is_ok(), "a trusted key is answered: {answered:?}");
    (endpoint, kept)
}

/// Checks that the key of node `leaving`, which left, opens no
/// connection to node 4.
async fn shut_out(leaving: u64, four: &Node) {
    // Its key no longer opens a connection to the rest.
    let former =
        Endpoint::bind(LOOPBACK.parse().unwrap(), &secret(leaving), BTreeMap::new()).unwrap();
    let mut link = former.transport().connect(NodeId::new(4), &four.peer);
    let refused = link.call(mail_from(leaving), Duration::from_secs(2)).await;
    assert!(refused.is_err(), "a node that left is cut off");
}

/// Whether `kept` is closed on its next call: that call fails, and so
/// does the next, rather than going unanswered on a connection left open.
async fn closes(kept: &mut oleaph_net::QuicLink, from: u64) -> bool {
    let first = kept.call(mail_from(from), Duration::from_secs(2)).await;
    let again = kept.call(mail_from(from), Duration::from_secs(2)).await;
    matches!(
        (first, again),
        (Err(Failure::Unreachable(_)), Err(Failure::Unreachable(_)))
    )
}

/// Who votes in `replica`'s shard, as it knows.
fn voters(replica: &Replica) -> Vec<NodeId> {
    let members = replica.members();
    members
        .peers()
        .map(|(id, _)| id)
        .filter(|id| members.votes(*id))
        .collect()
}

/// No mail, from `sender`.
fn mail_from(sender: u64) -> Message {
    let peer = Peer::new(LOOPBACK.parse().unwrap(), key(sender));
    let mail = Request::Mail {
        from: NodeId::new(sender),
        peer: Card::of(&peer),
        mails: Vec::new(),
    };
    Message::new(ShardId::FIRST, mail)
}

//= docs/architecture.md#consensus
//# know each other by their public keys
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn only_trusted_keys_get_through_and_only_as_themselves() {
    within(authentication()).await;
}

async fn authentication() {
    let target = start(1, &[1, 2]);
    let deadline = Duration::from_secs(5);

    // A trusted peer is answered.
    let trusted = Endpoint::bind(LOOPBACK.parse().unwrap(), &secret(2), BTreeMap::new()).unwrap();
    let mut member = trusted.transport().connect(NodeId::new(1), &target.peer);
    let answer = member.call(mail_from(2), deadline).await.unwrap();
    assert_eq!(answer, Response::Received, "answered");

    // The same peer claiming to be someone else is refused.
    let forged = member.call(mail_from(3), deadline).await.unwrap();
    assert!(
        matches!(forged, Response::Refused(Refusal::Forged)),
        "forged: {forged:?}"
    );

    // A key the target does not trust cannot connect.
    let stranger = Endpoint::bind(LOOPBACK.parse().unwrap(), &secret(9), BTreeMap::new()).unwrap();
    let mut unknown = stranger.transport().connect(NodeId::new(1), &target.peer);
    let rejected = unknown.call(mail_from(9), deadline).await;
    assert!(
        matches!(rejected, Err(Failure::Unreachable(_))),
        "stranger: {rejected:?}"
    );

    // A server that does not hold the expected key is not trusted either.
    let impostor = Peer::new(target.peer.addr(), key(3));
    let mut misled = trusted.transport().connect(NodeId::new(1), &impostor);
    let unverified = misled.call(mail_from(2), deadline).await;
    assert!(
        matches!(unverified, Err(Failure::Unreachable(_))),
        "impostor: {unverified:?}"
    );

    // Nothing listens: unreachable, not a hang.
    let closed: SocketAddr = {
        let socket = std::net::UdpSocket::bind(LOOPBACK).unwrap();
        socket.local_addr().unwrap()
    };
    let mut nowhere = trusted
        .transport()
        .connect(NodeId::new(1), &Peer::new(closed, key(1)));
    let silent = nowhere.call(mail_from(2), Duration::from_millis(300)).await;
    assert!(silent.is_err(), "nobody there: {silent:?}");
    // A client learns that its request got to no node.
    let request = ClientRequest::Map;
    let unheard = trusted
        .transport()
        .reach(NodeId::new(1), &Peer::new(closed, key(1)), &request)
        .await;
    assert_eq!(
        unheard.map_err(|error| error.kind()),
        Err(ErrorKind::NotConnected),
        "not sent"
    );

    // Dropping the server closes the endpoint.
    let Node { store, server, .. } = target;
    drop(server);
    let gone = member.call(mail_from(2), deadline).await;
    assert!(gone.is_err(), "the server is gone: {gone:?}");
    store.shutdown().unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn any_node_runs_calls_on_the_meta_shards_leader() {
    within(meta_calls()).await;
}

/// What `call` answers once the meta shard has a leader that `replica`'s
/// node knows and can reach: a term may end between any two calls, a node
/// may hear of a leader before the membership that says where it is, and
/// a call that no leader took changed nothing.
async fn led<T, F>(replica: &Replica, call: impl Fn() -> F) -> T
where
    F: Future<Output = Result<T, MetaError>>,
{
    for _ in 0..ATTEMPTS {
        let change = replica.changes();
        match call().await {
            Err(MetaError::NoLeader | MetaError::Unreachable { .. }) => change.await.unwrap(),
            answered => return answered.unwrap(),
        }
    }
    panic!("no leader kept its term");
}

async fn meta_calls() {
    let nodes = three_nodes().await;
    let meta_leader = || {
        nodes
            .values()
            .filter_map(Node::meta)
            .find(|replica| replica.status().role() == Role::Leader)
    };
    let founders = nodes[&1].store.opened(ShardId::META).await;
    until(&founders, || meta_leader().is_some()).await;
    let mut taken = Vec::new();
    let mut reported = Vec::new();
    for node in nodes.values() {
        // A node opens its replica of the meta shard once it hears of it.
        let replica = node.store.opened(ShardId::META).await;
        let meta = Meta::new(&replica, &node.quic);
        taken.push(led(&replica, || meta.allocate()).await.get());
        let first = Placement::of(&node.replica());
        reported.push(led(&replica, || meta.report(&first)).await);
        let registry = led(&replica, || meta.registry()).await;
        let recorded = registry.placement(ShardId::FIRST).unwrap();
        assert_eq!(
            recorded.replicas().len(),
            3,
            "recorded through {}",
            node.peer
        );
    }
    assert_eq!(taken, [2, 3, 4], "an id for each, wherever it was asked");
    let once = [Reported::Recorded, Reported::Stale, Reported::Stale];
    assert_eq!(reported, once, "recorded once");

    // Another may lead by the time the follower answers: asked again.
    for _ in 0..ATTEMPTS {
        let change = founders.changes();
        let leader = meta_leader().map(|replica| replica.id());
        let (follower, node) = nodes
            .iter()
            .find(|(id, _)| Some(NodeId::new(**id)) != leader)
            .unwrap();
        let asker = &nodes[if *follower == 1 { &2 } else { &1 }];
        let answer = asker
            .quic
            .ask(NodeId::new(*follower), &node.peer, &Call::Registry)
            .await
            .unwrap();
        if leader.is_some() && answer == Answer::NotLeader(leader) {
            return;
        }
        change.await.unwrap();
    }
    panic!("a follower names the leader");
}

//= docs/cluster.md#clients
//# A trusted client can read everything the node holds, but cannot take part
//# in consensus.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_trusted_client_writes_and_reads_through_the_leader() {
    Box::pin(within(client_requests())).await;
}

/// Asks node `target` for `call` on the first shard, following the leader
/// each node names, until one answers otherwise. A call that a leader
/// dropped when it lost its term, or that reached a node not yet holding
/// the shard, is asked again: the calls here write the same value again
/// or only read, so applying one twice changes nothing.
async fn on_leader(
    (client, nodes): (&Quic, &BTreeMap<u64, Node>),
    peers: &BTreeMap<NodeId, Peer>,
    mut target: NodeId,
    call: &ClientCall,
) -> Reply {
    for _ in 0..ATTEMPTS {
        // A node that names no leader learns of one as its replica moves.
        let change = nodes[&target.get()]
            .store
            .opened(ShardId::FIRST)
            .await
            .changes();
        let request = ClientRequest::Shard(ShardId::FIRST, call.clone());
        let reply = client
            .reach(target, &peers[&target], &request)
            .await
            .unwrap();
        let Some(hint) = reply.redirect() else {
            return reply;
        };
        match hint {
            Some(leader) => target = leader,
            None => change.await.unwrap(),
        }
    }
    panic!("no leader answered {call:?}");
}

/// The map `node` gives once it knows the shards, as its replica of the
/// meta shard learns them.
async fn mapped(client: &Quic, (id, node): (NodeId, &Node)) -> (Registry, BTreeMap<NodeId, Peer>) {
    let meta = node.store.opened(ShardId::META).await;
    for _ in 0..ATTEMPTS {
        let change = meta.changes();
        let reply = client
            .reach(id, &node.peer, &ClientRequest::Map)
            .await
            .unwrap();
        if let Reply::Map { registry, peers } = reply {
            return (*registry, peers);
        }
        change.await.unwrap();
    }
    panic!("no map from {id:?}");
}

/// A node that split a shard tells of its halves at once: nobody reports them
/// to the meta shard here.
async fn a_node_tells_of_the_halves_it_split(client: &Quic, nodes: &BTreeMap<u64, Node>) {
    let right = ShardId::new(50);
    for _ in 0..ATTEMPTS {
        let leader = elected(nodes).await;
        let change = leader.changes();
        let node = &nodes[&leader.id().get()];
        if node.store.split(ShardId::FIRST, b"m", right).await.is_err() {
            // It no longer leads.
            change.await.unwrap();
            continue;
        }
        let (registry, _) = mapped(client, (leader.id(), node)).await;
        let map = registry.map(SpaceId::DEFAULT).unwrap();
        assert_eq!(map.locate(b"z").id(), right, "{registry:?}");
        assert_eq!(map.locate(b"a").id(), ShardId::FIRST, "{registry:?}");
        return;
    }
    panic!("no leader split the shard");
}

/// The connection kept for node 1 serves only node 1 as reached at that
/// peer: one that names another key there is reached afresh, and fails
/// the handshake.
async fn a_kept_connection_serves_one_peer(client: &Quic, nodes: &BTreeMap<u64, Node>) {
    let first = NodeId::new(1);
    let mistaken = Peer::new(nodes[&1].peer.addr(), nodes[&2].peer.key().clone());
    // Node 1 answered the map, and maybe others as leaders.
    let kept = client.kept_connections();
    assert!(kept >= 1, "kept, to node 1 at least");
    let mistook = client.reach(first, &mistaken, &ClientRequest::Map).await;
    assert!(mistook.is_err(), "another key: {mistook:?}");
    assert_eq!(
        client.kept_connections(),
        kept.saturating_sub(1),
        "the failed one forgotten"
    );
}

/// A client inside node 1 asks node 1 directly, even at a peer the
/// network would refuse, and the other nodes over QUIC.
async fn a_node_reaches_itself_without_the_network(nodes: &BTreeMap<u64, Node>) {
    let first = NodeId::new(1);
    let near = nodes[&1].server.near(first);
    // Node 2's address under node 1's key: no handshake gets through.
    let refused = Peer::new(nodes[&2].peer.addr(), key(1));
    let itself = near.reach(first, &refused, &ClientRequest::Map).await;
    assert!(
        matches!(itself, Ok(Reply::Map { .. })),
        "itself: {itself:?}"
    );
    let second = NodeId::new(2);
    let other = near
        .reach(second, &nodes[&2].peer, &ClientRequest::Map)
        .await;
    assert!(matches!(other, Ok(Reply::Map { .. })), "another: {other:?}");
    let mistaken = Peer::new(nodes[&1].peer.addr(), key(2));
    let over = near.reach(second, &mistaken, &ClientRequest::Map).await;
    assert!(over.is_err(), "over the network: {over:?}");
}

/// Finds one passage in the first shard.
#[derive(Debug)]
struct Searched;

impl oleaph_net::Searching for Searched {
    fn search(&self, shard: ShardId, search: &Search) -> Result<Vec<Hit>, Unsearched> {
        if shard != ShardId::FIRST {
            return Err(Unsearched::Unindexed);
        }
        Ok(vec![Hit::new(
            b"k".to_vec(),
            0,
            search.query().to_owned(),
            u64::from(search.most()),
        )])
    }

    fn index(&self, _shard: ShardId) -> oleaph_storage::Searched {
        oleaph_storage::Searched::NONE
    }
}

/// Places the passages it is asked to last first, or fails on a question
/// of nothing.
#[derive(Debug)]
struct Reversed;

impl oleaph_net::Judges for Reversed {
    fn judge<'a>(
        &'a self,
        judging: &'a oleaph_client::Judging,
    ) -> std::pin::Pin<
        Box<dyn Future<Output = Result<Vec<oleaph_client::Placed>, String>> + Send + 'a>,
    > {
        Box::pin(async move {
            if judging.question().is_empty() {
                return Err("no question".to_owned());
            }
            Ok((0..judging.passages().len())
                .rev()
                .map(|place| oleaph_client::Placed::new(u16::try_from(place).unwrap(), 1))
                .collect())
        })
    }
}

/// A node answers a client's search with what searches its shards once
/// one is given: none before, and none for a shard it holds no replica
/// of or keeps no index of. It orders a judged search's passages with
/// its judge once it is given one.
async fn a_node_searches_with_what_it_was_given(client: &Quic, nodes: &BTreeMap<u64, Node>) {
    let first = NodeId::new(1);
    let peer = &nodes[&1].peer;
    let search = |shard| ClientRequest::Shard(shard, ClientCall::Search(Search::new("tea", 3)));
    let asked = client.reach(first, peer, &search(ShardId::FIRST)).await;
    assert_eq!(asked.unwrap(), Reply::NoReplica, "nothing searches yet");
    nodes[&1].server.search_with(Arc::new(Searched));
    let Reply::Found(shard, hits) = client
        .reach(first, peer, &search(ShardId::FIRST))
        .await
        .unwrap()
    else {
        panic!("not found");
    };
    assert_eq!(shard.id(), ShardId::FIRST, "the shard as the node holds it");
    assert_eq!(
        hits,
        vec![Hit::new(b"k".to_vec(), 0, "tea".to_owned(), 3)],
        "what it found"
    );
    let elsewhere = client.reach(first, peer, &search(ShardId::new(99))).await;
    assert_eq!(elsewhere.unwrap(), Reply::NoReplica, "no replica");
    let judging = |question: &str| {
        ClientRequest::Judge(oleaph_client::Judging::new(
            question,
            vec!["green".to_owned(), "black".to_owned()],
        ))
    };
    let unjudged = client.reach(first, peer, &judging("tea?")).await;
    assert_eq!(
        unjudged.unwrap(),
        Reply::Failed("this node runs no judge".to_owned()),
        "no judge yet"
    );
    nodes[&1].server.judge_with(Arc::new(Reversed));
    let judged = client.reach(first, peer, &judging("tea?")).await;
    assert_eq!(
        judged.unwrap(),
        Reply::Judged(vec![
            oleaph_client::Placed::new(1, 1),
            oleaph_client::Placed::new(0, 1)
        ]),
        "as its judge placed them"
    );
    let failed = client.reach(first, peer, &judging("")).await;
    assert_eq!(
        failed.unwrap(),
        Reply::Failed("no question".to_owned()),
        "why"
    );
}

/// What nodes serve beside their replicas of the shards: searches and
/// chunks.
async fn beside_the_shards(
    client: &Quic,
    routed: &Client<Quic, Wall>,
    nodes: &BTreeMap<u64, Node>,
) {
    a_node_searches_with_what_it_was_given(client, nodes).await;
    a_leader_runs_the_queries_sent_to_it(client, nodes).await;
    nodes_keep_chunks_once_given_a_place(routed, nodes).await;
}

/// Says a query backwards, or falls over one of nothing.
#[derive(Debug)]
struct Backwards;

impl oleaph_net::Running for Backwards {
    fn run(
        self: Arc<Self>,
        mut queries: Vec<u8>,
        _gone: oleaph_net::Gone,
    ) -> std::pin::Pin<Box<dyn Future<Output = Vec<u8>> + Send>> {
        Box::pin(async move {
            assert!(!queries.is_empty(), "nothing to run");
            queries.reverse();
            queries
        })
    }
}

/// The leader of a shard runs the queries sent to it with what it was given,
/// for as long as that is kept, and the others name the leader. When the
/// run falls over, nobody can tell what it did.
async fn a_leader_runs_the_queries_sent_to_it(client: &Quic, nodes: &BTreeMap<u64, Node>) {
    let peers: BTreeMap<_, _> = nodes
        .iter()
        .map(|(id, node)| (NodeId::new(*id), node.peer.clone()))
        .collect();
    let ask = |queries: &[u8]| ClientCall::Run(queries.to_vec());
    let first = NodeId::new(1);
    let none = Reply::Failed("this node runs no queries".to_owned());
    let asked = on_leader((client, nodes), &peers, first, &ask(b"abc")).await;
    assert_eq!(asked, none, "nothing runs them yet");
    let running: Arc<dyn oleaph_net::Running> = Arc::new(Backwards);
    for node in nodes.values() {
        node.server.run_with(Arc::downgrade(&running));
    }
    for id in peers.keys() {
        let ran = on_leader((client, nodes), &peers, *id, &ask(b"abc")).await;
        assert_eq!(ran, Reply::Ran(b"cba".to_vec()), "asked of {id:?} first");
    }
    let leader = elected(nodes).await.id();
    let fell = ClientRequest::Shard(ShardId::FIRST, ask(b""));
    let fell = client.reach(leader, &peers[&leader], &fell).await.unwrap();
    assert_eq!(fell, Reply::Discarded(None), "it may have run");
    let nowhere = ClientRequest::Shard(ShardId::new(99), ask(b"abc"));
    let nowhere = client.reach(first, &peers[&first], &nowhere).await;
    assert_eq!(nowhere.unwrap(), Reply::NoReplica, "no replica");
    drop(running);
    let after = on_leader((client, nodes), &peers, first, &ask(b"abc")).await;
    assert_eq!(after, none, "nothing runs them any more");
}

/// Parts of chunks kept in memory, by space and chunk.
#[derive(Debug)]
struct Kept {
    kept: std::sync::Mutex<BTreeMap<(SpaceId, ChunkName), Share>>,
    offer: Offer,
}

impl Kept {
    const fn new(offer: Offer) -> Self {
        Self {
            kept: std::sync::Mutex::new(BTreeMap::new()),
            offer,
        }
    }
}

impl oleaph_net::Holding for Kept {
    fn offer(&self) -> Offer {
        self.offer
    }

    fn hold(&self, space: SpaceId, share: &Share) -> std::io::Result<()> {
        let mut kept = self
            .kept
            .lock()
            .map_err(|_| std::io::Error::other("poisoned"))?;
        drop(kept.insert((space, share.chunk()), share.clone()));
        drop(kept);
        Ok(())
    }

    fn give(&self, space: SpaceId, name: ChunkName, part: Part) -> std::io::Result<Option<Share>> {
        let shares = self.shares(space, name)?;
        Ok(shares.into_iter().find(|share| share.part() == part))
    }

    fn shares(&self, space: SpaceId, name: ChunkName) -> std::io::Result<Vec<Share>> {
        let kept = self
            .kept
            .lock()
            .map_err(|_| std::io::Error::other("poisoned"))?;
        Ok(kept.get(&(space, name)).cloned().into_iter().collect())
    }

    fn affirm(
        &self,
        space: SpaceId,
        name: ChunkName,
        part: Part,
    ) -> std::io::Result<Option<ChunkName>> {
        let given = self.give(space, name, part)?;
        Ok(given.map(|share| share.chunk()))
    }
}

/// A node works on a read no longer than someone waits for it: on one that waits for
/// a key to be written, for far less than it may wait.
async fn a_read_ends_with_its_asker(
    (client, nodes): (&Quic, &BTreeMap<u64, Node>),
    peers: &BTreeMap<NodeId, Peer>,
) {
    let long = Duration::from_secs(10);
    let waits = ClientCall::Await {
        keys: vec![b"never".to_vec()],
        within: long,
    };
    let first = NodeId::new(1);
    let replica = nodes[&1].first().unwrap();
    let idle = Arc::strong_count(&replica);
    let holds = async |check: fn(&usize, &usize) -> bool| {
        while !check(&Arc::strong_count(&replica), &idle) {
            tokio::task::yield_now().await;
        }
    };
    let request = ClientRequest::Shard(ShardId::FIRST, waits);
    let asking = client.reach(first, &peers[&first], &request);
    tokio::select! {
        answer = asking => panic!("answered before it waited: {answer:?}"),
        () = holds(usize::gt) => {}
    }
    let ended = tokio::time::timeout(long.div_f32(2.0), holds(usize::le)).await;
    assert!(ended.is_ok(), "still worked on, with no one to answer");
}

/// A client asks the meta shard who controls a space, but nothing a
/// node asks it, and takes no part in replication.
async fn a_client_makes_no_call_of_a_node(client: &Quic, nodes: &BTreeMap<u64, Node>) {
    let (first, peer) = (NodeId::new(1), &nodes[&1].peer);
    let controls = Call::Controllers(SpaceName::default_name());
    let told = client.ask(first, peer, &controls).await.unwrap();
    assert!(
        matches!(told, Answer::Controlling(_) | Answer::NotLeader(_)),
        "who controls it: {told:?}"
    );
    let barred = client.ask(first, peer, &Call::Allocate).await;
    assert!(
        !matches!(barred, Ok(Answer::Allocated(_) | Answer::NotLeader(_))),
        "a node's call: {barred:?}"
    );

    for (id, node) in nodes {
        let copy = client.copy(NodeId::new(*id), &node.peer, ShardId::FIRST);
        assert_eq!(copy.await.unwrap(), None, "a copy of a shard");
    }

    // A client may not take part in replication.
    let mut link = client.connect(first, peer);
    let refused = link
        .call(mail_from(7), Duration::from_secs(5))
        .await
        .unwrap();
    assert!(
        matches!(refused, Response::Refused(Refusal::Forged)),
        "a client's vote: {refused:?}"
    );
}

/// The copy of `shard` that node `to` of `nodes` hands to node `from`.
async fn copied(
    nodes: &BTreeMap<u64, Node>,
    (from, to): (u64, u64),
    shard: ShardId,
) -> Option<Vec<u8>> {
    let quic = &nodes[&from].quic;
    let copied = quic.copy(NodeId::new(to), &nodes[&to].peer, shard);
    copied.await.unwrap()
}

/// The copy of the first shard that one of `nodes` alone hands out.
async fn only_copy(nodes: &BTreeMap<u64, Node>) -> Vec<u8> {
    // The lead may move while the nodes are asked.
    for _ in 0..ATTEMPTS {
        let _leader = elected(nodes).await;
        let answers = tokio::join!(
            copied(nodes, (2, 1), ShardId::FIRST),
            copied(nodes, (3, 2), ShardId::FIRST),
            copied(nodes, (1, 3), ShardId::FIRST),
        );
        let handed = <[_; 3]>::from(answers).into_iter().flatten();
        if let Ok([copy]) = <[Vec<u8>; 1]>::try_from(handed.collect::<Vec<_>>()) {
            return copy;
        }
    }
    panic!("one node alone copies the shard");
}

/// Only the leader of a shard copies it, and only for a node.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_leader_copies_its_shard_for_another_node() {
    within(async {
        let nodes = three_nodes().await;
        write(&nodes, "k").await;
        let unheld = copied(&nodes, (2, 1), ShardId::new(99)).await;
        assert_eq!(unheld, None, "a shard nobody holds");
        let mut backup = Backup::default();
        backup.add(&only_copy(&nodes).await).unwrap();
        let state = backup.shards().next().unwrap();
        assert_eq!(state.kv().get(b"k").unwrap().as_deref(), Some(&b"v"[..]));
    })
    .await;
}

/// A client hands a chunk to the replicas of the shard that holds a key,
/// and it is held once a majority of them keep it; it fetches it back
/// from any that does.
async fn nodes_keep_chunks_once_given_a_place(
    routed: &Client<Quic, Wall>,
    nodes: &BTreeMap<u64, Node>,
) {
    // The client learns where the shard's replicas are once they report.
    for node in nodes.values() {
        let meta = node.store.opened(ShardId::META).await;
        let reported = Meta::new(&meta, &node.quic)
            .report(&Placement::of(&node.replica()))
            .await;
        assert!(reported.is_ok(), "reported: {reported:?}");
    }
    assert!(routed.learn().await, "learned the replicas");
    let direct = Direct::new(routed);
    let chunk = Chunk::new(vec![7; 3000]).unwrap();
    assert_eq!(
        direct.hold(SpaceId::DEFAULT, b"k", &chunk).await,
        Err(ClientError::Unheld { held: 0, needed: 2 }),
        "no node keeps chunks yet"
    );
    let first = Arc::new(Kept::new(Offer::NoRoom));
    let keeps = Arc::clone(&first);
    nodes[&1].server.hold_with(keeps);
    assert_eq!(
        direct.hold(SpaceId::DEFAULT, b"k", &chunk).await,
        Err(ClientError::Unheld { held: 1, needed: 2 }),
        "one of three"
    );
    let second = Arc::new(Kept::new(Offer::NoRoom));
    let also = Arc::clone(&second);
    nodes[&2].server.hold_with(also);
    assert_eq!(
        direct.hold(SpaceId::DEFAULT, b"k", &chunk).await,
        Ok(chunk.name()),
        "two of three"
    );
    assert_eq!(
        direct
            .chunk(SpaceId::DEFAULT, Some(b"k"), chunk.name())
            .await,
        Ok(Some(chunk.clone())),
        "fetched back"
    );
    assert_eq!(
        direct
            .chunk(SpaceId::DEFAULT, Some(b"k"), ChunkName::of(b"never held"))
            .await,
        Ok(None),
        "one never held"
    );
    assert!(
        first
            .kept
            .lock()
            .unwrap()
            .contains_key(&(SpaceId::DEFAULT, chunk.name())),
        "kept under the shard's space"
    );
    // A replica that lost what it held is handed it again once a read
    // finds it lacking.
    first.kept.lock().unwrap().clear();
    assert_eq!(
        direct
            .chunk(SpaceId::DEFAULT, Some(b"k"), chunk.name())
            .await,
        Ok(Some(chunk.clone())),
        "fetched from another"
    );
    assert_eq!(
        first.shares(SpaceId::DEFAULT, chunk.name()).unwrap(),
        [Share::Whole(chunk.clone())],
        "held again"
    );
    // One that answers other bytes under the name is passed over, and
    // handed the right ones.
    let other = Chunk::new(vec![9; 10]).unwrap();
    drop(
        first
            .kept
            .lock()
            .unwrap()
            .insert((SpaceId::DEFAULT, chunk.name()), Share::Whole(other)),
    );
    assert_eq!(
        direct
            .chunk(SpaceId::DEFAULT, Some(b"k"), chunk.name())
            .await,
        Ok(Some(chunk.clone())),
        "the bytes of the name"
    );
    assert_eq!(
        first.shares(SpaceId::DEFAULT, chunk.name()).unwrap(),
        [Share::Whole(chunk.clone())],
        "set right"
    );
    replicas_say_whether_they_have_a_chunk(routed, nodes, (&second, &chunk)).await;
}

/// Asked whether they have a chunk whole, the replicas that have none say
/// so, and are handed it, which they can show then; one whose node keeps no chunks at all, as the
/// third until now, does not say. `second` keeps those of node 2.
async fn replicas_say_whether_they_have_a_chunk(
    routed: &Client<Quic, Wall>,
    nodes: &BTreeMap<u64, Node>,
    (second, chunk): (&Kept, &Chunk),
) {
    second.kept.lock().unwrap().clear();
    let name = chunk.name();
    let direct = Direct::new(routed);
    let affirm = |whole| direct.affirm(SpaceId::DEFAULT, (b"k", name), std::future::ready(whole));
    let unsaid = affirm(Some(chunk.clone())).await;
    assert_eq!(unsaid, Err(ClientError::Unanswered), "the third");
    nodes[&3].server.hold_with(Arc::new(Kept::new(Offer::Room)));
    assert_eq!(affirm(Some(chunk.clone())).await, Ok(()), "handed");
    assert_eq!(affirm(None).await, Ok(()), "none lacks it");
    let own = [Share::Whole(chunk.clone())];
    let seats = direct.seats(SpaceId::DEFAULT, Some(b"k"), name).unwrap();
    let audit = |id, draw| direct.audit(&seats, &own, (NodeId::new(id), draw));
    assert_eq!(audit(2, 1).await, Some(Audited::Kept), "it shows a leaf");
    second.kept.lock().unwrap().clear();
    assert_eq!(audit(2, 1).await, Some(Audited::Lacking), "it has none");
    // Any node gives a chunk of a space it holds no shard of, which is
    // that space's alone, and takes one only if it offers room.
    let (left, whole) = (SpaceId::new(9), Share::Whole(chunk.clone()));
    second.hold(left, &whole).unwrap();
    let ask = |id, space, sharing| {
        routed.ask_one(
            NodeId::new(id),
            oleaph_client::Request::Share(space, sharing),
        )
    };
    let kept = Some(Reply::Shares(vec![whole.clone()]));
    assert_eq!(ask(2, left, Sharing::Any(name)).await, kept, "kept still");
    let give = Sharing::Give(name, Part::Whole);
    assert_eq!(ask(2, left, give).await, kept, "by its part");
    let nowhere = ask(2, SpaceId::new(10), Sharing::Any(name)).await;
    assert_eq!(nowhere, Some(Reply::Shares(Vec::new())), "another's");
    let hold = Sharing::Hold(whole);
    let refused = ask(2, left, hold.clone()).await;
    assert_eq!(refused, Some(Reply::NoReplica), "no room");
    assert_eq!(ask(3, left, hold).await, Some(Reply::Held(name)), "room");
}

async fn client_requests() {
    let ids = [1, 2, 3];
    let mut nodes = BTreeMap::new();
    for id in ids {
        drop(nodes.insert(id, start_serving(id, &ids, &[7])));
    }
    let voters: Vec<(NodeId, Peer)> = nodes
        .iter()
        .map(|(id, node)| (NodeId::new(*id), node.peer.clone()))
        .collect();
    nodes[&1].store.found(voters).unwrap();
    let _leader = elected(&nodes).await;
    let client = Endpoint::bind(LOOPBACK.parse().unwrap(), &secret(7), BTreeMap::new())
        .unwrap()
        .transport();
    let first = NodeId::new(1);

    // Any node tells where the shards and the nodes are.
    let (registry, peers) = mapped(&client, (first, &nodes[&1])).await;
    assert_eq!(peers.len(), 3, "every node: {peers:?}");
    assert!(
        registry.placement(ShardId::FIRST).is_some(),
        "the first shard"
    );

    // A write goes to the leader, and reads see it at its version.
    let put = ClientCall::Propose(Command::Kv(WriteBatch::new().put("k", "v")));
    let reply = on_leader((&client, &nodes), &peers, first, &put).await;
    let Reply::Applied(Outcome::Committed(at)) = reply else {
        panic!("the write did not commit: {reply:?}");
    };
    let Reply::Begun { at: begun, .. } =
        on_leader((&client, &nodes), &peers, first, &ClientCall::Begin).await
    else {
        panic!("no begin");
    };
    assert!(begun >= at, "begins after the write: {begun} < {at}");
    let get = |version| ClientCall::Get {
        at: version,
        key: b"k".to_vec(),
    };
    assert_eq!(
        on_leader((&client, &nodes), &peers, first, &get(at)).await,
        Reply::Value(Some(b"v".to_vec())),
        "at the write"
    );
    assert_eq!(
        on_leader((&client, &nodes), &peers, first, &get(Version::ZERO)).await,
        Reply::Value(None),
        "before it"
    );

    // The client routes a transaction in two phases and collects its
    // decision.
    let routed = Client::new(client.clone(), Wall::default(), peers.clone(), 1);
    assert!(routed.learn().await, "learned the shards");
    let mut txn = Coordinator::new(&routed).begin(SpaceId::DEFAULT);
    assert_eq!(txn.get(b"k").await.unwrap(), Some(b"v".to_vec()), "read");
    txn.put(b"k", "w").await.unwrap();
    txn.put(b"l", "x").await.unwrap();
    let Transacted::Committed(moved) = txn.commit().await else {
        panic!("the transaction did not commit");
    };
    assert_eq!(
        on_leader((&client, &nodes), &peers, first, &get(moved)).await,
        Reply::Value(Some(b"w".to_vec())),
        "its write"
    );
    assert_eq!(
        Collector::new(&routed).collect(Duration::ZERO).await,
        Collected::Forgotten,
        "collected"
    );

    // A shard no replica here holds has none to answer.
    let nowhere = ClientRequest::Shard(ShardId::new(99), ClientCall::Begin);
    assert_eq!(
        client
            .reach(first, &nodes[&1].peer, &nowhere)
            .await
            .unwrap(),
        Reply::NoReplica,
        "no replica"
    );

    beside_the_shards(&client, &routed, &nodes).await;
    a_kept_connection_serves_one_peer(&client, &nodes).await;
    a_node_reaches_itself_without_the_network(&nodes).await;

    a_read_ends_with_its_asker((&client, &nodes), &peers).await;
    a_client_makes_no_call_of_a_node(&client, &nodes).await;
    a_node_tells_of_the_halves_it_split(&client, &nodes).await;

    // A key no node serves gets no answer.
    let stranger = Endpoint::bind(LOOPBACK.parse().unwrap(), &secret(8), BTreeMap::new())
        .unwrap()
        .transport();
    let unknown = stranger
        .reach(first, &nodes[&1].peer, &ClientRequest::Map)
        .await;
    assert!(unknown.is_err(), "a stranger: {unknown:?}");

    for (_, node) in nodes {
        let Node { store, server, .. } = node;
        drop(server);
        store.shutdown().unwrap();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_node_tells_how_busy_its_leaders_are_and_hands_one_over() {
    within(steering()).await;
}

/// Says that the node is well.
#[derive(Debug)]
struct Well;

impl Telling for Well {
    fn tell(&self) -> Vec<u8> {
        b"well".to_vec()
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_node_says_how_it_fares_once_it_can() {
    within(async {
        let nodes = three_nodes().await;
        let (from, to) = (&nodes[&1], &nodes[&2]);
        let look = || from.quic.steer(NodeId::new(2), &to.peer, &Steer::Look);
        let untold = look().await.unwrap();
        assert!(matches!(untold, Steered::Failed(_)), "{untold:?}");
        to.server.tell_with(Arc::new(Well));
        assert_eq!(look().await.unwrap(), Steered::Seen(b"well".to_vec()));
    })
    .await;
}

async fn steering() {
    for _ in 0..ATTEMPTS {
        let nodes = three_nodes().await;
        write(&nodes, "k").await;
        if steered(&nodes).await == Lead::Steered {
            return;
        }
    }
    panic!("no lead stayed where it was steered");
}

/// Whether the lead of a shard went only where it was steered.
#[derive(Debug, PartialEq, Eq)]
enum Lead {
    Steered,
    /// The nodes stood still for so long that their leader stepped down or
    /// they elected another, and what the steers came to tells nothing.
    Lost,
}

impl Lead {
    /// Whether a node leads in `term` still, and if so, checks that a steer
    /// `came` to what was `due`.
    fn after(
        (term, nodes): (u64, &BTreeMap<u64, Node>),
        came: &Steered,
        due: impl Fn(&Steered) -> bool,
    ) -> Self {
        if leader(nodes).is_none_or(|leader| leader.status().term() != term)
            || term_of(nodes) != term
        {
            return Self::Lost;
        }
        assert!(due(came), "{came:?}");
        Self::Steered
    }
}

/// The newest term of the first shard that a node of `nodes` knows.
fn term_of(nodes: &BTreeMap<u64, Node>) -> u64 {
    let replicas = nodes.values().filter_map(Node::first);
    replicas
        .map(|replica| replica.status().term())
        .max()
        .unwrap()
}

/// Steers the lead of the first shard of `nodes` to another node, and has
/// that split the shard.
async fn steered(nodes: &BTreeMap<u64, Node>) -> Lead {
    let leader = elected(nodes).await;
    let (leading, term) = (leader.id().get(), leader.status().term());
    let other = if leading == 1 { 2 } else { 1 };
    let asker = &nodes[&other].quic;
    let at = |id: u64| (NodeId::new(id), &nodes[&id].peer);
    let (node, peer) = at(leading);
    let busy = asker.steer(node, peer, &Steer::Busy).await.unwrap();
    // The shard it leads.
    let leads = |came: &Steered| {
        matches!(came, Steered::Leading(led)
            if led.iter().map(Leading::shard).eq([ShardId::FIRST]))
    };
    if Lead::after((term, nodes), &busy, leads) == Lead::Lost {
        return Lead::Lost;
    }
    let (follower, follower_peer) = at(other);
    let quiet = asker
        .steer(follower, follower_peer, &Steer::Busy)
        .await
        .unwrap();
    let leads_nothing = |came: &Steered| *came == Steered::Leading(Vec::new());
    if Lead::after((term, nodes), &quiet, leads_nothing) == Lead::Lost {
        return Lead::Lost;
    }
    let unheld = Steer::Lead(ShardId::new(99), NodeId::new(other));
    let unhanded = asker.steer(node, peer, &unheld).await.unwrap();
    assert!(matches!(unhanded, Steered::Failed(_)), "{unhanded:?}");
    let hand = Steer::Lead(ShardId::FIRST, NodeId::new(other));
    let handed = asker.steer(node, peer, &hand).await.unwrap();
    // The node it is handed to is elected as well, in the next term.
    let term = match handed {
        Steered::Led => {
            let taking = nodes[&other].replica();
            let next = term.saturating_add(1);
            let has_lead = || taking.status().role() == Role::Leader;
            until(&taking, || has_lead() || taking.status().term() > next).await;
            next
        }
        Steered::Leading(_) | Steered::Halved | Steered::Failed(_) | _ => term,
    };
    if Lead::after((term, nodes), &handed, |came| *came == Steered::Led) == Lead::Lost {
        return Lead::Lost;
    }
    // The node that leads now splits the shard when asked; the one that
    // handed its lead over cannot.
    let third = (1..=3).find(|id| *id != leading && *id != other).unwrap();
    let third = &nodes[&third].quic;
    let right = ShardId::new(50);
    let split = Steer::Split(ShardId::FIRST, b"m".to_vec(), right);
    let unled = third.steer(node, peer, &split).await.unwrap();
    let refused = |came: &Steered| matches!(came, Steered::Failed(_));
    if Lead::after((term, nodes), &unled, refused) == Lead::Lost {
        return Lead::Lost;
    }
    let halved = third.steer(follower, follower_peer, &split).await.unwrap();
    if Lead::after((term, nodes), &halved, |came| *came == Steered::Halved) == Lead::Lost {
        return Lead::Lost;
    }
    let elsewhere = Steer::Split(ShardId::new(99), b"m".to_vec(), ShardId::new(51));
    let unsplit = third
        .steer(follower, follower_peer, &elsewhere)
        .await
        .unwrap();
    assert!(matches!(unsplit, Steered::Failed(_)), "{unsplit:?}");
    let _opened = nodes[&other].store.opened(right).await;
    Lead::Steered
}
